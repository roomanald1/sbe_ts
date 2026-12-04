"""Incremental local index of Codex rollout events."""

import json
import sqlite3
from pathlib import Path

DB = Path.home() / ".cache/sbe-diagnostics/rollout-index.sqlite"

def connect():
    DB.parent.mkdir(parents=True, exist_ok=True)
    db = sqlite3.connect(DB, timeout=30)
    db.execute("PRAGMA journal_mode=WAL")
    db.executescript("""
        CREATE TABLE IF NOT EXISTS files (
            path TEXT PRIMARY KEY,
            device INTEGER,
            inode INTEGER,
            offset INTEGER,
            mtime_ns INTEGER
        );

        CREATE TABLE IF NOT EXISTS events (
            path TEXT,
            offset INTEGER,
            timestamp TEXT,
            kind TEXT,
            payload TEXT,
            PRIMARY KEY(path, offset)
        );

        CREATE INDEX IF NOT EXISTS events_kind_time
        ON events(kind, timestamp);
    """)
    db.executescript("""
        DROP VIEW IF EXISTS unique_events;
        CREATE VIEW unique_events AS
        WITH identified AS (
            SELECT *,
                CASE
                    WHEN substr(path, -6) = '.jsonl'
                     AND substr(path, -42, 36) GLOB
                         '????????-????-????-????-????????????'
                    THEN substr(path, -42, 36)
                    ELSE path
                END AS session_id
            FROM events
        ),
        ranked AS (
            SELECT *,
                ROW_NUMBER() OVER (
                    PARTITION BY session_id, offset,
                                 timestamp, kind, payload
                    ORDER BY path
                ) AS copy_rank
            FROM identified
        )
        SELECT session_id, path, offset, timestamp, kind, payload
        FROM ranked
        WHERE copy_rank = 1;
    """)
    return db

def ingest(db, path):
    path = Path(path).resolve()
    key = str(path)

    db.execute("BEGIN IMMEDIATE")

    try:
        with path.open("rb") as f:
            import os
            stat = os.fstat(f.fileno())

            row = db.execute(
                """SELECT device, inode, offset, mtime_ns
                   FROM files WHERE path=?""",
                (key,)
            ).fetchone()

            offset = 0

            if row:
                device, inode, previous, mtime = row

                if (
                    device != stat.st_dev
                    or inode != stat.st_ino
                    or previous > stat.st_size
                    or (
                        previous == stat.st_size
                        and mtime != stat.st_mtime_ns
                    )
                ):
                    db.execute(
                        "DELETE FROM events WHERE path=?",
                        (key,)
                    )
                else:
                    offset = previous

            start = offset
            f.seek(offset)
            count = 0

            while f.tell() < stat.st_size:
                position = f.tell()
                line = f.readline(stat.st_size - position)

                if not line.endswith(b"\n"):
                    break

                offset = f.tell()

                try:
                    event = json.loads(line)
                    payload = event.get("payload") or {}

                    if not isinstance(payload, dict):
                        continue

                    kind = (
                        "session_meta"
                        if event.get("type") == "session_meta"
                        else payload.get("type", "")
                    )

                    if kind not in {
                        "token_count",
                        "token_usage_record",
                        "item_completed",
                        "task_started",
                        "task_complete",
                        "session_meta"
                    }:
                        continue

                    db.execute(
                        """INSERT OR IGNORE INTO events
                           VALUES (?, ?, ?, ?, ?)""",
                        (
                            key,
                            position,
                            event.get("timestamp", ""),
                            kind,
                            json.dumps(payload)
                        )
                    )
                    count += 1

                except (ValueError, AttributeError):
                    continue

            db.execute(
                """INSERT OR REPLACE INTO files
                   VALUES (?, ?, ?, ?, ?)""",
                (
                    key,
                    stat.st_dev,
                    stat.st_ino,
                    offset,
                    stat.st_mtime_ns
                )
            )

        db.commit()
        return count, offset - start

    except BaseException:
        db.rollback()
        raise

def prune_duplicate_paths(db):
    """Remove missing paths only when all events survive elsewhere."""
    from rollouts import session_identity

    db.execute("BEGIN IMMEDIATE")

    try:
        paths = [
            row[0] for row in db.execute("SELECT path FROM files")
        ]

        surviving = {}
        for path in paths:
            if Path(path).is_file():
                surviving.setdefault(
                    session_identity(path), []
                ).append(path)

        removed_paths = removed_events = 0

        for path in paths:
            if Path(path).exists():
                continue

            candidates = surviving.get(session_identity(path), [])
            if not candidates:
                continue

            placeholders = ",".join("?" for _ in candidates)

            unmatched = db.execute(f"""
                SELECT COUNT(*) FROM events e
                WHERE e.path = ?
                AND NOT EXISTS (
                    SELECT 1 FROM events s
                    WHERE s.path IN ({placeholders})
                      AND s.offset = e.offset
                      AND s.timestamp = e.timestamp
                      AND s.kind = e.kind
                      AND s.payload = e.payload
                )
            """, (path, *candidates)).fetchone()[0]

            if unmatched or Path(path).exists():
                continue

            if not all(Path(c).is_file() for c in candidates):
                continue

            removed_events += db.execute(
                "DELETE FROM events WHERE path=?", (path,)
            ).rowcount

            db.execute("DELETE FROM files WHERE path=?", (path,))
            removed_paths += 1

        db.commit()
        return removed_paths, removed_events

    except BaseException:
        db.rollback()
        raise


def main():
    import argparse
    import time
    from rollouts import rollout_files

    parser = argparse.ArgumentParser()
    parser.add_argument("--hours", type=int, default=24)
    parser.add_argument("--files", type=int, default=100)
    args = parser.parse_args()

    start = time.perf_counter()
    paths = rollout_files(args.hours, args.files)
    count = size = 0

    with connect() as db:
        for path in paths:
            n, b = ingest(db, path)
            count += n
            size += b

        removed_paths, removed_events = prune_duplicate_paths(db)

        print("Stale duplicate paths removed:", removed_paths)
        print("Duplicate records removed:", removed_events)

        total = db.execute(
            "SELECT COUNT(*) FROM unique_events"
        ).fetchone()[0]

    print("Session files:", len(paths))
    print("New events:", count)
    print("Bytes scanned:", f"{size:,}")
    print("Indexed events:", f"{total:,}")
    print("Elapsed:", round(time.perf_counter()-start, 3), "s")
    print("Database:", DB)

if __name__ == "__main__":
    main()
