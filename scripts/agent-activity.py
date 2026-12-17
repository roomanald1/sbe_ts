#!/usr/bin/env python3
"""Read-only, bounded summary of the latest Codex session."""
import json
from collections import deque
from datetime import datetime
from pathlib import Path

root = Path.home() / ".codex" / "sessions"

if not root.exists():
    print("No Codex sessions found")
    raise SystemExit(0)

# Search recent date directories first; avoid reading every session.
candidates = []
for day_offset in range(3):
    from datetime import timedelta
    day = datetime.now() - timedelta(days=day_offset)
    folder = root / day.strftime("%Y/%m/%d")
    if folder.exists():
        candidates.extend(folder.glob("*.jsonl"))

if not candidates:
    print("No sessions found in the last three calendar days")
    raise SystemExit(0)

session = max(candidates, key=lambda p: p.stat().st_mtime)
stat = session.stat()

# Read only the final 2 MiB, aligned to a complete JSONL line.
with session.open("rb") as f:
    start = max(0, stat.st_size - 2 * 1024 * 1024)
    f.seek(start)
    if start:
        f.readline()
    lines = f.readlines()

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
        if payload.get("type") == "message" and \
                payload.get("role") == "assistant":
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

age = (datetime.now().timestamp() - stat.st_mtime) / 60

print(f"Session: {session.name}")
print(f"Last file update: {age:.1f} minutes ago")
print("Activity state: UNKNOWN (session timestamps are not a heartbeat)")
for timestamp, message in activity:
    print(f"{timestamp}  {message}")
if not activity:
    print("No recent displayable messages")
