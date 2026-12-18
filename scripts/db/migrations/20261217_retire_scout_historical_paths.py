#!/usr/bin/env python3
"""Offline, irreversible removal of legacy Scout quote-path data."""

from __future__ import annotations

import argparse
import os
import json
import sqlite3
import tempfile
from pathlib import Path
from typing import Any

PATH_KEYS = frozenset({
    "sourceQuotePath", "quoteFxPath", "source_quote_path", "quote_fx_path",
    "sourceEvents", "source_events", "quote_path",
    "counterfactual_path", "counterfactualPath", "quotePath",
    "path_high", "path_low", "pathHigh", "pathLow", "price_samples", "priceSamples",
    "quote_points", "quotePoints", "historical_quotes", "historicalQuotes",
})
PATH_EVIDENCE_METADATA_KEYS = frozenset({
    "completeness_basis", "first_source_event_timestamp", "last_source_event_timestamp",
    "source_freshness_ms", "sample_count", "maximum_gap_ms",
    "source_timestamps_monotonic", "coverage_status", "coverage_ratio",
})


def scrub(value: Any, in_path_evidence: bool = False) -> tuple[Any, bool]:
    if isinstance(value, dict):
        output = {}
        changed = False
        for key, child in value.items():
            if key == "quote_path_evidence":
                output[key] = {"schemaVersion": 1, "status": "unavailable", "reason": "historical_quote_path_retired"}
                changed = True
                continue
            if key in {"scout_path_evidence"}:
                excursion = {
                    "schema_version": 1,
                    "status": "incomplete",
                    "complete": False,
                    "reason": "historical_path_retired",
                }
                if isinstance(child, dict):
                    for metric in (
                        "maximum_favorable_excursion_percent",
                        "maximum_adverse_excursion_percent",
                        "long_mfe_percent", "long_mae_percent",
                        "short_mfe_percent", "short_mae_percent",
                        "direction", "executable_side",
                    ):
                        candidate = child.get(metric)
                        if isinstance(candidate, (int, float, str)) and not isinstance(candidate, bool):
                            excursion[metric] = candidate
                output[key] = excursion
                changed = True
                continue
            if key == "scout_path" and isinstance(child, dict):
                # Keep only the running extrema needed by an active Scout.
                # Restart continuity is deliberately marked uncertain; no old
                # timestamps, sample counts, gaps or source path are restored.
                output["scout_excursion"] = {
                    "maximum_favorable_excursion_percent": child.get("maximum_favorable_excursion_percent"),
                    "maximum_adverse_excursion_percent": child.get("maximum_adverse_excursion_percent"),
                    "continuity_uncertain": True,
                    "checkpoint_at_ms": child.get("checkpoint_at_ms", 0),
                }
                changed = True
                continue
            if in_path_evidence and key in PATH_EVIDENCE_METADATA_KEYS:
                changed = True
                continue
            if in_path_evidence and key in {"samples", "points", "sourceRecordIds", "source_record_ids"}:
                changed = True
                continue
            if key in PATH_KEYS:
                changed = True
                continue
            clean_child, child_changed = scrub(child, in_path_evidence)
            output[key] = clean_child
            changed |= child_changed
        return output, changed
    if isinstance(value, list):
        output = []
        changed = False
        for child in value:
            clean_child, child_changed = scrub(child, in_path_evidence)
            output.append(clean_child)
            changed |= child_changed
        return output, changed
    return value, False


