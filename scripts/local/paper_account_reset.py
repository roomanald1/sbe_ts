#!/usr/bin/env python3
"""Create and activate a recoverable, isolated paper-account epoch.

This command only targets the repository's Compose paper simulator services. It
does not delete old state: it archives complete affected Docker volumes, verifies
the archive contents, then writes an epoch marker that makes services use fresh
database paths. AutoTrader migrates strategy configuration into the new epoch;
its operational positions, orders, reservations, and old-epoch outboxes are not
carried forward.
"""

from __future__ import annotations

import argparse
import gzip
import hashlib
import json
import math
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import sqlite3
import subprocess
import sys
import tarfile
import tempfile
import time
import uuid
from typing import Any


REPO_ROOT = Path(__file__).resolve().parents[2]
COMPOSE_FILE = Path("system/compose.yml")
REQUIRED_SERVICES = ("paper-exchange", "position-management", "auto-trader", "learning")
PAPER_ENDPOINTS = {
    "position-management": {"PAPER_EXCHANGE_RSOCKET_URL": "ws://paper-exchange:10006"},
    "auto-trader": {
        "POSITION_MANAGEMENT_RSOCKET_URL": "ws://position-management:10005",
        "PAPER_EXCHANGE_RSOCKET_URL": "ws://paper-exchange:10006",
    },
    "paper-exchange": {
        "POSITION_MANAGEMENT_RSOCKET_URL": "ws://position-management:10005",
        "PAPER_EXCHANGE_PORTFOLIO_ID": "paper-default",
        "PAPER_EXCHANGE_EXECUTION_LEDGER_FILE": "/data/paper_exchange_matches.sqlite",
    },
}
STATE_FILES = {
    "position-management": ("positions.sqlite", "auto_trader_state.sqlite"),
    "paper-exchange": ("paper_exchange_matches.sqlite",),
    "learning": ("learning_state.sqlite",),
}
MARKER_NAME = "paper_account_epoch.json"
SAFE_NAME = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_-]{0,79}$")


class ResetError(RuntimeError):
    pass


def parse_environment(raw: Any) -> dict[str, str]:
    if isinstance(raw, dict):
        return {str(key): str(value) for key, value in raw.items()}
    if isinstance(raw, list):
        result = {}
        for item in raw:
            key, sep, value = str(item).partition("=")
            if sep:
                result[key] = value
        return result
    return {}


def volume_name(compose: dict[str, Any], service: str) -> str:
    volumes = compose["services"][service].get("volumes", [])
    candidates = [
        mount for mount in volumes
        if mount.get("type") == "volume" and mount.get("target") == "/data"
    ]
    if len(candidates) != 1:
        raise ResetError(f"{service} must have exactly one named /data volume")
    source = candidates[0].get("source")
    resolved = compose.get("volumes", {}).get(source, {}).get("name")
    if not source or not resolved:
        raise ResetError(f"could not resolve {service} /data Docker volume")
    return resolved


def validate_compose_identity(compose: dict[str, Any], initial_balance: float) -> dict[str, str]:
    if compose.get("name") != "sbe-system":
        raise ResetError("Compose project identity is not the expected sbe-system paper deployment")
    services = compose.get("services", {})
    missing = [name for name in REQUIRED_SERVICES if name not in services]
    if missing:
        raise ResetError(f"required paper services are absent: {', '.join(missing)}")

    for name, expected in PAPER_ENDPOINTS.items():
        env = parse_environment(services[name].get("environment"))
        for key, value in expected.items():
            if env.get(key) != value:
                raise ResetError(f"{name}.{key} does not match the paper-only boundary")
        for key in env:
            upper = key.upper()
            if ("API_KEY" in upper or "API_SECRET" in upper or "PASSPHRASE" in upper
                    or "REAL_EXCHANGE" in upper or "LIVE_TRADING" in upper
                    or "LIVE_EXECUTION" in upper or upper in {"OKX_SECRET", "OKX_PASSPHRASE"}):
                raise ResetError(f"{name} has a live-exchange credential or mode variable ({key})")
        for key in ("EXECUTION_MODE", "TRADING_MODE", "EXCHANGE_MODE"):
            value = env.get(key)
            if value and value.lower() not in {"paper", "simulated", "simulation"}:
                raise ResetError(f"{name}.{key} is not explicitly paper/simulated")

    for name in REQUIRED_SERVICES:
        env = parse_environment(services[name].get("environment"))
        try:
            configured = float(env["PAPER_ACCOUNT_INITIAL_CASH"])
        except (KeyError, ValueError) as error:
            raise ResetError(f"{name} has no valid explicit PAPER_ACCOUNT_INITIAL_CASH") from error
        if configured != initial_balance:
            raise ResetError(
                f"{name} resolved PAPER_ACCOUNT_INITIAL_CASH={configured}; expected explicit {initial_balance}"
            )

    names = {
        name: volume_name(compose, name)
        for name in ("position-management", "paper-exchange", "learning")
    }
    return names


