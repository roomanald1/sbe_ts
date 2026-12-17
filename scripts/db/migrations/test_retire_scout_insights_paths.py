from __future__ import annotations

import importlib.util
import json
import sqlite3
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
    def test_scout_scrub_keeps_operational_and_source_identity_and_suppresses_triggers(self) -> None:
        db = sqlite3.connect(":memory:")
        db.executescript(
            """
            CREATE TABLE scout_records(collection TEXT,record_key TEXT,payload TEXT);
            CREATE TABLE scout_source_history_events(source_cursor INTEGER PRIMARY KEY,source_event_id TEXT,payload TEXT);
            CREATE TABLE scout_compact_checkpoints(decision_id TEXT PRIMARY KEY,saved_at INTEGER,payload TEXT);
            INSERT INTO scout_records VALUES('scout_instances','s1','{"assignment_id":"a1","source_cursor":7,"quantity":2,"quote_path":[1]}');
            INSERT INTO scout_source_history_events VALUES(7,'source-7','{"quote_path":[1],"event":"keep"}');
            INSERT INTO scout_compact_checkpoints VALUES('s1',1000,'[{"sample_id":"s1","scout_path":{"sample_count":17,"first_source_timestamp":100,"last_source_timestamp":900,"maximum_gap_ms":800,"maximum_favorable_excursion_percent":0.4,"maximum_adverse_excursion_percent":-0.2,"source_timestamps_monotonic":true}}]');
            CREATE TRIGGER source_history_update AFTER UPDATE ON scout_source_history_events
            BEGIN INSERT INTO scout_source_history_events VALUES(NEW.source_cursor+100,'synthetic','{}'); END;
            """
        )
        result = SCOUT.migrate(db)
        self.assertEqual(result["scrubbed_rows"], 3)
        payload = json.loads(db.execute("SELECT payload FROM scout_records").fetchone()[0])
        self.assertEqual(payload, {"assignment_id": "a1", "source_cursor": 7, "quantity": 2})
        rows = db.execute("SELECT source_cursor,source_event_id,payload FROM scout_source_history_events").fetchall()
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0][:2], (7, "source-7"))
        self.assertEqual(json.loads(rows[0][2]), {"event": "keep"})
        checkpoint = json.loads(db.execute("SELECT payload FROM scout_compact_checkpoints").fetchone()[0])
        self.assertEqual(checkpoint[0]["scout_excursion"]["maximum_favorable_excursion_percent"], 0.4)
        self.assertEqual(checkpoint[0]["scout_excursion"]["maximum_adverse_excursion_percent"], -0.2)
        self.assertTrue(checkpoint[0]["scout_excursion"]["continuity_uncertain"])
        self.assertNotIn("scout_path", checkpoint[0])
        self.assertNotIn("sample_count", json.dumps(checkpoint))
        self.assertNotIn("source_timestamp", json.dumps(checkpoint))
        self.assertIsNotNone(db.execute("SELECT 1 FROM sqlite_master WHERE type='trigger' AND name='source_history_update'").fetchone())
        db.close()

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
