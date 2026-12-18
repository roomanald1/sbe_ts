import importlib.util
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).with_name("learning_reset.py")
SPEC = importlib.util.spec_from_file_location("learning_reset", SCRIPT)
reset = importlib.util.module_from_spec(SPEC)
assert SPEC.loader
SPEC.loader.exec_module(reset)


class LearningResetStateTests(unittest.TestCase):
    def fixture(self, root):
        learning = root / "learning" / "learning_state.sqlite"
        position = root / "position" / "auto_trader_state.sqlite"
        scouts = root / "scouts" / "workers"
        learning.parent.mkdir(parents=True)
        position.parent.mkdir(parents=True)
        scouts.mkdir(parents=True)
        with sqlite3.connect(learning) as db:
            db.executescript("""
                CREATE TABLE learning_metadata(id INTEGER PRIMARY KEY, accepted_events INTEGER NOT NULL);
                CREATE TABLE learning_config(key TEXT PRIMARY KEY, value INTEGER NOT NULL);
                CREATE TABLE learning_variants(id TEXT PRIMARY KEY, payload TEXT NOT NULL);
                CREATE TABLE learning_active_profiles(id TEXT PRIMARY KEY, payload TEXT NOT NULL);
                INSERT INTO learning_metadata VALUES(1, 17);
                INSERT INTO learning_config VALUES('minimum_live_scout_parameter_samples', 9);
                INSERT INTO learning_config VALUES('outcome_history_truncated', 1);
                INSERT INTO learning_variants VALUES('old', '{}');
                INSERT INTO learning_active_profiles VALUES('active', '{}');
            """)
        with sqlite3.connect(position) as db:
            self.make_autotrader_db(db, "old")
        with sqlite3.connect(position.parent / "auto_trader_state.epoch-fixture.sqlite") as db:
            self.make_autotrader_db(db, "old-epoch")
        with sqlite3.connect(scouts / "worker.sqlite") as db:
            db.executescript("""
                CREATE TABLE scout_records(collection TEXT, record_key TEXT, payload TEXT);
                CREATE TABLE scout_learning_candidate_batches(request_id TEXT, payload_json TEXT);
                CREATE TABLE scout_worker_results(assignment_id TEXT PRIMARY KEY, result_json TEXT);
                CREATE TABLE scout_metadata(id INTEGER PRIMARY KEY, variant_rotation_cursor INTEGER, lifecycle_updated_at_ms INTEGER);
                CREATE TABLE scout_configuration(id TEXT PRIMARY KEY, payload TEXT);
                CREATE TABLE strategy_definitions(id TEXT PRIMARY KEY, payload TEXT);
                INSERT INTO scout_records VALUES('outbox', '1', '{}');
                INSERT INTO scout_records VALUES('profile', 'p1', '{"retained":true}');
                INSERT INTO scout_learning_candidate_batches VALUES('old-batch', '{}');
                INSERT INTO scout_worker_results VALUES('assignment', '{}');
                INSERT INTO scout_metadata VALUES(1, 7, 99);
                INSERT INTO scout_configuration VALUES('config', '{"keep":true}');
                INSERT INTO strategy_definitions VALUES('s1', '{"keep":true}');
            """)
        return learning, position, scouts / "worker.sqlite"

    @staticmethod
    def make_autotrader_db(db, suffix):
        state = {
            "setting_active_live_strategy_profiles": "{}",
            "setting_contextual_stop_loss_percents": "{}",
            "setting_execution_learning": "{}",
            "setting_execution_learning_imported": "false",
            "setting_execution_learning_order_ids": "[]",
            "setting_exit_timing_feedback_outbox": "[]",
            "setting_feedback_outbox": "[]",
            "setting_learned_context_stats": "{}",
            "setting_learned_context_thresholds": "{}",
            "setting_learned_execution_stats": "{}",
            "setting_learned_exit_policy_assessments": "{}",
            "setting_learned_exit_protection_policies": "{}",
            "setting_learned_profiles": "{}",
            "setting_learned_scout_parameter_variants": "[]",
            "setting_learned_strategy_size_multipliers": "{}",
            "setting_learned_structure_policies": "{}",
            "setting_learned_walk_forward_evidence": "{}",
            "setting_learning": "{}",
            "setting_learning_feedback_stats": "{}",
            "setting_paper_learning_exploration_until_ms": "0",
            "setting_post_exit_adaptation_history": "[]",
            "setting_post_exit_observations": "[]",
            "setting_profile_registration_enqueued_at_ms": "{}",
            "setting_profile_registration_outbox": "[]",
            "setting_recent_profile_context_returns": "{}",
            "setting_registered_profile_ids": "[]",
            "setting_scout_execution_assignments": "{}",
        }
        for table, empty in state.items():
            db.execute(f'CREATE TABLE {table}(id INTEGER PRIMARY KEY, value TEXT NOT NULL)')
            old = '[{"event":"' + suffix + '"}]' if table in {
                "setting_feedback_outbox", "setting_execution_feedback_outbox",
                "setting_learned_profiles", "setting_learning",
            } else empty
            db.execute(f'INSERT INTO {table} VALUES(1, ?)', (old,))
        db.execute('CREATE TABLE setting_execution_feedback_outbox(id INTEGER PRIMARY KEY, value TEXT NOT NULL)')
        db.execute('INSERT INTO setting_execution_feedback_outbox VALUES(1, ?)', ('[]',))
        db.execute('CREATE TABLE financial_positions(id INTEGER PRIMARY KEY, payload TEXT NOT NULL)')
        db.execute('INSERT INTO financial_positions VALUES(1, ?)', ('{"open":true}',))

    def run_reset(self, root):
        code = reset.RESET_SCRIPT.replace("/learning/", str(root / "learning") + "/")
        code = code.replace("/position/", str(root / "position") + "/")
        code = code.replace("/scouts/", str(root / "scouts") + "/")
        return subprocess.run([sys.executable, "-c", code, "learning_state.sqlite"], text=True, capture_output=True)

    def test_reset_clears_all_learning_data_and_replay_queues_but_preserves_config_and_finance(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            learning, position, scout = self.fixture(root)
            result = self.run_reset(root)
            self.assertEqual(result.returncode, 0, result.stderr)
            with sqlite3.connect(learning) as db:
                self.assertEqual(db.execute("SELECT COUNT(*) FROM learning_variants").fetchone()[0], 0)
                self.assertEqual(db.execute("SELECT COUNT(*) FROM learning_active_profiles").fetchone()[0], 0)
                self.assertEqual(db.execute("SELECT COUNT(*) FROM learning_metadata").fetchone()[0], 0)
                self.assertEqual(db.execute("SELECT * FROM learning_config").fetchall(),
                                 [("minimum_live_scout_parameter_samples", 9)])
            with sqlite3.connect(position) as db:
                self.assertEqual(db.execute("SELECT value FROM setting_feedback_outbox").fetchone()[0], "[]")
                self.assertEqual(db.execute("SELECT value FROM setting_execution_feedback_outbox").fetchone()[0], "[]")
                self.assertEqual(db.execute("SELECT COUNT(*) FROM financial_positions").fetchone()[0], 1)
                self.assertEqual(db.execute("SELECT value FROM setting_learned_profiles").fetchone()[0], "{}")
                self.assertEqual(db.execute("SELECT value FROM setting_learning").fetchone()[0], "{}")
            with sqlite3.connect(position.parent / "auto_trader_state.epoch-fixture.sqlite") as db:
                self.assertEqual(db.execute("SELECT value FROM setting_feedback_outbox").fetchone()[0], "[]")
                self.assertEqual(db.execute("SELECT value FROM setting_learned_profiles").fetchone()[0], "{}")
                self.assertEqual(db.execute("SELECT COUNT(*) FROM financial_positions").fetchone()[0], 1)
            with sqlite3.connect(scout) as db:
                self.assertEqual(db.execute("SELECT COUNT(*) FROM scout_records").fetchone()[0], 0)
                self.assertEqual(db.execute("SELECT COUNT(*) FROM scout_learning_candidate_batches").fetchone()[0], 0)
                self.assertEqual(db.execute("SELECT COUNT(*) FROM scout_worker_results").fetchone()[0], 0)
                self.assertEqual(db.execute("SELECT variant_rotation_cursor, lifecycle_updated_at_ms FROM scout_metadata").fetchone(), (0, 0))
                self.assertEqual(db.execute("SELECT COUNT(*) FROM scout_configuration").fetchone()[0], 1)
                self.assertEqual(db.execute("SELECT COUNT(*) FROM strategy_definitions").fetchone()[0], 1)

    def test_reset_is_repeatable_and_does_not_restore_old_observations(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            learning, _, _ = self.fixture(root)
            for _ in range(2):
                result = self.run_reset(root)
                self.assertEqual(result.returncode, 0, result.stderr)
            with sqlite3.connect(learning) as db:
                self.assertEqual(db.execute("SELECT COUNT(*) FROM learning_variants").fetchone()[0], 0)
                self.assertEqual(db.execute("SELECT COUNT(*) FROM learning_config").fetchone()[0], 1)

    def test_unknown_learning_table_fails_closed(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            learning, _, _ = self.fixture(root)
            with sqlite3.connect(learning) as db:
                db.execute("CREATE TABLE imported_observations(id INTEGER)")
            result = self.run_reset(root)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("unrecognized Learning database tables", result.stderr)


if __name__ == "__main__":
    unittest.main()
