import importlib.util
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest


SCRIPT = Path(__file__).with_name("paper_account_reset.py")
SPEC = importlib.util.spec_from_file_location("paper_account_reset", SCRIPT)
reset = importlib.util.module_from_spec(SPEC)
assert SPEC.loader
SPEC.loader.exec_module(reset)


def paper_compose_config(balance="10000"):
    def service(env, volume):
        return {
            "environment": env,
            "volumes": [{"type": "volume", "source": volume, "target": "/data"}],
        }

    return {
        "name": "sbe-system",
        "volumes": {
            "position-management-data": {"name": "sbe-pm"},
            "paper-exchange-data": {"name": "sbe-pex"},
            "learning-data": {"name": "sbe-learning"},
        },
        "services": {
            "position-management": service({
                "PAPER_ACCOUNT_INITIAL_CASH": balance,
                "PAPER_EXCHANGE_RSOCKET_URL": "ws://paper-exchange:10006",
            }, "position-management-data"),
            "auto-trader": service({
                "PAPER_ACCOUNT_INITIAL_CASH": balance,
                "POSITION_MANAGEMENT_RSOCKET_URL": "ws://position-management:10005",
                "PAPER_EXCHANGE_RSOCKET_URL": "ws://paper-exchange:10006",
            }, "position-management-data"),
            "paper-exchange": service({
                "PAPER_ACCOUNT_INITIAL_CASH": balance,
                "PAPER_EXCHANGE_PORTFOLIO_ID": "paper-default",
                "PAPER_EXCHANGE_EXECUTION_LEDGER_FILE": "/data/paper_exchange_matches.sqlite",
                "POSITION_MANAGEMENT_RSOCKET_URL": "ws://position-management:10005",
            }, "paper-exchange-data"),
            "learning": service({"PAPER_ACCOUNT_INITIAL_CASH": balance}, "learning-data"),
        },
    }


class PaperAccountResetTests(unittest.TestCase):
    def test_only_exact_paper_service_boundaries_are_accepted(self):
        config = paper_compose_config()
        volumes = reset.validate_compose_identity(config, 10_000)
        self.assertEqual(volumes["position-management"], "sbe-pm")
        config["services"]["auto-trader"]["environment"]["PAPER_EXCHANGE_RSOCKET_URL"] = "wss://okx-live"
        with self.assertRaises(reset.ResetError):
            reset.validate_compose_identity(config, 10_000)

    def test_explicit_balance_must_match_every_service(self):
        config = paper_compose_config()
        with self.assertRaises(reset.ResetError):
            reset.validate_compose_identity(config, 9_000)

    def test_non_execution_live_context_settings_are_not_misclassified_as_live_trading(self):
        config = paper_compose_config()
        config["services"]["auto-trader"]["environment"]["AUTO_TRADER_LIVE_CONTEXT_REFRESH_SECONDS"] = "30"
        reset.validate_compose_identity(config, 10_000)

    def test_timestamped_backup_is_recoverable_and_keeps_financial_rows(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            database = root / "positions.sqlite"
            db = sqlite3.connect(database)
            db.execute("CREATE TABLE trades(fill_id TEXT PRIMARY KEY)")
            db.execute("INSERT INTO trades VALUES ('fill-without-lifecycle-id')")
            db.commit()
            db.close()
            archive = root / "backup.tar.gz"
            import tarfile
            with tarfile.open(archive, "w:gz") as tar:
                tar.add(database, arcname="positions.sqlite")
            verified = reset.verify_archive(archive, ("positions.sqlite",))
            self.assertTrue(verified["recoverable"])
            self.assertEqual(verified["sqlite_integrity"][0]["integrity"], "ok")
            with tempfile.TemporaryDirectory() as restored_dir:
                with tarfile.open(archive, "r:gz") as tar:
                    tar.extractall(restored_dir)
                restored = sqlite3.connect(Path(restored_dir) / "positions.sqlite")
                self.assertEqual(restored.execute("SELECT fill_id FROM trades").fetchone()[0], "fill-without-lifecycle-id")
                restored.close()

    def test_epoch_state_paths_cannot_replay_old_database(self):
        base = "auto_trader_state.sqlite"
        old_path = reset.active_database_filename(base, None)
        new_path = reset.active_database_filename(base, "reset-epoch-2")
        self.assertEqual(old_path, "auto_trader_state.sqlite")
        self.assertEqual(new_path, "auto_trader_state.epoch-reset-epoch-2.sqlite")
        self.assertNotEqual(old_path, new_path)


if __name__ == "__main__":
    unittest.main()
