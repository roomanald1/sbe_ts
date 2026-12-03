"""Incremental, repository-scoped context monitoring."""

import argparse
import json
import sys
from pathlib import Path
from datetime import datetime, timezone
from common import ROOT

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from rollout_index import connect, ingest
from rollouts import rollout_files, thread_metadata

BUDGETS = {
    "coordinator": (200000, 300000),
    "architect": (60000, 98304),
    "quant": (60000, 98304),
    "financial": (60000, 98304),
    "rust": (40000, 65536),
    "integration": (40000, 65536),
    "react": (30000, 49152),
    "explorer": (20000, 32768),
    "docs": (20000, 32768),
}

ALIASES = {
    "rust_worker": "rust",
    "react_worker": "react",
    "quantitative": "quant",
    "documentation": "docs",
}

p = argparse.ArgumentParser()
p.add_argument("--role", choices=BUDGETS)
p.add_argument("--session")
p.add_argument("--limit", type=int, default=5)
p.add_argument("--hours", type=int, default=24)
a = p.parse_args()

metadata = thread_metadata()
results = []

with connect() as db:
    for path in rollout_files(a.hours, 1000):
        if a.session and a.session not in path.name:
            continue

        meta = metadata.get(str(path), {})
        ingest(db, path)
        key = str(path.resolve())

        row = db.execute("""
            SELECT payload FROM events
            WHERE path=? AND kind='session_meta'
            ORDER BY offset LIMIT 1
        """, (key,)).fetchone()

        cwd = json.loads(row[0]).get("cwd") if row else None

        if not cwd or not Path(cwd).is_relative_to(ROOT):
            continue

        row = db.execute("""
            SELECT timestamp,
                json_extract(payload,
                    '$.info.last_token_usage.input_tokens')
            FROM events
            WHERE path=? AND kind='token_count'
              AND json_extract(payload,
                    '$.info.last_token_usage.input_tokens') > 0
            ORDER BY offset DESC LIMIT 1
        """, (key,)).fetchone()

        if not row:
            continue

        timestamp, tokens = row

        raw_role = meta.get("agent_role") or ""
        role = a.role or ALIASES.get(raw_role, raw_role)
        known = role in BUDGETS

        warning, maximum = BUDGETS.get(
            role, BUDGETS["coordinator"]
        )

        status = (
            "HANDOFF_RECOMMENDED" if tokens >= maximum else
            "COMPACT_RECOMMENDED" if tokens >= warning else
            "WITHIN_TARGET"
        )

        results.append({
            "session": path.name,
            "agent": meta.get("agent_nickname") or "unnamed",
            "role": role if known else "unknown",
            "reasoning": meta.get("reasoning_effort"),
            "timestamp": timestamp,
            "latest_request_input": tokens,
            "warning_threshold": warning,
            "target_maximum": maximum,
            "status": status,
            "threshold_source": (
                "role" if known else "coordinator fallback"
            )
        })

        if len(results) >= max(1, a.limit):
            break

print(json.dumps({
    "results": results,
    "limitations": [
        "Latest recorded request, not live context.",
        "Unknown roles use coordinator thresholds.",
        "Advisory only; no automatic termination."
    ]
}, indent=2))