def active_database_filename(base_filename: str, epoch_id: str | None) -> str:
    if not epoch_id:
        return base_filename
    path = Path(base_filename)
    return f"{path.stem}.epoch-{epoch_id}{path.suffix}"


def volume_has_files(volume: str, filenames: tuple[str, ...]) -> bool:
    command = [
        "docker", "run", "--rm", "-v", f"{volume}:/source:ro", "--entrypoint", "sh",
        "busybox:1.36", "-c",
        'for file do if [ -f "/source/$file" ]; then echo "$file"; fi; done',
        "sh", *filenames,
    ]
    present = set(run(command).splitlines())
    return all(filename in present for filename in filenames)


def verify_sqlite_files(directory: Path) -> list[dict[str, Any]]:
    results = []
    for database in sorted(directory.rglob("*.sqlite")):
        connection = sqlite3.connect(database)
        try:
            status = connection.execute("PRAGMA integrity_check").fetchone()[0]
            if status != "ok":
                raise ResetError(f"backup database failed integrity_check: {database.name}: {status}")
            results.append({"path": str(database.relative_to(directory)), "integrity": status})
        finally:
            connection.close()
    return results


def verify_archive(archive_path: Path, required_files: tuple[str, ...]) -> dict[str, Any]:
    with tempfile.TemporaryDirectory(prefix="paper-account-backup-check-") as temporary:
        target = Path(temporary).resolve()
        with tarfile.open(archive_path, "r:gz") as archive:
            members = archive.getmembers()
            names = set()
            for member in members:
                item = PurePosixPath(member.name)
                if item.is_absolute() or ".." in item.parts:
                    raise ResetError(f"backup archive contains an unsafe path: {member.name}")
                if not (member.isfile() or member.isdir()):
                    raise ResetError(f"backup archive contains a non-regular entry: {member.name}")
                names.add(item.name)
            missing = [name for name in required_files if name not in names]
            if missing:
                raise ResetError(f"backup {archive_path.name} is missing state files: {missing}")
            archive.extractall(target)
        sqlite_results = verify_sqlite_files(target)
    return {
        "archive": archive_path.name,
        "sha256": sha256_file(archive_path),
        "required_files": list(required_files),
        "sqlite_integrity": sqlite_results,
        "recoverable": True,
    }


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def run(command: list[str], *, env: dict[str, str] | None = None, capture: bool = True) -> str:
    result = subprocess.run(
        command,
        cwd=REPO_ROOT,
        env=env,
        check=False,
        text=True,
        stdout=subprocess.PIPE if capture else None,
        stderr=subprocess.PIPE if capture else None,
    )
    if result.returncode:
        detail = (result.stderr or result.stdout or "").strip()
        raise ResetError(f"command failed ({result.returncode}): {' '.join(command)}\n{detail}")
    return result.stdout.strip() if result.stdout else ""


def compose_config(environment: dict[str, str]) -> dict[str, Any]:
    raw = run(["docker", "compose", "-f", str(COMPOSE_FILE), "config", "--format", "json"], env=environment)
    try:
        return json.loads(raw)
    except json.JSONDecodeError as error:
        raise ResetError(f"Compose did not return machine-readable JSON: {error}") from error


def inspect_compose_containers() -> list[dict[str, Any]]:
    # The operator may deliberately stop the trading stack before a reset.
    # Inspect stopped containers too: their immutable Compose configuration
    # and volume mounts are still available and are needed to prove the target.
    output = run(["docker", "compose", "-f", str(COMPOSE_FILE), "ps", "--all", "--format", "json"])
    if not output:
        raise ResetError("no Compose containers found for the requested paper deployment")
    try:
        parsed = json.loads(output)
        return parsed if isinstance(parsed, list) else [parsed]
    except json.JSONDecodeError:
        try:
            return [json.loads(line) for line in output.splitlines() if line.strip()]
        except json.JSONDecodeError as error:
            raise ResetError(f"could not parse Compose container identity: {error}") from error


