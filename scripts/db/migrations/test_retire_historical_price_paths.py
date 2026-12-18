from __future__ import annotations

import importlib.util
import sqlite3
import unittest
from pathlib import Path

MODULE_PATH = Path(__file__).with_name("20261217_retire_historical_price_paths.py")
SPEC = importlib.util.spec_from_file_location("retire_historical_price_paths", MODULE_PATH)
assert SPEC and SPEC.loader
MIGRATION = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MIGRATION)


class RetireHistoricalPricePathsTests(unittest.TestCase):
    def setUp(self) -> None:
        self.connection = sqlite3.connect(":memory:")
        self.connection.executescript(
            """
            CREATE TABLE trade_price_path_events(id INTEGER PRIMARY KEY, trade_id TEXT, payload TEXT);
            CREATE INDEX trade_price_path_events_trade ON trade_price_path_events(trade_id);
            INSERT INTO trade_price_path_events(trade_id,payload) VALUES('trade-1','{}');
            CREATE TABLE dated_carry_price_path_samples(id INTEGER PRIMARY KEY, payload TEXT);
            INSERT INTO dated_carry_price_path_samples(payload) VALUES('{"bid":1}');
            CREATE TABLE trade_price_path_event_summary(
                trade_id TEXT PRIMARY KEY, entry_timestamp_ms INTEGER, gross_mfe_percent REAL,
                gross_mae_percent REAL, event_sample_count INTEGER, event_maximum_gap_ms INTEGER,
                event_metrics_complete INTEGER, restart_interrupted INTEGER,
                gross_mfe_at_ms INTEGER, gross_mae_at_ms INTEGER,
                lifetime_excursion_evidence_json TEXT, finalized INTEGER,
                threshold_crossings_json TEXT
            );
            INSERT INTO trade_price_path_event_summary VALUES(
                'trade-1',1000,1.5,-0.5,12,1000,1,0,1100,1200,
                '{"trade_id":"trade-1","gross_mfe_percent":1.5,"threshold_crossings":[1]}',1,'[1,2]'
            );
            CREATE TABLE setting_positions(id INTEGER PRIMARY KEY, payload TEXT);
            INSERT INTO setting_positions(payload) VALUES(
                '{"symbol":"BTC-USDT","quantity":2,"price_path":[{"bid":1}],"price_path_gross_mfe_percent":1.5,"price_path_gross_mae_percent":-0.5,"price_path_event_sample_count":12,"price_path_event_maximum_gap_ms":1000,"price_path_event_metrics_complete":true,"price_path_last_event_quote_source_record_id":"mark-7","stop_loss_percent":2}'
            );
            CREATE TABLE auto_trader_audit(id INTEGER PRIMARY KEY, payload TEXT);
            INSERT INTO auto_trader_audit(payload) VALUES(
                '{"action_hash":"abc","source_id":"src-1","execution":{"fill_id":"fill-1"},"price_path":[1]}'
            );
            CREATE TABLE scout_source_history_events(
                source_cursor INTEGER PRIMARY KEY, source_event_id TEXT, payload TEXT
            );
            INSERT INTO scout_source_history_events VALUES(7,'source-7','{"quote_path":[1],"event":"keep"}');
            CREATE TRIGGER scout_source_history_update AFTER UPDATE ON scout_source_history_events
            BEGIN INSERT INTO scout_source_history_events(source_cursor,source_event_id,payload)
                 VALUES(NEW.source_cursor+100,'derived','{"event":"must not synthesize"}'); END;
            """
        )

    def tearDown(self) -> None:
        self.connection.close()

    def test_irreversibly_drops_paths_but_preserves_scalar_trade_and_audit_records(self) -> None:
        json_before = sum(
            len(row[0].encode("utf-8"))
            for table in ("setting_positions", "auto_trader_audit", "scout_source_history_events")
            for row in self.connection.execute(f"SELECT payload FROM {table}")
        )
        result = MIGRATION.migrate(self.connection)
        self.assertIn("trade_price_path_events", result["removed_tables"])
        self.assertIn("dated_carry_price_path_samples", result["removed_tables"])
        tables = {row[0] for row in self.connection.execute("SELECT name FROM sqlite_master WHERE type='table'")}
        self.assertNotIn("trade_price_path_events", tables)
        self.assertNotIn("dated_carry_price_path_samples", tables)
        indexes = {row[0] for row in self.connection.execute("SELECT name FROM sqlite_master WHERE type='index'")}
        self.assertNotIn("trade_price_path_events_trade", indexes)

        summary = self.connection.execute(
            "SELECT trade_id,entry_timestamp_ms,gross_mfe_percent,gross_mae_percent,continuity_complete,continuity_uncertain,gross_mfe_at_ms,gross_mae_at_ms,finalized FROM trade_excursion_summaries"
        ).fetchone()
        self.assertEqual(tuple(summary), ("trade-1", 1000, 1.5, -0.5, 1, 0, 1100, 1200, 1))
        summary_columns = {row[1] for row in self.connection.execute("PRAGMA table_info(trade_excursion_summaries)")}
        self.assertFalse(summary_columns & {"event_sample_count", "event_maximum_gap_ms", "lifetime_excursion_evidence_json"})

        position = __import__("json").loads(self.connection.execute("SELECT payload FROM setting_positions").fetchone()[0])
        self.assertEqual(position["running_mfe_percent"], 1.5)
        self.assertEqual(position["running_mae_percent"], -0.5)
        self.assertEqual(position["last_mark_source_record_id"], "mark-7")
        self.assertNotIn("price_path_event_sample_count", position)
        self.assertNotIn("price_path", position)
        audit = __import__("json").loads(
            self.connection.execute("SELECT payload FROM auto_trader_audit").fetchone()[0]
        )
        self.assertEqual(audit["action_hash"], "abc")
        self.assertEqual(audit["source_id"], "src-1")
        self.assertEqual(audit["execution"]["fill_id"], "fill-1")
        self.assertNotIn("price_path", audit)

        history = self.connection.execute(
            "SELECT source_cursor,source_event_id,payload FROM scout_source_history_events"
        ).fetchall()
        self.assertEqual(len(history), 1)
        self.assertEqual(history[0][:2], (7, "source-7"))
        self.assertNotIn("quote_path", history[0][2])
        self.assertIsNotNone(self.connection.execute(
            "SELECT sql FROM sqlite_master WHERE type='trigger' AND name='scout_source_history_update'"
        ).fetchone())
        json_after = sum(
            len(row[0].encode("utf-8"))
            for table in ("setting_positions", "auto_trader_audit", "scout_source_history_events")
            for row in self.connection.execute(f"SELECT payload FROM {table}")
        )
        self.assertLess(json_after, json_before)

    def test_repeated_migration_keeps_path_free_scalar_summary(self) -> None:
        MIGRATION.migrate(self.connection)
        MIGRATION.migrate(self.connection)
        row = self.connection.execute(
            "SELECT trade_id,gross_mfe_percent,gross_mae_percent FROM trade_excursion_summaries"
        ).fetchone()
        self.assertEqual(tuple(row), ("trade-1", 1.5, -0.5))

    def test_missing_identity_does_not_create_fabricated_excursion_row(self) -> None:
        self.connection.execute("DELETE FROM trade_price_path_event_summary")
        self.connection.execute(
            "INSERT INTO trade_price_path_event_summary(trade_id,entry_timestamp_ms) VALUES(NULL,1000)"
        )
        self.connection.commit()
        MIGRATION.migrate(self.connection)
        self.assertEqual(
            self.connection.execute("SELECT COUNT(*) FROM trade_excursion_summaries").fetchone()[0],
            0,
        )

    def test_missing_entry_timestamp_is_not_fabricated_during_path_retirement(self) -> None:
        self.connection.execute("DELETE FROM trade_price_path_event_summary")
        self.connection.execute(
            "INSERT INTO trade_price_path_event_summary(trade_id,gross_mfe_percent) VALUES('trade-no-time',1.0)"
        )
        self.connection.commit()
        MIGRATION.migrate(self.connection)
        self.assertEqual(
            self.connection.execute("SELECT COUNT(*) FROM trade_excursion_summaries").fetchone()[0],
            0,
        )

    def test_large_json_table_is_scrubbed_across_bounded_read_batches(self) -> None:
        batch_size = MIGRATION.READ_BATCH_SIZE
        row_count = batch_size * 3 + 7
        self.connection.execute(
            "CREATE TABLE settings_fixture(id INTEGER PRIMARY KEY, payload TEXT NOT NULL)"
        )
        self.connection.executemany(
            "INSERT INTO settings_fixture(id,payload) VALUES(?,?)",
            [
                (index, f'{{"sequence":{index},"price_path":[{{"bid":1}}],"keep":true}}')
                for index in range(row_count)
            ],
        )
        self.connection.commit()

        result = MIGRATION.migrate(self.connection)

        self.assertGreaterEqual(result["scrubbed_json_rows"], row_count)
        rows = self.connection.execute(
            "SELECT payload FROM settings_fixture ORDER BY id"
        ).fetchall()
        self.assertEqual(len(rows), row_count)
        for (payload,) in rows:
            value = __import__("json").loads(payload)
            self.assertNotIn("price_path", value)
            self.assertTrue(value["keep"])

    def test_without_rowid_tables_use_their_primary_key_for_bounded_scrub(self) -> None:
        self.connection.execute(
            "CREATE TABLE without_rowid_settings(key TEXT PRIMARY KEY, payload TEXT NOT NULL) WITHOUT ROWID"
        )
        self.connection.execute(
            "INSERT INTO without_rowid_settings VALUES('settings', '{\"price_path\":[1],\"keep\":true}')"
        )
        self.connection.commit()

        MIGRATION.migrate(self.connection)

        row = self.connection.execute(
            "SELECT key,payload FROM without_rowid_settings"
        ).fetchone()
        self.assertEqual(row[0], "settings")
        self.assertEqual(__import__("json").loads(row[1]), {"keep": True})


if __name__ == "__main__":
    unittest.main()
