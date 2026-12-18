#!/usr/bin/env python3
"""Offline, irreversible SIM-05.2 removal of stored historical price paths.

Default mode previews the affected rows/tables. Apply only to an explicitly
approved offline database copy with --apply; AutoTrader never invokes this.
"""

from __future__ import annotations

import argparse
import json
import sqlite3
from pathlib import Path
from typing import Any


RETIRED_KEYS = frozenset(
    {
        "price_path",
        "pre_exit_price_path",
        "quote_path",
        "price_path_evidence",
        "pre_exit_price_path_evidence",
        "compact_price_path",
        "compact_quote_path",
        "historical_quote_points",
        "historical_quote_samples",
        "quote_samples",
        "price_samples",
        "price_path_samples",
        "post_exit_price_path_samples",
        "pre_exit_path_original_count",
        "post_exit_path_original_count",
        "price_path_total_samples",
        "price_path_truncated",
        "price_path_memory_window_truncated",
        "price_path_finalized",
        "price_path_epoch",
        "price_path_threshold_crossings",
        "threshold_crossings",
        "history_path_compacted",
        "price_path_event_sample_count",
        "price_path_event_maximum_gap_ms",
        "price_path_lifetime_evidence",
    }
)
SCALAR_RENAMES = {
    "price_path_restart_interrupted": "excursion_continuity_uncertain",
    "price_path_gross_mfe_percent": "running_mfe_percent",
    "price_path_gross_mae_percent": "running_mae_percent",
    "price_path_gross_mfe_at_ms": "running_mfe_at_ms",
    "price_path_gross_mae_at_ms": "running_mae_at_ms",
    "price_path_event_metrics_complete": "excursion_continuity_complete",
    "price_path_last_event_quote_source_system": "last_mark_source_system",
    "price_path_last_event_quote_source_epoch": "last_mark_source_epoch",
    "price_path_last_event_quote_source_cursor": "last_mark_source_cursor",
    "price_path_last_event_quote_source_record_id": "last_mark_source_record_id",
    "price_path_last_event_timestamp_ms": "last_mark_timestamp_ms",
}
READ_BATCH_SIZE = 256


def scrub(value: Any) -> tuple[Any, bool]:
    """Recursively remove only retired path fields, preserving other JSON data."""
    if isinstance(value, dict):
        changed = False
        result = {}
        for key, child in value.items():
            if key == "quote_path_evidence":
                replacement = {
                    "schema_version": 1,
                    "status": "unavailable",
                    "reason": "historical_quote_path_retired",
                }
                result[key] = replacement
                changed |= child != replacement
                continue
            if key in RETIRED_KEYS:
                changed = True
                continue
            target_key = SCALAR_RENAMES.get(key, key)
            cleaned, child_changed = scrub(child)
            result[target_key] = cleaned
            changed |= target_key != key
            changed |= child_changed
        return result, changed
    if isinstance(value, list):
        result = []
        changed = False
        for child in value:
            cleaned, child_changed = scrub(child)
            result.append(cleaned)
            changed |= child_changed
        return result, changed
    return value, False


def _table_names(connection: sqlite3.Connection, kind: str) -> list[str]:
    return [
        row[0]
        for row in connection.execute(
            "SELECT name FROM sqlite_master WHERE type=? ORDER BY name", (kind,)
        )
    ]


def _table_columns(connection: sqlite3.Connection, table: str) -> list[sqlite3.Row]:
    return list(connection.execute(f'PRAGMA table_info("{table}")'))


def _create_excursion_table(connection: sqlite3.Connection, name: str) -> None:
    connection.execute(
        f"""CREATE TABLE {name} (
            trade_id TEXT PRIMARY KEY,
            entry_timestamp_ms INTEGER NOT NULL,
            gross_mfe_percent REAL,
            gross_mae_percent REAL,
            continuity_complete INTEGER NOT NULL,
            continuity_uncertain INTEGER NOT NULL,
            gross_mfe_at_ms INTEGER,
            gross_mae_at_ms INTEGER,
            finalized INTEGER NOT NULL DEFAULT 0
        )"""
    )


def _copy_excursion_rows(
    connection: sqlite3.Connection, source: str, destination: str
) -> int:
    if source not in _table_names(connection, "table"):
        return 0
    columns = {row[1] for row in _table_columns(connection, source)}
    if "trade_id" not in columns:
        return 0
    target_columns = (
        "trade_id",
        "entry_timestamp_ms",
        "gross_mfe_percent",
        "gross_mae_percent",
        "continuity_complete",
        "continuity_uncertain",
        "gross_mfe_at_ms",
        "gross_mae_at_ms",
        "finalized",
    )
    defaults = {
        "gross_mfe_percent": None,
        "gross_mae_percent": None,
        "continuity_complete": 0,
        "continuity_uncertain": 1,
        "gross_mfe_at_ms": None,
        "gross_mae_at_ms": None,
        "finalized": 0,
    }
    source_columns = {
        "continuity_complete": "continuity_complete"
        if "continuity_complete" in columns
        else "event_metrics_complete",
        "continuity_uncertain": "continuity_uncertain"
        if "continuity_uncertain" in columns
        else "restart_interrupted",
    }
    select = ",".join(
        f'"{source_columns.get(column, column)}"'
        if source_columns.get(column, column) in columns
        else "NULL"
        for column in target_columns
    )
    before = connection.total_changes
    insert = f"INSERT OR IGNORE INTO {destination} VALUES ({','.join('?' for _ in target_columns)})"
    cursor = connection.execute(f'SELECT {select} FROM "{source}"')
    while rows := cursor.fetchmany(READ_BATCH_SIZE):
        for row in rows:
            values = dict(zip(target_columns, row))
            if (
                values["trade_id"] is None
                or not str(values["trade_id"]).strip()
                or values["entry_timestamp_ms"] is None
            ):
                continue
            for key, default in defaults.items():
                if values[key] is None:
                    values[key] = default
            connection.execute(insert, tuple(values[column] for column in target_columns))
    return connection.total_changes - before