def verify_runtime_identity(
    containers: list[dict[str, Any]],
    volumes: dict[str, str],
    initial_balance: float,
) -> list[str]:
    active: dict[str, dict[str, Any]] = {}
    for item in containers:
        service = item.get("Service") or item.get("service")
        container_id = item.get("ID") or item.get("Id") or item.get("id")
        if service and container_id:
            if service in active:
                raise ResetError(f"multiple Compose containers found for singleton service {service}")
            active[service] = item
    absent = [name for name in REQUIRED_SERVICES if name not in active]
    if absent:
        raise ResetError(f"cannot conclusively identify deployed paper service containers: {absent}")

    compose_file = str((REPO_ROOT / COMPOSE_FILE).resolve())
    compose_workdir = str((REPO_ROOT / COMPOSE_FILE).resolve().parent)

    target = {"paper-exchange", "position-management", "auto-trader", "learning"}
    stopped = sorted(
        name for name in active
        if (name in target or name == "insights" or name.startswith("strategy-"))
        and str(active[name].get("State") or active[name].get("state") or "").lower() == "running"
    )
    for service in REQUIRED_SERVICES:
        item = active[service]
        inspected = json.loads(run(["docker", "inspect", item.get("ID") or item.get("Id") or item.get("id")]))[0]
        labels = inspected.get("Config", {}).get("Labels", {})
        state = item.get("State") or item.get("state")
        if str(state).lower() not in {"running", "exited"}:
            raise ResetError(f"deployed {service} container is in unsupported state {state!r}")
        if labels.get("com.docker.compose.project") != "sbe-system":
            raise ResetError(f"deployed {service} is not owned by the expected Compose project")
        if labels.get("com.docker.compose.service") != service:
            raise ResetError(f"deployed container identity mismatch for {service}")
        if labels.get("com.docker.compose.project.config_files") != compose_file:
            raise ResetError(
                f"deployed {service} was created from a different Compose checkout; "
                f"expected {compose_file}, found {labels.get('com.docker.compose.project.config_files')}"
            )
        if labels.get("com.docker.compose.project.working_dir") != compose_workdir:
            raise ResetError(f"deployed {service} Compose working directory does not match this checkout")
        actual_env = parse_environment(inspected.get("Config", {}).get("Env"))
        for key in actual_env:
            upper = key.upper()
            if ("API_KEY" in upper or "API_SECRET" in upper or "PASSPHRASE" in upper
                    or "REAL_EXCHANGE" in upper or "LIVE_TRADING" in upper
                    or "LIVE_EXECUTION" in upper or upper in {"OKX_SECRET", "OKX_PASSPHRASE"}):
                raise ResetError(f"running {service} has a live-exchange credential or mode variable ({key})")
        for key, value in PAPER_ENDPOINTS.get(service, {}).items():
            if actual_env.get(key) != value:
                raise ResetError(f"deployed {service}.{key} is not paper-only")
        configured_balance = actual_env.get("PAPER_ACCOUNT_INITIAL_CASH")
        if configured_balance is None and service in {"paper-exchange", "position-management"}:
            raise ResetError(f"deployed {service} has no explicit paper-account starting balance")
        if configured_balance is not None:
            try:
                actual_balance = float(configured_balance)
            except ValueError as error:
                raise ResetError(f"deployed {service} has an invalid paper-account starting balance") from error
            if actual_balance != initial_balance:
                raise ResetError(
                    f"deployed {service} PAPER_ACCOUNT_INITIAL_CASH={actual_balance}; expected {initial_balance}"
                )
        mounts = inspected.get("Mounts", [])
        data_volumes = [m.get("Name") for m in mounts if m.get("Destination") == "/data"]
        expected_volume = volumes.get(service) or volumes.get("position-management")
        if data_volumes != [expected_volume]:
            raise ResetError(f"deployed {service} /data volume does not match Compose configuration")
    return stopped


