import argparse
import json
import re
import hashlib
from pathlib import Path
from common import ROOT, run, emit, save, now, collect, compact
from repository import impact, api_contracts

INTEGRATION_CHECK_PROBES = (
    ("learning", "summary"),
    ("autotrader", "feedback-queues"),
    ("insights", "decision-quality"),
    ("positions", "fee-summary"),
)


def structured_failures(lines, limit=20):
    """Extract Rust panic evidence without inferring root causes."""
    results = []
    seen = set()

    for i, line in enumerate(lines):
        match = re.search(
            r"thread '([^']+)'(?: \(\d+\))? panicked at (.+):(\d+):(\d+):",
            line
        )
        if not match:
            continue

        test, source, lineno, column = match.groups()
        block = []

        for following in lines[i+1:i+30]:
            if (
                "panicked at" in following
                or following.startswith("note: run with")
                or following.startswith("test ")
                or following.startswith("stack backtrace:")
                or following.strip() == "failures:"
            ):
                break
            block.append(following)

        evidence = "\n".join(block).strip()
        left = re.search(r"(?m)^\s*left:\s*(.*)$", evidence)
        right = re.search(r"(?m)^\s*right:\s*(.*)$", evidence)

        key = (test, source, lineno, column, evidence)
        if key in seen:
            continue
        seen.add(key)

        item = {
            "test": test,
            "source": source,
            "source_line": int(lineno),
            "source_column": int(column),
            "message": evidence[:4000],
            "left": left.group(1)[:1000] if left else None,
            "right": right.group(1)[:1000] if right else None,
            "evidence_truncated": len(evidence) > 4000,
        }

        response = re.search(
            r'response=String\("((?:\\.|[^"\\])*)"\)',
            evidence
        )
        if response:
            item["reported_response"] = response.group(1)[:1000]

        results.append(item)

    return {
        "unique_panics": len(results),
        "panics": results[-limit:],
        "scope": "Observed panic evidence, not root-cause analysis",
    }


def failures(path):
    path = Path(path)
    with path.open("rb") as f:
        f.seek(max(0, path.stat().st_size-2000000))
        text = f.read().decode(errors="replace")
    lines = text.splitlines()
    matches = []
    for i,line in enumerate(lines):
        if re.search(
            r"error\[|error:|FAILED|panicked at|AssertionError|"
            r"FAIL\s|test result: FAILED",
            line
        ):
            matches.append({
                "line": i+1,
                "context": "\n".join(lines[max(0,i-2):i+5])[:1000]
            })
    return {
        "log": str(path),
        "matches": len(matches),
        "failures": matches[-30:],
        "structured": structured_failures(lines),
        "scope": "Last 2 MB of log; line numbers relative to tail"
    }

def compare(old, new):
    if not isinstance(old, dict) or not isinstance(new, dict):
        raise ValueError("Expected JSON objects")
    changes = []
    for key in sorted(set(old)|set(new)):
        if old.get(key) != new.get(key):
            changes.append({
                "field": key,
                "before": old.get(key),
                "after": new.get(key)
            })
    return changes

def main(name):
    p = argparse.ArgumentParser(description=name)
    p.add_argument("--crate", action="append", default=[])
    p.add_argument("--affected", action="store_true")
    p.add_argument("--execute", action="store_true")
    p.add_argument("--log")
    p.add_argument("--baseline")
    p.add_argument("--current")
    p.add_argument("--service")
    p.add_argument("--endpoint")
    p.add_argument("--timeout", type=int, default=900)
    a = p.parse_args()

    if name == "test_runner":
        crates = a.crate or (
            impact()["rust_packages"] if a.affected else []
        )
        commands = [["just", "test", c] for c in crates]
        if any(not re.fullmatch(r"[A-Za-z0-9_-]+", c) for c in crates):
            p.error("Invalid crate name")

        if not a.execute:
            emit({
                "status": "DRY_RUN",
                "commands": commands,
                "note": "Use --execute to run sequentially."
            })
            return 0

        if not commands:
            p.error("Specify --crate or --affected")

        results = []
        for cmd in commands:
            result = run(cmd, timeout=min(max(a.timeout,1),1800))
            result["command"] = cmd
            if result.get("log") and result["status"] != "PASS":
                result["failure_summary"] = failures(result["log"])
            result.pop("output_tail", None)
            results.append(result)
            if result["status"] != "PASS":
                break

        data = {
            "timestamp": now(),
            "status": "PASS" if len(results) == len(commands)
                      and all(r["status"] == "PASS" for r in results)
                      else "FAIL",
            "planned": len(commands),
            "executed": len(results),
            "results": results
        }

    elif name == "test_failures":
        if not a.log:
            p.error("--log required")
        data = failures(a.log)

    elif name in ("regression_compare", "performance_compare"):
        if not a.baseline or not a.current:
            p.error("--baseline and --current required")
        old = json.loads(Path(a.baseline).read_text())
        new = json.loads(Path(a.current).read_text())
        data = {
            "status": "REVIEW_REQUIRED",
            "changes": compare(old, new),
            "note": "Structural comparison only; metric comparability "
                    "and acceptance thresholds require verification."
        }

    elif name == "contract_check":
        contracts = api_contracts()
        digest = hashlib.sha256(
            json.dumps(contracts, sort_keys=True).encode()
        ).hexdigest()
        data = {
            "status": "INVENTORY",
            "fingerprint": digest,
            "routes": len(contracts),
            "evidence": save(contracts, "contracts"),
            "note": "Route fingerprint is not schema compatibility."
        }

    elif name == "fixture_capture":
        if not a.service or not a.endpoint:
            p.error("--service and --endpoint required")
        result = collect(a.service, a.endpoint)
        data = compact(result)
        data["fixture_status"] = "PRIVATE_RAW_EVIDENCE_ONLY"
        data["note"] = (
            "Not sanitised. Do not commit or share until "
            "explicit fixture redaction rules are verified."
        )

    elif name == "integration_check":
        results = [compact(collect(*probe)) for probe in INTEGRATION_CHECK_PROBES]
        data = {
            "status": "PASS" if all(
                r["status"] == "COLLECTED" for r in results
            ) else "BLOCKED",
            "checks": results,
            "scope": "Read-only API connectivity smoke test, "
                     "not full trading integration acceptance."
        }

    else:
        raise ValueError(name)

    evidence = save(data, name)
    emit({"evidence": evidence, "result": data})
    return 1 if data.get("status") in ("FAIL","BLOCKED") else 0