def _create_live_schema(target: sqlite3.Connection) -> None:
    target.executescript(
        """
        PRAGMA journal_mode=DELETE;
        PRAGMA synchronous=FULL;
        CREATE TABLE scout_records(collection TEXT NOT NULL, record_key TEXT NOT NULL, payload TEXT NOT NULL, PRIMARY KEY(collection,record_key));
        CREATE INDEX scout_instances_by_timestamp ON scout_records(CAST(json_extract(payload,'$.timestamp') AS INTEGER),record_key) WHERE collection='scout_instances';
        CREATE INDEX scout_outcomes_by_evaluated_at ON scout_records(CAST(json_extract(payload,'$.evaluated_timestamp_ms') AS INTEGER),record_key) WHERE collection='outcomes';
        CREATE INDEX scout_search_ledger_by_as_of ON scout_records(CAST(json_extract(payload,'$.as_of_timestamp_ms') AS INTEGER),record_key) WHERE collection='scout_search_ledger';
        CREATE TABLE scout_configuration(id INTEGER PRIMARY KEY CHECK(id=1), strategies TEXT NOT NULL, max_active_samples INTEGER NOT NULL, max_active_positions INTEGER NOT NULL, max_sample_notional REAL NOT NULL, stop_loss_percent REAL NOT NULL, take_profit_percent REAL NOT NULL);
        CREATE TABLE scout_metadata(id INTEGER PRIMARY KEY CHECK(id=1), variant_rotation_cursor INTEGER NOT NULL, lifecycle_updated_at_ms INTEGER NOT NULL);
        CREATE TABLE scout_worker_results(assignment_id TEXT PRIMARY KEY, request_hash BLOB NOT NULL, result_json BLOB NOT NULL, completed_at_ms INTEGER NOT NULL);
        CREATE TABLE scout_learning_candidate_batches(sequence INTEGER PRIMARY KEY AUTOINCREMENT, request_id TEXT NOT NULL UNIQUE, request_hash BLOB NOT NULL, payload_json BLOB NOT NULL, created_at_ms INTEGER NOT NULL, in_flight INTEGER NOT NULL DEFAULT 0);
        CREATE INDEX scout_learning_candidate_batches_fifo ON scout_learning_candidate_batches(in_flight,sequence);
        """
    )


def _compact_payload(payload: str) -> str:
    value, _ = scrub(json.loads(payload))
    return json.dumps(value, separators=(",", ":"), ensure_ascii=False)


