#!/usr/bin/env python3
"""Offline, irreversible removal of legacy Scout quote-path data."""

from __future__ import annotations

import argparse
import json
import sqlite3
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


def migrate(connection: sqlite3.Connection) -> dict[str, Any]:
    connection.execute("BEGIN IMMEDIATE")
    try:
        objects = connection.execute(
            "SELECT type,name,tbl_name,sql FROM sqlite_master WHERE type IN ('table','index','trigger')"
        ).fetchall()
        tables = {row[1] for row in objects if row[0] == "table"}
        dropped_triggers: list[str] = []
        changed_rows = 0
        for table in ("scout_records", "scout_source_history_events", "scout_compact_checkpoints"):
            if table not in tables:
                continue
            table_triggers = [row for row in objects if row[0] == "trigger" and row[2] == table and row[3]]
            for _, name, _, _ in table_triggers:
                connection.execute(f'DROP TRIGGER "{name}"')
                dropped_triggers.append(name)
            columns = {row[1] for row in connection.execute(f'PRAGMA table_info("{table}")')}
            if "payload" not in columns:
                continue
            rows = connection.execute(f'SELECT rowid,payload FROM "{table}"').fetchall()
            for rowid, payload in rows:
                if not isinstance(payload, str):
                    continue
                try:
                    value = json.loads(payload)
                except json.JSONDecodeError:
                    continue
                cleaned, changed = scrub(value)
                if changed:
                    connection.execute(
                        f'UPDATE "{table}" SET payload=? WHERE rowid=?',
                        (json.dumps(cleaned, separators=(",", ":")), rowid),
                    )
                    changed_rows += 1
        for _, name, _, definition in objects:
            if not definition:
                continue
            if name.startswith("scout_path_") and objects:
                connection.execute(f'DROP {"INDEX" if any(row[0] == "index" and row[1] == name for row in objects) else "TABLE"} IF EXISTS "{name}"')
        for _, name, _, definition in objects:
            if name in dropped_triggers and definition:
                connection.execute(definition)
        connection.commit()
        return {"scrubbed_rows": changed_rows, "dropped_scout_path_objects": [row[1] for row in objects if row[1].startswith("scout_path_")]}
    except Exception:
        connection.rollback()
        raise


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--database", required=True, type=Path, help="offline Scout SQLite database copy")
    parser.add_argument("--apply", action="store_true", help="apply irreversible deletion; default is preview")
    args = parser.parse_args()
    if not args.database.is_file():
        parser.error("database must be an existing offline copy")
    if not args.apply:
        print(f"SIM-05.2 Scout migration not applied; target copy: {args.database}")
        return 0
    connection = sqlite3.connect(args.database)
    try:
        print(json.dumps(migrate(connection), indent=2, sort_keys=True))
    finally:
        connection.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
