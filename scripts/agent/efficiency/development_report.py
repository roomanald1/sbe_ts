"""Repository-scoped development efficiency diagnostics."""

import argparse
import json
import sys
from collections import Counter, defaultdict
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from rollout_index import connect
from rollouts import thread_metadata, session_identity

ROOT = Path(__file__).resolve().parents[3]


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--hours", type=float, default=4)
    a = p.parse_args()

    if a.hours <= 0:
        p.error("--hours must be positive")

    now = datetime.now(timezone.utc).timestamp()
    cutoff = now - a.hours * 3600

    metadata = {
        session_identity(path): meta
        for path, meta in thread_metadata().items()
    }

    sessions = set()
    agents = defaultdict(Counter)
    counts = Counter()
    durations = Counter()
    failures = Counter()
    seen = set()
    missing_timing = 0

    with connect() as db:
        for sid, payload in db.execute("""
            SELECT session_id, payload
            FROM unique_events
            WHERE kind='session_meta'
        """):
            cwd = json.loads(payload).get("cwd")
            if cwd and Path(cwd).is_relative_to(ROOT):
                sessions.add(sid)

        for sid, raw in db.execute("""
            SELECT session_id, payload
            FROM unique_events
            WHERE kind='item_completed'
              AND json_extract(payload, '$.completed_at_ms') >= ?
            ORDER BY timestamp
        """, (cutoff * 1000,)):
            if sid not in sessions:
                continue

            payload = json.loads(raw)
            item = payload.get("item") or {}
            identity = (
                payload.get("thread_id") or sid,
                item.get("id")
            )

            if identity[1]:
                if identity in seen:
                    continue
                seen.add(identity)

            kind = item.get("type", "Unknown")
            start = payload.get("started_at_ms")
            end = payload.get("completed_at_ms")

            if isinstance(start, (int, float)) and isinstance(end, (int, float)) and end >= start:
                seconds = max(
                    0, min(end, now * 1000)
                    - max(start, cutoff * 1000)
                ) / 1000
            else:
                seconds = 0
                missing_timing += 1

            agent = agents[sid]
            counts[kind] += 1
            durations[kind] += seconds
            agent["seconds"] += seconds

            if kind == "Reasoning":
                agent["reasoning"] += seconds

            elif kind == "CommandExecution":
                agent["commands"] += 1
                agent["execution"] += seconds

                rc = item.get("exit_code")
                if isinstance(rc, int) and rc != 0:
                    agent["failures"] += 1
                    command = item.get("command") or "unknown"
                    if not isinstance(command, str):
                        command = json.dumps(command, ensure_ascii=False, sort_keys=True)
                    failures[command] += 1

            elif kind == "CollabAgentToolCall":
                agent["coordination"] += seconds

                if str(item.get("tool", "")).lower() == "wait":
                    agent["waits"] += 1
                    agent["waiting"] += seconds

            elif kind == "ContextCompaction":
                agent["compactions"] += 1
                agent["compaction_time"] += seconds

    token_totals = Counter()
    previous = {}
    token_updates = 0
    missing_baselines = 0
    counter_resets = 0

    keys = (
        "input_tokens",
        "cached_input_tokens",
        "output_tokens",
        "reasoning_output_tokens",
    )

    with connect() as db:
        for sid, timestamp, raw in db.execute("""
            SELECT session_id, timestamp, payload
            FROM unique_events
            WHERE kind='token_count'
            ORDER BY timestamp, offset
        """):
            if sid not in sessions:
                continue

            payload = json.loads(raw)
            info = payload.get("info") or {}
            usage = info.get("total_token_usage") or {}

            if not usage:
                continue

            try:
                ts = datetime.fromisoformat(
                    timestamp.replace("Z", "+00:00")
                ).timestamp()
            except (ValueError, TypeError):
                continue

            current = {k: int(usage.get(k, 0)) for k in keys}
            prior = previous.get(sid)
            previous[sid] = current

            if ts < cutoff or ts > now:
                continue

            if prior is None:
                missing_baselines += 1
                continue

            if current == prior:
                continue

            if any(current[k] < prior[k] for k in keys):
                counter_resets += 1
                continue

            token_updates += 1

            for k in keys:
                token_totals[k] += current[k] - prior[k]

    print("\n=== TOKEN ACCOUNTING ===")
    print("Counter updates:", token_updates)
    print("Input:", f"{token_totals['input_tokens']:,}")
    print("Cached:", f"{token_totals['cached_input_tokens']:,}")
    print("Uncached:", f"{token_totals['input_tokens']-token_totals['cached_input_tokens']:,}")
    print("Output:", f"{token_totals['output_tokens']:,}")
    print("Reasoning:", f"{token_totals['reasoning_output_tokens']:,}")
    print("Missing baselines:", missing_baselines)
    print("Counter resets:", counter_resets)
    print("Missing baselines and resets excluded from totals.")
    print("Counter updates are not necessarily individual requests.")

    total = sum(durations.values())

    print(f"DEVELOPMENT EFFICIENCY — LAST {a.hours:g} HOURS")
    print("Repository:", ROOT)
    print("Active recorded sessions:", len(agents))
    print("Recorded agent-hours:", round(total / 3600, 2))

    print("\n=== ACTIVITY BREAKDOWN ===")
    for kind, seconds in durations.most_common():
        print(
            f"{kind:24} {counts[kind]:6} events "
            f"{seconds/60:8.1f} min "
            f"{100*seconds/max(total,1):6.1f}%"
        )

    print("\n=== PER AGENT ===")
    print(
        f"{'Agent':18} {'Role':14} {'Effort':8} "
        f"{'Reason m':>9} {'Exec m':>8} {'Wait m':>8} "
        f"{'Cmds':>6} {'Fails':>6} {'Compact':>7}"
    )

    for sid, row in sorted(
        agents.items(),
        key=lambda x: x[1]["seconds"],
        reverse=True
    ):
        meta = metadata.get(sid, {})
        name = meta.get("agent_nickname") or sid[-12:]
        role = meta.get("agent_role") or "unknown"
        effort = meta.get("reasoning_effort") or "?"

        print(
            f"{name[:18]:18} {role[:14]:14} {effort:8} "
            f"{row['reasoning']/60:9.1f} "
            f"{row['execution']/60:8.1f} "
            f"{row['waiting']/60:8.1f} "
            f"{row['commands']:6} "
            f"{row['failures']:6} "
            f"{row['compactions']:7}"
        )

        if row["waiting"] > 0.1 * row["seconds"]:
            print(
                f"  REVIEW: {row['waits']} waits; "
                f"{100*row['waiting']/max(row['seconds'],1):.1f}% "
                "of recorded activity spent waiting."
            )

    print("\n=== REPEATED FAILED COMMANDS ===")
    for command, count in failures.most_common(10):
        if count >= 3:
            print(f"{count:4} failures | {command[:220]}")

    print("\n=== SUMMARY ===")
    print("Commands:", counts["CommandExecution"])
    print("Failed commands:", sum(failures.values()))
    print("Commands/hour:", round(counts["CommandExecution"]/a.hours, 1))
    print("Waiting minutes:", round(
        sum(r["waiting"] for r in agents.values())/60, 1
    ))
    print("Compactions:", counts["ContextCompaction"])
    print("Events missing valid timing:", missing_timing)

    print("\nLimitations:")
    print("- Agent times overlap; totals are not wall-clock time.")
    print("- Waiting and reasoning are not necessarily wasted time.")
    print("- Repeated command failures may have different causes.")
    print("- Completed events only; refresh index before reporting.")
    print("- Activity is not verified work-package completion.")


if __name__ == "__main__":
    main()
