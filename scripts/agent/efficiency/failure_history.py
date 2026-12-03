"""Compact recurring failure diagnostics."""

import hashlib
import re
import sqlite3
import time
from pathlib import Path
from common import CACHE

DB = CACHE / "failure-history.sqlite"

def signature(path):
    patterns = (
        "panicked at",
        "assertion",
        "error[",
        "error:",
        "timed out",
        "did not fill",
        "did not retain",
        "connection refused",
    )

    matches = []

    with Path(path).open(errors="replace") as f:
        for line in f:
            line = line.strip()

            if not any(p in line.lower() for p in patterns):
                continue

            if line.startswith("error: test failed"):
                continue

            line = re.sub(r'\{.*', '{...}', line)
            line = re.sub(r'\b[0-9a-f]{32,}\b', '<id>', line)
            line = re.sub(r'\.rs:\d+:\d+', '.rs:<line>', line)
            line = line[:300]

            if line not in matches:
                matches.append(line)

            if len(matches) >= 8:
                break

    if not matches:
        return None, []

    key = hashlib.sha256(
        "\n".join(matches).encode()
    ).hexdigest()

    return key, matches

def record(cmd, path, rc):
    key, messages = signature(path) if rc else (None, [])
    command = " ".join(cmd)

    with sqlite3.connect(DB, timeout=10) as db:
        db.execute("""
            CREATE TABLE IF NOT EXISTS attempts (
                timestamp REAL,
                command TEXT,
                signature TEXT,
                exit_code INTEGER,
                log TEXT
            )
        """)

        db.execute(
            "INSERT INTO attempts VALUES (?, ?, ?, ?, ?)",
            (time.time(), command, key, rc, str(path))
        )

        if not key:
            return

        last_success = db.execute("""
            SELECT COALESCE(MAX(timestamp), 0)
            FROM attempts
            WHERE command=? AND exit_code=0
        """, (command,)).fetchone()[0]

        count = db.execute("""
            SELECT COUNT(*) FROM attempts
            WHERE command=? AND signature=?
              AND exit_code != 0
              AND timestamp > ?
        """, (
            command, key,
            max(last_success, time.time()-86400)
        )).fetchone()[0]

    print("\n=== FAILURE DIAGNOSTICS ===")
    print("Signature:", key[:16])
    print("Matching failures in 24h:", count)

    for message in messages:
        print("-", message)

    if count >= 3:
        print(
            "DEBUGGING REVIEW REQUIRED: recurring failure. "
            "Inspect the failing invariant and subsystem state. "
            "Use a different diagnostic approach before rerunning."
        )
