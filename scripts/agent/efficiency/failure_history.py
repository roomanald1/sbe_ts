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
            line = re.sub(r"\(\d+\) panicked at", "(<pid>) panicked at", line)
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


def compare_attempts(current, previous):
    import sys

    local = Path(__file__).resolve().parents[2] / "local"

    # Isolate imports because both tool directories contain common.py.
    import subprocess
    import json

    code = """
import sys, json
from testing import failures
print(json.dumps([
    failures(path)["structured"]["panics"]
    for path in sys.argv[1:]
]))
"""

    result = subprocess.run(
        [sys.executable, "-c", code, str(current), str(previous)],
        cwd=local,
        capture_output=True,
        text=True,
        timeout=10,
        check=True,
    )

    new, old = json.loads(result.stdout)

    print("\n=== FAILURE COMPARISON ===")

    if not new or not old:
        print("Insufficient structured panic evidence")
        return

    def identity(p):
        return (p["test"], p["source"], p["source_line"])

    old_by_key = {}
    for item in old:
        old_by_key.setdefault(identity(item), []).append(item)

    for item in new[:5]:
        candidates = old_by_key.get(identity(item), [])

        print("Test:", item["test"].split("::")[-1])
        print("Location:", item["source"], item["source_line"])
        print("Left:", str(item.get("left"))[:300])
        print("Right:", str(item.get("right"))[:300])

        if item.get("reported_response"):
            print("Response:", item["reported_response"][:500])


        if len(candidates) != 1:
            print("New, moved or ambiguous failure location")
            print("Current message:", item["message"][:500])

            continue

        prior = candidates[0]
        changed = False

        for field in ("left", "right", "reported_response"):
            before = prior.get(field)
            after = item.get(field)

            if before != after:
                changed = True
                print(f"{field}: {str(before)[:300]} -> {str(after)[:300]}")

        if not changed:
            print("Observed assertion operands and response unchanged")

        print("Current message:", item["message"][:500])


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


        previous = db.execute("""
            SELECT log, exit_code FROM attempts
            WHERE command=?
            ORDER BY timestamp DESC LIMIT 1
        """, (command,)).fetchone()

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

    if rc and previous and previous[1] != 0:
        try:
            if Path(previous[0]).is_file():
                compare_attempts(path, previous[0])
        except Exception as exc:
            print("Failure comparison unavailable:", exc)