def stream_volume_backup(volume: str, archive_path: Path) -> None:
    command = [
        "docker", "run", "--rm", "--pull=missing", "-v", f"{volume}:/source:ro",
        "busybox:1.36", "tar", "-cf", "-", "-C", "/source", ".",
    ]
    process = subprocess.Popen(command, cwd=REPO_ROOT, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    assert process.stdout is not None
    try:
        with gzip.open(archive_path, "wb", compresslevel=6) as compressed:
            shutil.copyfileobj(process.stdout, compressed, length=1024 * 1024)
        stderr = process.stderr.read().decode("utf-8", errors="replace") if process.stderr else ""
        code = process.wait()
        if code:
            raise ResetError(f"could not back up Docker volume {volume}: {stderr.strip()}")
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()


def write_marker(volume: str, marker: dict[str, Any]) -> None:
    payload = json.dumps(marker, sort_keys=True, separators=(",", ":")).encode()
    command = [
        "docker", "run", "--rm", "-i", "-v", f"{volume}:/target",
        "--entrypoint", "sh", "busybox:1.36", "-c",
        f"cat > /target/{MARKER_NAME}.new && mv /target/{MARKER_NAME}.new /target/{MARKER_NAME}",
    ]
    result = subprocess.run(command, cwd=REPO_ROOT, input=payload, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if result.returncode:
        raise ResetError(f"could not install paper epoch marker in {volume}: {result.stderr.decode(errors='replace')}")


def read_current_epoch(volume: str) -> dict[str, Any] | None:
    command = [
        "docker", "run", "--rm", "-v", f"{volume}:/source:ro", "--entrypoint", "sh",
        "busybox:1.36", "-c", f"cat /source/{MARKER_NAME} 2>/dev/null || true",
    ]
    raw = run(command)
    if not raw:
        return None
    try:
        marker = json.loads(raw)
        if not SAFE_NAME.fullmatch(str(marker.get("epoch_id", ""))):
            raise ResetError(f"invalid existing epoch marker in {volume}")
        if (not isinstance(marker.get("started_at_ms"), int)
                or marker["started_at_ms"] <= 0
                or not isinstance(marker.get("initial_balance_usd"), (int, float))
                or not math.isfinite(float(marker["initial_balance_usd"]))
                or not float(marker["initial_balance_usd"]) > 0):
            raise ResetError(f"incomplete existing epoch marker in {volume}")
        previous = marker.get("previous_epoch_id")
        if previous is not None and previous != "legacy" and not SAFE_NAME.fullmatch(str(previous)):
            raise ResetError(f"invalid previous epoch in {volume}")
        return marker
    except json.JSONDecodeError as error:
        raise ResetError(f"invalid existing epoch marker in {volume}: {error}") from error


def verify_epoch_markers(volumes: dict[str, str], expected: dict[str, Any]) -> dict[str, dict[str, Any] | None]:
    markers = {name: read_current_epoch(volume) for name, volume in volumes.items()}
    if any(marker != expected for marker in markers.values()):
        raise ResetError(f"paper services disagree on the active epoch marker: {markers}")
    return markers


def inspect_epoch_database(volume: str, filenames: tuple[str, ...], kind: str) -> dict[str, Any]:
    code = r'''import json, sqlite3, sys
kind = sys.argv[1]
paths = sys.argv[2:]
def connect(path):
    return sqlite3.connect("file:" + path + "?mode=ro", uri=True, timeout=10)
def has_table(db, table):
    return db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?", (table,)).fetchone() is not None
out = {"kind": kind}
if kind == "paper-exchange":
    db = connect("/data/" + paths[0])
    epoch = db.execute("SELECT source_epoch FROM match_ledger_meta WHERE id=1").fetchone()[0]
    events = [json.loads(row[0]) for row in db.execute("SELECT event_json FROM financial_evidence_events WHERE event_type='account_balance'")]
    openings = [e for e in events if e.get("boundary") == "opening" and e.get("source_record_id") == "opening-capital:paper-default"]
    matches = db.execute("SELECT COUNT(*) FROM match_requests").fetchone()[0]
    fills = db.execute("SELECT COUNT(*) FROM match_fills").fetchone()[0]
    out.update({"ledger_epoch": epoch, "opening_count": len(openings), "opening_balance_usd": openings[0].get("balances_by_currency", {}).get("USD") if len(openings) == 1 else None, "match_requests": matches, "match_fills": fills})
elif kind == "position-management":
    db = connect("/data/" + paths[0])
    meta = json.loads(db.execute("SELECT payload FROM ledger_meta WHERE id=1").fetchone()[0])
    counts = {}
    for table in ("trades", "resting_orders", "barrier_orders", "scheduled_runs", "dated_carry_positions", "topups"):
        counts[table] = db.execute("SELECT COUNT(*) FROM " + table).fetchone()[0] if has_table(db, table) else 0
    out.update({"initial_cash_usd": meta.get("initial_cash"), "pm_counts": counts})
    if len(paths) > 1:
        settings = connect("/data/" + paths[1])
        fields = {}
        for key in ("positions", "strategy_positions", "orders", "exploratory_event_reservations", "scout_execution_assignments", "feedback_outbox", "execution_feedback_outbox"):
            table = "setting_" + key
            if has_table(settings, table):
                raw = settings.execute("SELECT value FROM " + table + " WHERE id=1").fetchone()
                fields[key] = json.loads(raw[0]) if raw else None
            else:
                fields[key] = None
        reservations = settings.execute("SELECT COUNT(*) FROM durable_entry_reservations").fetchone()[0] if has_table(settings, "durable_entry_reservations") else 0
        out.update({"auto_trader_fields": fields, "durable_entry_reservations": reservations})
elif kind == "learning":
    db = connect("/data/" + paths[0])
    out["integrity"] = db.execute("PRAGMA integrity_check").fetchone()[0]
print(json.dumps(out))'''
    result = run([
        # Read-only SQLite connections to WAL databases may need to create the
        # transient -shm index when no writer is present. The embedded probe
        # still opens every database with mode=ro and never mutates records.
        "docker", "run", "--rm", "--pull=missing", "-v", f"{volume}:/data",
        "python:3.12-alpine", "python", "-c", code, kind, *filenames,
    ])
    try:
        return json.loads(result)
    except json.JSONDecodeError as error:
        raise ResetError(f"could not parse fresh {kind} epoch database evidence") from error


def wait_for_healthy(services: list[str], timeout_seconds: int = 300) -> None:
    deadline = time.monotonic() + timeout_seconds
    while time.monotonic() < deadline:
        output = run(["docker", "compose", "-f", str(COMPOSE_FILE), "ps", "--format", "json"])
        try:
            parsed = json.loads(output)
            items = parsed if isinstance(parsed, list) else [parsed]
        except json.JSONDecodeError:
            items = [json.loads(line) for line in output.splitlines() if line.strip()]
        states = {
            item.get("Service") or item.get("service"): (item.get("Health") or item.get("health") or "")
            for item in items
        }
        if all(states.get(service) == "healthy" for service in services):
            return
        time.sleep(3)
    raise ResetError(f"timed out waiting for healthy services: {services}")


def reset(args: argparse.Namespace) -> dict[str, Any]:
    if not args.initial_balance_usd > 0 or not float(args.initial_balance_usd) < float("inf"):
        raise ResetError("initial balance must be a finite positive amount")
    balance = float(args.initial_balance_usd)
    environment = os.environ.copy()
    environment["PAPER_ACCOUNT_INITIAL_CASH"] = format(balance, ".15g")
    # The new epoch remains inert until an operator explicitly resumes it.
    # Strategy/Insights containers are only restored if they were running
    # before quiescence; AutoTrader itself starts paused in all cases.
    environment["AUTO_TRADER_ENTRIES_PAUSED"] = "true"
    config = compose_config(environment)
    volumes = validate_compose_identity(config, balance)
    containers = inspect_compose_containers()
    services_to_stop = verify_runtime_identity(containers, volumes, balance)
    if any(service.startswith("strategy-scout-") for service in services_to_stop):
        # Compose excludes profile services from unqualified start commands,
        # even when they were running and were explicitly stopped above.
        environment["COMPOSE_PROFILES"] = "scout-workers"
    if not args.execute:
        return {
            "status": "preflight_ok",
            "project": config["name"],
            "paper_services": list(REQUIRED_SERVICES),
            "services_to_quiesce": services_to_stop,
            "required_paper_containers": {
                name: str(next(
                    (item.get("State") or item.get("state") for item in containers
                     if (item.get("Service") or item.get("service")) == name), "unknown"
                ))
                for name in REQUIRED_SERVICES
            },
            "state_volumes": volumes,
            "initial_balance_usd": balance,
            "learning_observation_only": parse_environment(
                config["services"]["learning"].get("environment")
            ).get("LEARNING_OBSERVATION_ONLY", "false"),
        }

    epoch_id = args.epoch_id or f"reset-{int(time.time())}-{uuid.uuid4().hex[:10]}"
    if not SAFE_NAME.fullmatch(epoch_id):
        raise ResetError("epoch id must contain only ASCII letters, digits, hyphens, or underscores")
    markers = {name: read_current_epoch(volume) for name, volume in volumes.items()}
    existing_ids = {item.get("epoch_id") for item in markers.values() if item}
    if len(existing_ids) > 1:
        raise ResetError("affected paper volumes do not agree on their active epoch")
    active_epoch = next(iter(existing_ids), None)
    prior_ids = {item.get("previous_epoch_id") for item in markers.values() if item}
    if len(prior_ids) > 1:
        raise ResetError("affected paper volumes do not agree on their previous epoch")
    previous_pointer = next(iter(prior_ids), "legacy")
    if previous_pointer is None:
        raise ResetError("existing paper epoch marker has no recoverable previous epoch")
    pending_epoch = None
    backup_source_epoch = active_epoch
    if active_epoch:
        active_files_present = all(
            volume_has_files(
                volumes[service],
                tuple(active_database_filename(name, active_epoch) for name in STATE_FILES[service]),
            )
            for service in STATE_FILES
        )
        if not active_files_present:
            # A prior attempt may have atomically published the marker and
            # failed before recreating all services. Preserve that attempt in
            # this run's volume archives, but migrate configuration from its
            # prior, fully initialized epoch instead.
            pending_epoch = active_epoch
            backup_source_epoch = None if previous_pointer == "legacy" else previous_pointer
            previous_epoch = previous_pointer
        else:
            previous_epoch = active_epoch
    else:
        previous_epoch = "legacy"
    if epoch_id == previous_epoch:
        raise ResetError("new epoch id must differ from the active epoch")

    # Compile all replacement services before quiescence. A build failure is
    # then a non-disruptive preflight failure rather than an outage.
    run(["docker", "compose", "-f", str(COMPOSE_FILE), "build", *REQUIRED_SERVICES], env=environment)

    backup_root = Path(args.backup_dir).expanduser().resolve()
    timestamp = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime())
    destination = backup_root / f"paper-account-reset-{timestamp}-{epoch_id}"
    destination.mkdir(parents=True, exist_ok=False)
    if services_to_stop:
        run(["docker", "compose", "-f", str(COMPOSE_FILE), "stop", *services_to_stop], capture=True)

    backups = {}
    epoch_activation_started = False
    try:
        expected = {
            "position-management": (
                *(active_database_filename(name, backup_source_epoch) for name in STATE_FILES["position-management"]),
            ),
            "paper-exchange": (
                *(active_database_filename(name, backup_source_epoch) for name in STATE_FILES["paper-exchange"]),
            ),
            "learning": (
                *(active_database_filename(name, backup_source_epoch) for name in STATE_FILES["learning"]),
            ),
        }
        for service, volume in volumes.items():
            archive_path = destination / f"{service}.tar.gz"
            stream_volume_backup(volume, archive_path)
            backups[service] = verify_archive(archive_path, expected[service])

        marker = {
            "epoch_id": epoch_id,
            "started_at_ms": int(time.time() * 1000),
            "initial_balance_usd": balance,
            "previous_epoch_id": previous_epoch,
        }
        epoch_activation_started = True
        for volume in volumes.values():
            write_marker(volume, marker)

        manifest = {
            "reset_timestamp_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "epoch": marker,
            "backup_location": str(destination),
            "backups": backups,
            "state_volumes": volumes,
            "recovered_incomplete_epoch": pending_epoch,
            "learning_observation_only": parse_environment(
                config["services"]["learning"].get("environment")
            ).get("LEARNING_OBSERVATION_ONLY", "false"),
        }
        manifest_path = destination / "manifest.json"
        manifest_path.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")

        for service in ("paper-exchange", "learning", "position-management", "auto-trader"):
            run([
                "docker", "compose", "-f", str(COMPOSE_FILE), "up", "-d", "--no-deps",
                "--force-recreate", service,
            ], env=environment)
            wait_for_healthy([service])

        active_epoch = marker["epoch_id"]
        pex = inspect_epoch_database(
            volumes["paper-exchange"],
            (active_database_filename("paper_exchange_matches.sqlite", active_epoch),),
            "paper-exchange",
        )
        pm = inspect_epoch_database(
            volumes["position-management"],
            (
                active_database_filename("positions.sqlite", active_epoch),
                active_database_filename("auto_trader_state.sqlite", active_epoch),
            ),
            "position-management",
        )
        learning = inspect_epoch_database(
            volumes["learning"],
            (active_database_filename("learning_state.sqlite", active_epoch),),
            "learning",
        )
        active_markers = verify_epoch_markers(volumes, marker)
        if (pex.get("opening_count") != 1 or pex.get("opening_balance_usd") != balance
                or pex.get("match_requests") != 0 or pex.get("match_fills") != 0):
            raise ResetError(f"fresh Paper Exchange epoch failed account checks: {pex}")
        if pm.get("initial_cash_usd") != balance:
            raise ResetError(f"fresh Position Management epoch has wrong initial cash: {pm}")
        counts = pm.get("pm_counts", {})
        if any(value != 0 for value in counts.values()):
            raise ResetError(f"fresh Position Management epoch inherited trading state: {counts}")
        fields = pm.get("auto_trader_fields", {})
        for key in ("positions", "strategy_positions", "orders", "exploratory_event_reservations",
                    "scout_execution_assignments", "feedback_outbox", "execution_feedback_outbox"):
            if fields.get(key) not in (None, {}, []):
                raise ResetError(f"fresh AutoTrader epoch inherited {key}: {fields[key]}")
        if pm.get("durable_entry_reservations") != 0:
            raise ResetError("fresh AutoTrader epoch inherited durable entry reservations")
        if learning.get("integrity") != "ok":
            raise ResetError("fresh Learning epoch failed SQLite integrity check")
        others = [service for service in services_to_stop if service not in REQUIRED_SERVICES]
        if others:
            run(["docker", "compose", "-f", str(COMPOSE_FILE), "start", *others], env=environment)
            wait_for_healthy(others)
        manifest["verification"] = {
            "epoch_id": active_epoch,
            "epoch_markers": active_markers,
            "active_database_files": {
                "paper_exchange": active_database_filename("paper_exchange_matches.sqlite", active_epoch),
                "position_management": active_database_filename("positions.sqlite", active_epoch),
                "auto_trader": active_database_filename("auto_trader_state.sqlite", active_epoch),
                "learning": active_database_filename("learning_state.sqlite", active_epoch),
            },
            "paper_exchange": pex,
            "position_management_and_auto_trader": pm,
            "learning": learning,
            "all_open_positions_orders_reservations_zero": True,
            "new_epoch_opening_balance_usd": balance,
            "healthy_services": [*REQUIRED_SERVICES, *others],
            "new_epoch_trade_lifecycle": "covered by isolated crate integration regressions",
            "auto_trader_entries_paused": True,
            "recovered_incomplete_epoch": pending_epoch,
        }
        manifest["status"] = "services_restarted_and_fresh_state_verified"
        manifest_path.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
        return manifest
    except Exception as reset_error:
        # Never restore trading services after a failed reset: the operator
        # requested quiescence, and a partial activation must remain inert.
        # Stopping an already stopped service is harmless and prevents a
        # partially restarted epoch from continuing without full verification.
        if epoch_activation_started:
            try:
                to_stop = sorted(set(services_to_stop) | set(REQUIRED_SERVICES))
                run(["docker", "compose", "-f", str(COMPOSE_FILE), "stop", *to_stop], capture=True)
            except Exception as stop_error:
                raise ResetError(
                    f"reset failed after epoch activation and services could not be held stopped; "
                    f"recoverable backup material remains at {destination}: {stop_error}"
                ) from reset_error
        raise


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--initial-balance-usd", type=float, required=True,
                        help="explicit opening balance for the new paper epoch")
    parser.add_argument("--epoch-id", help="optional explicit epoch id; generated by default")
    parser.add_argument("--backup-dir", default="backups/paper-account-reset",
                        help="local directory in which recoverable volume archives are stored")
    parser.add_argument("--execute", action="store_true",
                        help="quiesce services, archive all affected volumes, initialize epoch, and restart")
    args = parser.parse_args()
    try:
        result = reset(args)
    except ResetError as error:
        print(f"BLOCKED: {error}", file=sys.stderr)
        return 2
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