def rebuild_database(database: Path) -> dict[str, Any]:
    """Rebuild a STOPPED Scout DB with bounded/restart-critical rows only.

    No backup is created. The caller must ensure the owning worker is stopped
    and no other process has the SQLite files open.
    """
    database = database.resolve()
    if database.stem == "risk-adjusted-monthly-momentum":
        raise RuntimeError("risk-adjusted-monthly-momentum is excluded while its live position remains active")
    before_files = [Path(str(database) + suffix) for suffix in ("", "-wal", "-shm")]
    before_allocated = sum(path.stat().st_blocks * 512 for path in before_files if path.exists())
    before_bytes = sum(path.stat().st_size for path in before_files if path.exists())
    fd, temporary_name = tempfile.mkstemp(prefix=f".{database.name}.", suffix=".rebuild", dir=database.parent)
    os.close(fd)
    temporary = Path(temporary_name)
    source = sqlite3.connect(database)
    target = sqlite3.connect(temporary)
    try:
        source.execute("PRAGMA busy_timeout=5000")
        checkpoint = source.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone()
        if checkpoint and checkpoint[0] != 0:
            raise RuntimeError(f"WAL checkpoint busy; refusing rebuild: {checkpoint}")
        integrity = source.execute("PRAGMA integrity_check").fetchone()[0]
        if integrity != "ok":
            raise RuntimeError(f"source integrity_check failed: {integrity}")
        source.execute("BEGIN")
        config = source.execute("SELECT * FROM scout_configuration ORDER BY id").fetchall()
        metadata = source.execute("SELECT * FROM scout_metadata ORDER BY id").fetchall()
        if len(config) != 1 or len(metadata) != 1:
            raise RuntimeError("required Scout configuration/metadata missing; refusing rebuild")

        _create_live_schema(target)
        target.executemany("INSERT INTO scout_configuration VALUES(?,?,?,?,?,?,?)", config)
        target.executemany("INSERT INTO scout_metadata VALUES(?,?,?)", metadata)

        # Durable Learning handoff and idempotent worker receipts are retained
        # byte-for-byte. In-flight is reset by the deployed startup recovery.
        for table, columns in (
            ("scout_worker_results", "assignment_id,request_hash,result_json,completed_at_ms"),
            ("scout_learning_candidate_batches", "sequence,request_id,request_hash,payload_json,created_at_ms,in_flight"),
        ):
            names = {row[1] for row in source.execute(f'PRAGMA table_info("{table}")')}
            if not names:
                continue
            cursor = source.execute(f"SELECT {columns} FROM {table}")
            insert = f"INSERT INTO {table}({columns}) VALUES({','.join('?' for _ in columns.split(','))})"
            for row in cursor:
                row = list(row)
                if table == "scout_worker_results":
                    try:
                        row[2] = _compact_payload(bytes(row[2]).decode()) if isinstance(row[2], bytes) else _compact_payload(row[2])
                    except (UnicodeDecodeError, json.JSONDecodeError):
                        raise RuntimeError("invalid cached result JSON; refusing unsafe rewrite")
                else:
                    try:
                        payload = json.loads(bytes(row[3]).decode() if isinstance(row[3], bytes) else row[3])
                    except (UnicodeDecodeError, json.JSONDecodeError) as error:
                        raise RuntimeError(f"invalid pending Learning batch {row[1]}: {error}")
                    cleaned, changed = scrub(payload)
                    if changed:
                        raise RuntimeError(f"pending Learning batch {row[1]} contains path data; hash-preserving cleanup is unsafe")
                target.execute(insert, row)

        record_table = source.execute(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='scout_records'"
        ).fetchone()
        retained = 0
        if record_table:
            collections = [
                "seen", "pairs", "outbox", "scout_sample_at_ms", "scout_sample_active_scenarios",
                "scout_plan_profiles", "scout_pending_samples", "scout_observation_results",
                "scout_learning_profiles",
            ]
            for collection in collections:
                rows = source.execute(
                    "SELECT record_key,payload FROM scout_records WHERE collection=? ORDER BY record_key",
                    (collection,),
                )
                for key, payload in rows:
                    target.execute("INSERT INTO scout_records VALUES(?,?,?)", (collection, key, _compact_payload(payload)))
                    retained += 1

            bounded_queries = (
                ("outcomes", "CAST(json_extract(payload,'$.evaluated_timestamp_ms') AS INTEGER) DESC,record_key DESC", 4096),
                ("scout_plan_results", "record_key DESC", 32),
                ("scout_search_ledger", "record_key DESC", 32),
            )
            for collection, ordering, limit in bounded_queries:
                rows = source.execute(
                    f"SELECT record_key,payload FROM scout_records WHERE collection=? ORDER BY {ordering} LIMIT ?",
                    (collection, limit),
                )
                for key, payload in rows:
                    target.execute("INSERT INTO scout_records VALUES(?,?,?)", (collection, key, _compact_payload(payload)))
                    retained += 1

            # Preserve the same latest audit groups hydrated at startup.
            rows = source.execute(
                """SELECT record_key,payload FROM scout_records WHERE collection='scout_active_audits'
                   ORDER BY (SELECT MAX(CAST(json_extract(audit.value,'$.timestamp') AS INTEGER))
                             FROM json_each(scout_records.payload) AS audit) DESC,record_key DESC LIMIT 128"""
            )
            for key, payload in rows:
                target.execute("INSERT INTO scout_records VALUES('scout_active_audits',?,?)", (key, _compact_payload(payload)))
                retained += 1

            # Keep the same bounded recent instance cache used by startup plus
            # every unresolved thesis record needed by the live evaluator.
            rows = source.execute(
                """SELECT record_key,payload FROM (
                     SELECT record_key,payload FROM scout_records
                     WHERE collection='scout_instances' AND json_valid(payload)
                       AND (json_extract(payload,'$.scout_exit_scenario') IS NULL OR json_extract(payload,'$.scout_exit_scenario')='strategy')
                       AND json_extract(payload,'$.scout_net_return_percent') IS NULL
                       AND json_extract(payload,'$.scout_thesis_failure_exit_net_return_percent') IS NULL
                       AND json_extract(payload,'$.scout_thesis_failure_stop_timestamp_ms') IS NULL
                     UNION
                     SELECT record_key,payload FROM (
                       SELECT record_key,payload FROM scout_records WHERE collection='scout_instances'
                       ORDER BY CAST(json_extract(payload,'$.timestamp') AS INTEGER) DESC,record_key DESC LIMIT 4096
                     )
                   ) ORDER BY CAST(json_extract(payload,'$.timestamp') AS INTEGER) DESC,record_key DESC"""
            )
            for key, payload in rows:
                target.execute("INSERT OR REPLACE INTO scout_records VALUES('scout_instances',?,?)", (key, _compact_payload(payload)))
                retained += 1

        target.commit()
        target.execute("PRAGMA optimize")
        target_integrity = target.execute("PRAGMA integrity_check").fetchone()[0]
        if target_integrity != "ok":
            raise RuntimeError(f"rebuilt integrity_check failed: {target_integrity}")
        # Verify the destructive target has no path archive objects and every
        # persisted operational payload is path-free.
        objects = target.execute("SELECT name FROM sqlite_master WHERE name LIKE 'scout_source_history%' OR name LIKE 'scout_path_%'").fetchall()
        if objects:
            raise RuntimeError(f"obsolete objects survived rebuild: {objects}")
        remaining_path_fields = 0
        for payload, in target.execute("SELECT payload FROM scout_records"):
            value = json.loads(payload)
            def has_path_key(node: Any) -> bool:
                if isinstance(node, dict):
                    return any(key in PATH_KEYS or has_path_key(child) for key, child in node.items())
                if isinstance(node, list):
                    return any(has_path_key(child) for child in node)
                return False
            remaining_path_fields += int(has_path_key(value))
        if remaining_path_fields:
            raise RuntimeError(f"{remaining_path_fields} persisted records still contain historical path fields")
        pending_batches = target.execute("SELECT COUNT(*) FROM scout_learning_candidate_batches").fetchone()[0]
        worker_receipts = target.execute("SELECT COUNT(*) FROM scout_worker_results").fetchone()[0]
        target.close()
        source.commit()
        source.close()
        for suffix in ("-wal", "-shm"):
            Path(f"{database}{suffix}").unlink(missing_ok=True)
        os.replace(temporary, database)
        dir_fd = os.open(database.parent, os.O_RDONLY)
        try:
            os.fsync(dir_fd)
        finally:
            os.close(dir_fd)
        after_files = [Path(str(database) + suffix) for suffix in ("", "-wal", "-shm")]
        after_allocated = sum(path.stat().st_blocks * 512 for path in after_files if path.exists())
        after_bytes = sum(path.stat().st_size for path in after_files if path.exists())
        return {
            "before_bytes": before_bytes,
            "before_allocated_bytes": before_allocated,
            "after_bytes": after_bytes,
            "after_allocated_bytes": after_allocated,
            "reclaimed_allocated_bytes": max(0, before_allocated - after_allocated),
            "retained_record_rows": retained,
            "pending_learning_batches": pending_batches,
            "worker_result_receipts": worker_receipts,
            "historical_path_fields": remaining_path_fields,
            "integrity_check": target_integrity,
        }
    except Exception:
        try:
            target.close()
        except Exception:
            pass
        try:
            source.close()
        except Exception:
            pass
        temporary.unlink(missing_ok=True)
        raise


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--database", required=True, type=Path, help="offline Scout SQLite database copy")
    parser.add_argument("--apply", action="store_true", help="recreate the compact database and irreversibly discard Scout research/source history; requires stopped worker")
    args = parser.parse_args()
    if not args.database.is_file():
        parser.error("database must be an existing offline copy")
    if not args.apply:
        print(f"SIM-05.2 Scout migration not applied; target copy: {args.database}")
        return 0
    print(json.dumps(rebuild_database(args.database), indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
