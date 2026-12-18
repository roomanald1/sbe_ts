import importlib.util
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch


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
    def runtime_fixture(self, state="exited"):
        volumes = {
            "position-management": "sbe-pm",
            "paper-exchange": "sbe-pex",
            "learning": "sbe-learning",
        }
        envs = {
            "position-management": {
                "PAPER_ACCOUNT_INITIAL_CASH": "10000",
                "PAPER_EXCHANGE_RSOCKET_URL": "ws://paper-exchange:10006",
            },
            "auto-trader": {
                "PAPER_ACCOUNT_INITIAL_CASH": "10000",
                "POSITION_MANAGEMENT_RSOCKET_URL": "ws://position-management:10005",
                "PAPER_EXCHANGE_RSOCKET_URL": "ws://paper-exchange:10006",
            },
            "paper-exchange": {
                "PAPER_ACCOUNT_INITIAL_CASH": "10000",
                "PAPER_EXCHANGE_PORTFOLIO_ID": "paper-default",
                "PAPER_EXCHANGE_EXECUTION_LEDGER_FILE": "/data/paper_exchange_matches.sqlite",
                "POSITION_MANAGEMENT_RSOCKET_URL": "ws://position-management:10005",
            },
            "learning": {"PAPER_ACCOUNT_INITIAL_CASH": "10000"},
        }
        compose_file = str((reset.REPO_ROOT / reset.COMPOSE_FILE).resolve())
        compose_workdir = str((reset.REPO_ROOT / reset.COMPOSE_FILE).resolve().parent)
        containers = []
        inspected = {}
        for index, (service, env) in enumerate(envs.items()):
            container_id = f"container-{index}"
            container = {"Service": service, "ID": container_id, "State": state}
            containers.append(container)
            data_volume = volumes.get(service, volumes["position-management"])
            inspected[container_id] = {
                "Config": {
                    "Labels": {
                        "com.docker.compose.project": "sbe-system",
                        "com.docker.compose.service": service,
                        "com.docker.compose.project.config_files": compose_file,
                        "com.docker.compose.project.working_dir": compose_workdir,
                    },
                    "Env": [f"{key}={value}" for key, value in env.items()],
                },
                "Mounts": [{"Name": data_volume, "Destination": "/data"}],
            }
        return containers, inspected, volumes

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

    def test_stopped_deployment_is_verified_without_restarting_services(self):
        containers, inspected, volumes = self.runtime_fixture(state="exited")
        with patch.object(reset, "run", side_effect=lambda command: json.dumps([inspected[command[-1]]])):
            self.assertEqual(reset.verify_runtime_identity(containers, volumes, 10_000), [])

    def test_runtime_from_another_checkout_is_rejected(self):
        containers, inspected, volumes = self.runtime_fixture(state="exited")
        inspected["container-0"]["Config"]["Labels"]["com.docker.compose.project.config_files"] = "/tmp/other/compose.yml"
        with patch.object(reset, "run", side_effect=lambda command: json.dumps([inspected[command[-1]]])):
            with self.assertRaisesRegex(reset.ResetError, "different Compose checkout"):
                reset.verify_runtime_identity(containers, volumes, 10_000)

    def test_all_paper_state_volumes_must_share_one_epoch_marker(self):
        volumes = {"position-management": "sbe-pm", "paper-exchange": "sbe-pex", "learning": "sbe-learning"}
        marker = {
            "epoch_id": "reset-test-epoch",
            "started_at_ms": 1_800_000_000_000,
            "initial_balance_usd": 10_000.0,
            "previous_epoch_id": "legacy",
        }
        with patch.object(reset, "read_current_epoch", return_value=marker):
            self.assertEqual(set(reset.verify_epoch_markers(volumes, marker)), set(volumes))
        with patch.object(reset, "read_current_epoch", side_effect=[marker, marker, {**marker, "epoch_id": "wrong"}]):
            with self.assertRaisesRegex(reset.ResetError, "disagree on the active epoch marker"):
                reset.verify_epoch_markers(volumes, marker)

    def test_runtime_balance_must_match_requested_epoch_balance(self):
        containers, inspected, volumes = self.runtime_fixture(state="exited")
        inspected["container-0"]["Config"]["Env"][0] = "PAPER_ACCOUNT_INITIAL_CASH=9000"
        with patch.object(reset, "run", side_effect=lambda command: json.dumps([inspected[command[-1]]])):
            with self.assertRaisesRegex(reset.ResetError, "expected 10000"):
                reset.verify_runtime_identity(containers, volumes, 10_000)

    def test_non_account_services_without_balance_env_are_safe_when_paper_boundaries_match(self):
        containers, inspected, volumes = self.runtime_fixture(state="exited")
        inspected["container-1"]["Config"]["Env"].remove("PAPER_ACCOUNT_INITIAL_CASH=10000")
        inspected["container-3"]["Config"]["Env"].remove("PAPER_ACCOUNT_INITIAL_CASH=10000")
        with patch.object(reset, "run", side_effect=lambda command: json.dumps([inspected[command[-1]]])):
            self.assertEqual(reset.verify_runtime_identity(containers, volumes, 10_000), [])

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
