#!/usr/bin/env python3
"""Read-only agent dashboard built on the existing progress reporter."""

import argparse
import os
import re
import subprocess
import sys
from pathlib import Path
from datetime import datetime

ROOT = Path(__file__).resolve().parent.parent
COLOUR = sys.stdout.isatty() and "NO_COLOR" not in os.environ

def colour(text, code):
    return f"\033[{code}m{text}\033[0m" if COLOUR else text

def bar(value, width=30, code="33"):
    value = max(0, min(100, value))
    filled = round(value * width / 100)
    graphic = "█" * filled + "░" * (width - filled)
    return colour(graphic, code) + f" {value:5.1f}%"

def section(text, start, end=None):
    if start not in text:
        return ""
    part = text.split(start, 1)[1]
    if end and end in part:
        part = part.split(end, 1)[0]
    return part

def evidence_score(updates, patterns):
    """0 = no evidence, 0.5 = partial evidence, 1 = explicit completion."""
    partial, complete = patterns
    if re.search(complete, updates, re.I):
        return 1.0
    if re.search(partial, updates, re.I):
        return 0.5
    return 0.0

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--task", default="sbe_ts-tcc0.8.2")
    args = parser.parse_args()

    result = subprocess.run(
        [
            sys.executable,
            str(ROOT / "scripts/agent-progress.py"),
            "--task", args.task
        ],
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=35,
        env={**os.environ, "NO_COLOR": "1"}
    )

    if result.returncode:
        print(result.stdout)
        print(result.stderr, file=sys.stderr)
        sys.exit(result.returncode)

    report = result.stdout

    bead = section(
        report, f"BEADS — {args.task}",
        "LATEST PROGRESS UPDATES"
    )

    updates = section(
        report, "LATEST PROGRESS UPDATES",
        "REMAINING WORK"
    )

    remaining = section(
        report, "REMAINING WORK",
        "REPOSITORY-WIDE ACTIVITY"
    )
    if not remaining:
        remaining = section(report, "REMAINING WORK", "TASK ACTIVITY")

    tests = section(
        report, "RECENT TEST EVIDENCE",
        "AGENT ACTIVITY"
    )

    # Count acceptance gates. Only explicit checked boxes count.
    gates = re.findall(
        r"^\s*\d+\.\s+\[([ xX✓])\]\s+(.+)$",
        remaining,
        re.M
    )

    total = len(gates)
    verified = sum(
        1 for mark, _ in gates if mark.lower() == "x" or mark == "✓"
    )
    confirmed = 100 * verified / total if total else None

    # These patterns are specific to SIM-05.2.
    # They measure implementation signals, NOT acceptance verification.
    sim052 = [
        (
            r"dated-carry.*(?:removed|removal|path-free)",
            r"dated-carry.*(?:fully removed|complete|verified)"
        ),
        (
            r"(?:trade|actual-trade).*path-free|trade.*path.*remov",
            r"(?:trade|actual-trade).*path.*(?:fully removed|verified)"
        ),
        (
            r"scout.*path.*(?:remov|eliminat|disabled)",
            r"scout.*path.*(?:fully removed|verified)"
        ),
        (
            r"insights.*(?:persistence|path).*remov",
            r"insights.*(?:path|persistence).*(?:fully removed|verified)"
        ),
        (
            r"learning.*(?:okx|exchange candles|decoupl)",
            r"learning.*(?:okx|exchange candles).*(?:verified|passed)"
        ),
        (
            r"obsolete.*(?:storage|table).*drop",
            r"obsolete.*(?:storage|table).*(?:removed|verified)"
        ),
        (
            r"(?:restart|recovery).*(?:test|regression|passed)",
            r"(?:restart|recovery).*(?:verified|passed)"
        ),
        (
            r"(?:live.exit|exit.behavio[u]?r).*(?:test|regression|passed)",
            r"(?:live.exit|exit.behavio[u]?r).*(?:verified|passed)"
        )
    ]

    inferred = None
    signals = []

    if args.task == "sbe_ts-tcc0.8.2" and updates.strip():
        for partial, complete in sim052:
            signals.append(evidence_score(updates, (partial, complete)))

        # A heuristic, deliberately capped below completion until
        # independent acceptance is fully verified.
        inferred = None  # No reliable structured implementation estimate

    status_match = re.search(
        r"\[P\d+\s*·\s*(OPEN|IN_PROGRESS|CLOSED|BLOCKED)\]",
        bead
    )
    status = status_match.group(1) if status_match else "UNKNOWN"

    status_colour = {
        "CLOSED": "32",
        "IN_PROGRESS": "33",
        "OPEN": "33",
        "BLOCKED": "31",
    }.get(status, "90")

    timestamps = re.findall(
        r"\[(20\d\d-\d\d-\d\d \d\d:\d\d)\]",
        updates
    )
    last_update = max(timestamps) if timestamps else "None recorded"

    failed_runs = re.findall(
        r"FAILED:\s*(\d+) passed,\s*(\d+) failed",
        tests
    )
    latest_failure = (
        f"{failed_runs[0][1]} failed"
        if failed_runs else "None in displayed logs"
    )

    dependency_lines = re.findall(
        r"^\s*→\s*[◐○✕].+$",
        bead, re.M
    )

    lease = re.search(r"^Lease:.*$", bead, re.M)

    print()
    print(colour("═" * 65, "36"))
    print(colour(" AGENT DASHBOARD", "1;36"))
    print(colour("═" * 65, "36"))
    print(f" Task          {args.task}")
    print(f" Status        {colour(status, status_colour)}")
    print(f" Last update   {last_update}")
    print(f" Dependencies  {len(dependency_lines)} unfinished")
    print(f" Test failures {colour(latest_failure, '31') if failed_runs else latest_failure}")

    if lease:
        lease_text = lease.group(0)
        print(
            f" Lease         "
            f"{colour(lease_text, '31') if 'expired' in lease_text.lower() else lease_text}"
        )

    print()
    print(colour(" IMPLEMENTATION PROGRESS — INFERRED", "1;36"))

    if inferred is None:
        print(" " + colour("Not estimated for this task", "90"))
        print(" Requires task-specific milestone definitions.")
    else:
        print(" " + bar(inferred, code="33"))
        print(
            f" {sum(x == 1 for x in signals)} complete-pattern signals, "
            f"{sum(x == 0.5 for x in signals)} partial-pattern signals, "
            f"{sum(x == 0 for x in signals)} without signals"
        )
        print(" Heuristic only; not a probability of completion.")

    print()
    print(colour(" ACCEPTANCE PROGRESS — CONFIRMED", "1;36"))

    if confirmed is None:
        print(" " + colour("No parseable acceptance checklist", "90"))
    else:
        print(" " + bar(confirmed, code="32"))
        print(f" {verified}/{total} gates explicitly checked as verified")
        print(" Unchecked does not mean failed.")

    print()
    print(colour(" TEST EVIDENCE", "1;36"))

    # Existing reporter provides the actual test details.
    test_lines = tests.splitlines()
    for line in test_lines:
        stripped = line.strip()

        if re.search(r"^\d\d:\d\d:\d\d\s+", stripped):
            print(line)

        elif stripped.startswith("PASSED:"):
            print("    " + colour(stripped, "32"))

        elif stripped.startswith(("FAILED:", "FAILURE REPORT:")):
            print("    " + colour(stripped, "31"))

        elif stripped.startswith("UNKNOWN:"):
            print("    " + colour(stripped, "90"))

        elif stripped.startswith("INFO:"):
            print("    " + colour(stripped, "90"))

    print()
    print(" Note: totals may combine multiple test binaries.")
    print(" Focused passes do not supersede full-suite failures.")
    print()

    print(colour(" DETAILED REPORT", "1;36"))
    print(colour("─" * 65, "36"))
    # Reapply the existing progress reporter's semantic colours.
    # The subprocess output is deliberately plain text so that parsing
    # statuses, acceptance gates and tests remains reliable.
    import importlib.util

    spec = importlib.util.spec_from_file_location(
        "agent_progress_colours",
        ROOT / "scripts/agent-progress.py"
    )
    progress = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(progress)

    for line in report.splitlines():
        print(progress.colourise_line(line))

if __name__ == "__main__":
    main()
