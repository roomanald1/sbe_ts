from __future__ import annotations

import importlib.util
import json
import sqlite3
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).parent


def load(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, ROOT / filename)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


SCOUT = load("retire_scout_paths", "20261217_retire_scout_historical_paths.py")
INSIGHTS = load("retire_insights_paths", "20261217_retire_insights_historical_paths.py")


class OfflinePathMigrationTests(unittest.TestCase):
    def test_scout_rebuild_discards_history_but_preserves_restart_and_learning_state(self) -> None:
        directory = tempfile.TemporaryDirectory()
        database = Path(directory.name) / "scout.sqlite"
        db = sqlite3.connect(database)
        db.executescript(
            """
            CREATE TABLE scout_records(collection TEXT,record_key TEXT,payload TEXT);
            CREATE TABLE scout_configuration(id INTEGER PRIMARY KEY,strategies TEXT,max_active_samples INTEGER,max_active_positions INTEGER,max_sample_notional REAL,stop_loss_percent REAL,take_profit_percent REAL);
            CREATE TABLE scout_metadata(id INTEGER PRIMARY KEY,variant_rotation_cursor INTEGER,lifecycle_updated_at_ms INTEGER);
            CREATE TABLE scout_worker_results(assignment_id TEXT PRIMARY KEY,request_hash BLOB,result_json BLOB,completed_at_ms INTEGER);
            CREATE TABLE scout_learning_candidate_batches(sequence INTEGER PRIMARY KEY AUTOINCREMENT,request_id TEXT UNIQUE,request_hash BLOB,payload_json BLOB,created_at_ms INTEGER,in_flight INTEGER);
            CREATE TABLE scout_source_history_events(source_cursor INTEGER PRIMARY KEY,source_event_id TEXT,payload TEXT);
            CREATE TABLE scout_source_history_metadata(id INTEGER PRIMARY KEY,source_epoch TEXT,initialized_at_ms INTEGER,untracked_legacy_records INTEGER);
            CREATE TRIGGER scout_source_history_update AFTER UPDATE ON scout_records BEGIN
                INSERT INTO scout_source_history_events(source_event_id,payload) VALUES(NEW.record_key,NEW.payload);
            END;
            INSERT INTO scout_configuration VALUES(1,'["dated-futures-carry"]',5000,5000,100,0.5,0.8);
            INSERT INTO scout_metadata VALUES(1,2,12345);
            INSERT INTO scout_records VALUES('outbox','7','{"assignment_id":"a1","source_cursor":7,"quantity":2,"quote_path":[1]}');
            INSERT INTO scout_records VALUES('scout_learning_profiles','BTC-USDT','{"profiles":[{"profile_id":"p1","version":4}],"quote_path":[1]}');
            INSERT INTO scout_source_history_events VALUES(7,'source-7','{"quote_path":[1],"event":"history"}');
            INSERT INTO scout_source_history_metadata VALUES(1,'epoch',1,0);
            INSERT INTO scout_worker_results VALUES('assignment-1',x'0102',x'7b22616e73776572223a312c2271756f74655f70617468223a5b315d7d',10);
            INSERT INTO scout_learning_candidate_batches VALUES(1,'request-1',x'0304',x'7b2263616e64696461746573223a5b5d7d',11,1);
            """
        )
        db.close()
        result = SCOUT.rebuild_database(database)
        self.assertEqual(result["integrity_check"], "ok")
        db = sqlite3.connect(database)
        self.assertEqual(db.execute("SELECT strategies FROM scout_configuration").fetchone()[0], '["dated-futures-carry"]')
        self.assertEqual(db.execute("SELECT variant_rotation_cursor FROM scout_metadata").fetchone()[0], 2)
        payload = json.loads(db.execute("SELECT payload FROM scout_records WHERE collection='outbox'").fetchone()[0])
        self.assertEqual(payload, {"assignment_id": "a1", "source_cursor": 7, "quantity": 2})
        profile = json.loads(db.execute("SELECT payload FROM scout_records WHERE collection='scout_learning_profiles' AND record_key='BTC-USDT'").fetchone()[0])
        self.assertEqual(profile, {"profiles": [{"profile_id": "p1", "version": 4}]})
        self.assertEqual(db.execute("SELECT assignment_id,request_hash,completed_at_ms FROM scout_worker_results").fetchone(), ("assignment-1", b"\x01\x02", 10))
        self.assertEqual(db.execute("SELECT request_id,request_hash,payload_json,created_at_ms FROM scout_learning_candidate_batches").fetchone(), ("request-1", b"\x03\x04", b'{"candidates":[]}', 11))
        objects = {row[0] for row in db.execute("SELECT name FROM sqlite_master WHERE type IN ('table','index','trigger')")}
        self.assertFalse(any(name.startswith("scout_source_history") or name.startswith("source_history") for name in objects))
        self.assertFalse(any("quote_path" in row[0] for row in db.execute("SELECT payload FROM scout_records")))
        self.assertNotIn("scout_source_history_events", objects)
        self.assertNotIn("scout_source_history_metadata", objects)
        db.close()
        directory.cleanup()

    def test_insights_removes_only_retired_kind_and_path_objects(self) -> None:
        db = sqlite3.connect(":memory:")
        db.executescript(
            """
            CREATE TABLE signal_records(id INTEGER PRIMARY KEY,kind INTEGER,payload BLOB);
            CREATE TABLE scout_path_samples(id INTEGER PRIMARY KEY,payload BLOB);
            CREATE INDEX scout_path_samples_order ON scout_path_samples(id);
            INSERT INTO signal_records(kind,payload) VALUES(5,x'01'),(6,x'02');
            INSERT INTO scout_path_samples(payload) VALUES(x'03');
            """
        )
        result = INSIGHTS.migrate(db)
        self.assertEqual(result["deleted_retired_kind_6_signal_records"], 1)
        self.assertEqual(db.execute("SELECT kind FROM signal_records").fetchall(), [(5,)])
        objects = {row[0] for row in db.execute("SELECT name FROM sqlite_master WHERE type IN ('table','index')")}
        self.assertNotIn("scout_path_samples", objects)
        self.assertNotIn("scout_path_samples_order", objects)
        db.close()


if __name__ == "__main__":
    unittest.main()
