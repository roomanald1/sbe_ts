#!/usr/bin/env python3
"""Read-only, bounded summary of the two latest Codex sessions."""

import json
from collections import deque
from datetime import datetime, timedelta
from pathlib import Path

root = Path.home() / ".codex" / "sessions"

if not root.exists():
    print("No Codex sessions found")
    raise SystemExit(0)

candidates = []

for day_offset in range(3):
    day = datetime.now() - timedelta(days=day_offset)
    folder = root / day.strftime("%Y/%m/%d")

    if folder.exists():
        candidates.extend(folder.glob("rollout-*.jsonl"))

sessions = sorted(
    candidates,
    key=lambda p: p.stat().st_mtime,
    reverse=True
)[:2]

if not sessions:
    print("No sessions found in the last three calendar days")
    raise SystemExit(0)

for session in sessions:
    try:
        stat = session.stat()

        # Read only the last 2 MiB, aligned to a JSONL boundary.
        with session.open("rb") as f:
            start = max(0, stat.st_size - 2 * 1024 * 1024)
            f.seek(start)
            if start:
                f.readline()
            lines = f.readlines()

    except OSError as exc:
        print(f"\nSession: {session.name}")
        print(f"Read error: {exc}")
        continue

    activity = deque(maxlen=5)
    seen = set()

    for raw in lines:
        try:
            event = json.loads(raw)
        except (ValueError, UnicodeDecodeError):
            continue

        payload = event.get("payload") or {}
        if not isinstance(payload, dict):
            continue

        timestamp = event.get("timestamp", "")
        if not isinstance(timestamp, str):
            continue

        message = None

        if event.get("type") == "event_msg":
            if payload.get("type") == "item_completed":
                item = payload.get("item") or {}

                if isinstance(item, dict) and item.get("type") in (
                    "agent_message", "message"
                ):
                    message = item.get("text", item.get("content"))

        elif event.get("type") == "response_item":
            if (
                payload.get("type") == "message"
                and payload.get("role") == "assistant"
            ):
                message = payload.get("content")

        if isinstance(message, list):
            message = " ".join(
                part.get("text", "")
                for part in message
                if isinstance(part, dict)
                and isinstance(part.get("text"), str)
            )

        if not isinstance(message, str) or len(message) > 3000:
            continue

        message = " ".join(message.split())

        if not message:
            continue

        key = (timestamp, message)

        if key not in seen:
            seen.add(key)
            activity.append((timestamp[11:19], message[:170]))

    age = max(
        0,
        (datetime.now().timestamp() - stat.st_mtime) / 60
    )

    print(f"\nSession: {session.name}")
    print(f"Last file update: {age:.1f} minutes ago")
    print(
        "Activity state: UNKNOWN "
        "(session timestamps are not a heartbeat)"
    )

    if activity:
        for timestamp, message in activity:
            print(f"{timestamp}  {message}")
    else:
        print("No recent displayable messages")
