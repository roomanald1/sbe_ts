#!/usr/bin/env python3
"""Read-only Codex session activity and Beads task correlation."""

import json
import re
import sys
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path.home() / ".codex" / "sessions"
MAX_SESSIONS = 80
MAX_BYTES = 12_000_000
RECENT_SECONDS = 15 * 60


def now():
    return datetime.now(timezone.utc).timestamp()


def session_files():
    if not ROOT.exists():
        return []

    return sorted(
        ROOT.rglob("rollout-*.jsonl"),
        key=lambda p: p.stat().st_mtime,
        reverse=True,
    )[:MAX_SESSIONS]


def read_records(path):
    with path.open("rb") as f:
        size = f.seek(0, 2)

        # Read the beginning for original task assignment.
        f.seek(0)
        head = f.read(min(size, MAX_BYTES // 2))

        # Read the end for recent activity.
        tail_start = max(0, size - MAX_BYTES // 2)
        f.seek(tail_start)
        tail = f.read()

    if tail_start:
        tail = tail.split(b"\n", 1)[-1]

    raw = head + b"\n" + tail if tail_start else head

    records = []
    for line in raw.splitlines():
        try:
            record = json.loads(line)
            if isinstance(record, dict):
                records.append(record)
        except (ValueError, UnicodeDecodeError):
            continue

    return records


def timestamp(record):
    value = record.get("timestamp")
    if not value:
        return None
    try:
        return datetime.fromisoformat(
            value.replace("Z", "+00:00")
        ).timestamp()
    except (ValueError, TypeError):
        return None


def message_text(payload):
    content = payload.get("content", [])

    if isinstance(content, str):
        return content

    if not isinstance(content, list):
        return ""

    return "\n".join(
        str(part.get("text", ""))
        for part in content
        if isinstance(part, dict)
        and part.get("type") in ("input_text", "output_text")
    )


def classify_event(record):
    """Return (event_kind, text, is_user_assignment)."""
    payload = record.get("payload") or {}
    if not isinstance(payload, dict):
        return None, "", False

    outer = record.get("type")
    inner = payload.get("type")

    if outer == "response_item":
        if inner == "message":
            role = payload.get("role")
            if role == "user":
                return "user", message_text(payload), True
            if role == "assistant":
                return "assistant", message_text(payload), False

        if inner == "function_call":
            return "tool call", str(payload.get("name", "")), False

        if inner == "function_call_output":
            return "tool result", "", False

    if outer == "event_msg":
        if inner == "user_message":
            return "user", str(payload.get("message", "")), True

        if inner == "agent_message":
            return "assistant", str(payload.get("message", "")), False

        if inner == "agent_reasoning":
            return "reasoning", "", False

    return None, "", False


def collect_activity(issue_ids):
    """Correlate session assignments and recent events.

    Does not equate recent events with verified execution.
    """
    ids = set(issue_ids)
    results = {}
    current = now()

    for path in session_files():
        try:
            records = read_records(path)
        except OSError:
            continue

        assignments = set()
        latest = None
        latest_kind = None
        latest_text = ""
        user_messages = 0

        for record in records:
            kind, content, is_user = classify_event(record)
            stamp = timestamp(record)

            if is_user:
                user_messages += 1

                # Match IDs only in user-assignment messages,
                # not arbitrary tool output or assistant analysis.
                for issue_id in ids:
                    if re.search(
                        rf"(?<![\w.-]){re.escape(issue_id)}(?![\w.-])",
                        content,
                    ):
                        assignments.add(issue_id)

            if kind and stamp is not None and stamp <= current:
                if latest is None or stamp >= latest:
                    latest = stamp
                    latest_kind = kind
                    latest_text = content[:180].replace("\n", " ")

        if not assignments or latest is None:
            continue

        age = max(0, current - latest)

        # Multiple task IDs in user messages are ambiguous.
        # Do not automatically attribute the session to all of them.
        if len(assignments) != 1:
            continue

        task_id = next(iter(assignments))

        state = (
            "Recently active"
            if age <= RECENT_SECONDS
            else "Idle"
        )

        previous = results.get(task_id)

        if previous is None or latest > previous["last_event"].timestamp():
            results[task_id] = {
                "state": state,
                "last_event": datetime.fromtimestamp(
                    latest, timezone.utc
                ),
                "age_seconds": round(age),
                "event_kind": latest_kind,
                "event_text": latest_text,
                "session": path.name,
                "assignment": "User message containing exact task ID",
                "user_messages": user_messages,
            }

    return results


if __name__ == "__main__":
    import subprocess

    result = subprocess.run(
        ["bd", "list", "--json"],
        capture_output=True,
        text=True,
        check=True,
    )

    payload = json.loads(result.stdout)
    if isinstance(payload, dict):
        payload = (
            payload.get("issues")
            or payload.get("items")
            or payload.get("results")
            or []
        )

    ids = [str(issue["id"]) for issue in payload if "id" in issue]
    activity = collect_activity(ids)

    print(f"Session directory: {ROOT}")
    print(f"Session files found: {len(session_files())}")
    print(f"Tasks correlated: {len(activity)}")

    for task_id, evidence in sorted(activity.items()):
        print()
        print(f"TASK: {task_id}")
        print(f"  State: {evidence['state']}")
        print(f"  Session: {evidence['session']}")
        print(f"  Last event: {evidence['last_event'].isoformat()}")
        print(f"  Age: {evidence['age_seconds']} seconds")
        print(f"  Event type: {evidence['event_kind']}")
        print(f"  Assignment: {evidence['assignment']}")
        if evidence["event_text"]:
            print(f"  Latest text: {evidence['event_text'][:120]}")
