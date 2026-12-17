#!/usr/bin/env python3
"""Offline, irreversible removal of Insights Scout path records and tables."""

from __future__ import annotations

import argparse
import json
import sqlite3
from pathlib import Path
from typing import Any


def migrate(connection: sqlite3.Connection) -> dict[str, Any]:
    connection.execute("BEGIN IMMEDIATE")
    try:
        dropped_indexes = []
        for (name,) in connection.execute(
            "SELECT name FROM sqlite_master WHERE type='index' AND (name LIKE 'scout_path_%' OR name LIKE 'trade_price_path_%')"
        ).fetchall():
            connection.execute(f'DROP INDEX IF EXISTS "{name}"')
            dropped_indexes.append(name)
        dropped_tables = []
        for (name,) in connection.execute(
            "SELECT name FROM sqlite_master WHERE type='table' AND (name LIKE 'scout_path_%' OR name LIKE 'trade_price_path_%')"
        ).fetchall():
            connection.execute(f'DROP TABLE "{name}"')
            dropped_tables.append(name)
        deleted_records = 0
        if connection.execute(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='signal_records')"
        ).fetchone()[0]:
            deleted_records = connection.execute("DELETE FROM signal_records WHERE kind=6").rowcount
        connection.commit()
        return {
            "dropped_indexes": dropped_indexes,
            "dropped_tables": dropped_tables,
            "deleted_retired_kind_6_signal_records": deleted_records,
        }
    except Exception:
        connection.rollback()
        raise


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--database", required=True, type=Path, help="offline Insights SQLite database copy")
    parser.add_argument("--apply", action="store_true", help="apply irreversible deletion; default is preview")
    args = parser.parse_args()
    if not args.database.is_file():
        parser.error("database must be an existing offline copy")
    if not args.apply:
        print(f"SIM-05.2 Insights migration not applied; target copy: {args.database}")
        return 0
    connection = sqlite3.connect(args.database)
    try:
        print(json.dumps(migrate(connection), indent=2, sort_keys=True))
    finally:
        connection.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