def _remove_path_tables(connection: sqlite3.Connection) -> list[str]:
    removed = []
    for name in _table_names(connection, "table"):
        if name.startswith("trade_price_path_") or name == "dated_carry_price_path_samples":
            connection.execute(f'DROP TABLE "{name}"')
            removed.append(name)
    for name in _table_names(connection, "index"):
        if name.startswith("trade_price_path_") or name.startswith(
            "dated_carry_price_path_"
        ):
            connection.execute(f'DROP INDEX IF EXISTS "{name}"')
    return removed


def _scrub_json_columns(connection: sqlite3.Connection) -> int:
    """Stream JSON scrubbing in bounded, independently committed table chunks."""
    changed_rows = 0
    for table in _table_names(connection, "table"):
        columns = _table_columns(connection, table)
        if not columns:
            continue
        text_columns = [row[1] for row in columns if str(row[2]).upper() in {"TEXT", "JSON"}]
        if not text_columns:
            continue
        primary_key = [row[1] for row in sorted(columns, key=lambda col: col[5]) if row[5]]
        try:
            query = (
                f'SELECT rowid,{",".join(f"\"{column}\"" for column in text_columns)} FROM "{table}" LIMIT 0'
            )
            connection.execute(query).close()
            rowid_mode = True
        except sqlite3.OperationalError:
            if not primary_key:
                continue
            query = (
                f'SELECT {",".join(f"\"{column}\"" for column in primary_key + text_columns)} FROM "{table}" LIMIT 0'
            )
            connection.execute(query).close()
            rowid_mode = False
        trigger_rows = connection.execute(
            "SELECT name,sql FROM sqlite_master WHERE type='trigger' AND tbl_name=? AND sql IS NOT NULL",
            (table,),
        ).fetchall()
        connection.execute("BEGIN IMMEDIATE")
        try:
            # Some append-only audit/Scout tables derive source events on
            # update. Suppress those triggers during this intentional rewrite,
            # then restore their exact SQL before committing each table.
            for name, _ in trigger_rows:
                connection.execute(f'DROP TRIGGER "{name}"')
            set_clause = ",".join(f'"{column}"=?' for column in text_columns)
            cursor = connection.execute(query.removesuffix(" LIMIT 0"))
            while rows := cursor.fetchmany(READ_BATCH_SIZE):
                for row in rows:
                    row_key = row[0] if rowid_mode else tuple(row[: len(primary_key)])
                    values = list(row[1:] if rowid_mode else row[len(primary_key) :])
                    cleaned_values = []
                    dirty = False
                    for value in values:
                        if not isinstance(value, str):
                            cleaned_values.append(value)
                            continue
                        try:
                            decoded = json.loads(value)
                        except json.JSONDecodeError:
                            cleaned_values.append(value)
                            continue
                        cleaned, changed = scrub(decoded)
                        cleaned_values.append(
                            json.dumps(cleaned, separators=(",", ":")) if changed else value
                        )
                        dirty |= changed
                    if not dirty:
                        continue
                    if rowid_mode:
                        connection.execute(
                            f'UPDATE "{table}" SET {set_clause} WHERE rowid=?',
                            (*cleaned_values, row_key),
                        )
                    else:
                        where = " AND ".join(f'"{column}"=?' for column in primary_key)
                        connection.execute(
                            f'UPDATE "{table}" SET {set_clause} WHERE {where}',
                            (*cleaned_values, *row_key),
                        )
                    changed_rows += 1
            for _, definition in trigger_rows:
                connection.execute(definition)
            connection.commit()
        except Exception:
            connection.rollback()
            raise
    return changed_rows


def migrate(connection: sqlite3.Connection) -> dict[str, Any]:
    """Scrub JSON incrementally, then atomically retire path-specific schemas."""
    connection.row_factory = sqlite3.Row
    connection.commit()
    changed_rows = _scrub_json_columns(connection)
    connection.execute("BEGIN IMMEDIATE")
    try:
        staging = "sim052_trade_excursion_summaries"
        connection.execute(f'DROP TABLE IF EXISTS "{staging}"')
        _create_excursion_table(connection, staging)
        copied_existing = _copy_excursion_rows(connection, "trade_excursion_summaries", staging)
        copied_legacy = _copy_excursion_rows(
            connection, "trade_price_path_event_summary", staging
        )
        connection.execute("DROP TABLE IF EXISTS trade_excursion_summaries")
        connection.execute(f'ALTER TABLE "{staging}" RENAME TO trade_excursion_summaries')
        removed_tables = _remove_path_tables(connection)
        connection.commit()
        return {
            "copied_existing_excursion_rows": copied_existing,
            "copied_legacy_excursion_rows": copied_legacy,
            "removed_tables": removed_tables,
            "scrubbed_json_rows": changed_rows,
        }
    except Exception:
        connection.rollback()
        raise


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--database", required=True, type=Path, help="offline SQLite database copy")
    parser.add_argument(
        "--apply",
        action="store_true",
        help="apply irreversible deletion (default only reports target path; no writes)",
    )
    arguments = parser.parse_args()
    if not arguments.database.is_file():
        parser.error("database must be an existing offline copy")
    if not arguments.apply:
        print(f"SIM-05.2 migration not applied; target copy: {arguments.database}")
        print("Pass --apply only for an explicitly approved offline/maintenance copy.")
        return 0
    connection = sqlite3.connect(arguments.database)
    try:
        print(json.dumps(migrate(connection), indent=2, sort_keys=True))
    finally:
        connection.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
