#!/usr/bin/env bash
set -uo pipefail
cd "$(dirname "$0")/.."

FILTER="${1:-}"
export AGENT_STATUS_FILTER="$FILTER"

python3 - <<'PY'
import json
import os
import re
import subprocess
from collections import Counter
from datetime import datetime
from pathlib import Path

flt = os.environ.get("AGENT_STATUS_FILTER", "").strip()
root_id = "sbe_ts-tcc0.8" if flt.lower() == "sim-05" else flt

def run(*args):
    try:
        p = subprocess.run(
            args, capture_output=True, text=True,
            timeout=15, check=False
        )
        return p.stdout if p.returncode == 0 else ""
    except (OSError, subprocess.TimeoutExpired):
        return ""

def load_json(*args):
    try:
        return json.loads(run(*args))
    except (ValueError, TypeError):
        return []

def rows(value):
    if isinstance(value, list):
        return value
    if isinstance(value, dict):
        for key in ("issues", "results", "items"):
            if isinstance(value.get(key), list):
                return value[key]
    return []

def subsystem(path):
    if "/learning/" in path:
        return "Learning"
    if "/insights/" in path:
        return "Insights"
    if "/auto_trader/" in path:
        return "AutoTrader"
    if "react-app/" in path:
        return "React"
    if path.startswith(("scripts/", "Justfile")):
        return "Tooling"
    return "Other"

def state(issue, ready):
    status = issue.get("status", "unknown")
    iid = issue.get("id", "")
    if status == "open":
        return "READY" if iid in ready else "BLOCKED/WAITING"
    return status.upper()

print(f"AGENT STATUS — {datetime.now():%Y-%m-%d %H:%M:%S}")
print("=" * 62)

print("\nBEADS")
print("-" * 62)

if not run("which", "bd"):
    print("Beads unavailable")
else:
    ready = {
        i.get("id") for i in rows(
            load_json("bd", "ready", "--json", "--limit", "0")
        )
    }

    if root_id:
        parent = rows(load_json(
            "bd", "list", "--all", "--flat",
            "--id", root_id, "--json", "--limit", "0"
        ))
        children = rows(load_json(
            "bd", "list", "--all", "--flat",
            "--parent", root_id, "--json", "--limit", "0"
        ))
        issues = parent + children
    else:
        issues = rows(load_json(
            "bd", "list", "--flat", "--json",
            "--status", "open,in_progress,blocked",
            "--limit", "0"
        ))

    unique = {}
    for issue in issues:
        if isinstance(issue, dict) and issue.get("id"):
            unique[issue["id"]] = issue

    issues = list(unique.values())

    if root_id:
        parent = unique.get(root_id)
        if parent:
            print(f"{root_id} — {parent.get('title', '')}")
        children = [
            i for i in issues if i.get("id") != root_id
        ]
        children.sort(key=lambda i: i.get("id", ""))
        completed = sum(
            i.get("status") == "closed" for i in children
        )
        print(f"Children: {completed}/{len(children)} complete\n")
        for issue in children:
            title = issue.get("title", "")
            short = title.split(": ", 1)[-1]
            print(
                f"{issue['id']:<19} "
                f"{state(issue, ready):<16} {short[:55]}"
            )
    else:
        counts = Counter(i.get("status") for i in issues)
        print(
            f"In progress: {counts['in_progress']} | "
            f"Open: {counts['open']} | "
            f"Blocked: {counts['blocked']}"
        )
        active = [
            i for i in issues
            if i.get("status") == "in_progress"
        ]
        for issue in active[:12]:
            print(
                f"  {issue['id']:<19} "
                f"{issue.get('title', '')[:65]}"
            )
        if len(active) > 12:
            print(f"  ... {len(active)-12} more in progress")

print("\nWORKING TREE")
print("-" * 62)
raw = run("git", "status", "--porcelain=v1", "-uall")
groups = Counter()
for line in raw.splitlines():
    if len(line) < 4:
        continue
    path = line[3:]
    if " -> " in path:
        path = path.split(" -> ")[-1]
    groups[subsystem(path)] += 1

if groups:
    for name in (
        "Learning", "Insights", "AutoTrader",
        "React", "Tooling", "Other"
    ):
        if groups[name]:
            print(f"{name:<14} {groups[name]} changed files")
else:
    print("Clean or Git unavailable")

commit = run("git", "log", "-1", "--format=%h %ar %s").strip()
if commit:
    print(f"Last commit: {commit}")

print("\nAGENT PROCESSES")
print("-" * 62)
processes = run("ps", "-eo", "pid,etime,comm,args")
codex = []
builds = []
for line in processes.splitlines()[1:]:
    fields = line.split(None, 3)
    if len(fields) < 4:
        continue
    pid, elapsed, comm, args = fields
    if re.search(r"(^|/)(codex|codex-linux-x64)(\s|$)", args):
        codex.append((pid, elapsed))
    if re.search(r"\bcargo\s+(test|check|build)\b|\brustc\b", args):
        builds.append((pid, elapsed, args[:90]))

print(f"Codex processes: {len(codex)} (not proof of active work)")
for pid, elapsed in codex[:5]:
    print(f"  PID {pid:<8} elapsed {elapsed}")

print(f"Build/test processes: {len(builds)}")
for pid, elapsed, args in builds[:5]:
    print(f"  PID {pid:<8} {elapsed:<12} {args}")

print("\nRECENT CODEX ACTIVITY")
print("-" * 62)
PY

python3 scripts/agent-activity.py

echo
python3 -u scripts/agent-progress.py --task sbe_ts-tcc0.8.2
