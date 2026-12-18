#!/usr/bin/env python3
"""Read-only, evidence-based agent progress report."""

import argparse
import os
import sys
import builtins
import datetime as dt
import json
import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


# Terminal colour support. Respect NO_COLOR and redirected output.
USE_COLOUR = (
    sys.stdout.isatty()
    and "NO_COLOR" not in os.environ
    and os.environ.get("TERM", "") != "dumb"
)

RESET = "\033[0m"
GREEN = "\033[32m"
YELLOW = "\033[33m"
RED = "\033[31m"
CYAN = "\033[36m"
GREY = "\033[90m"
BOLD = "\033[1m"

_original_print = builtins.print


def paint(text, colour):
    if not USE_COLOUR:
        return text
    return colour + text + RESET


def colourise_line(line):
    """Apply semantic colours to the existing plain-text report."""
    if not USE_COLOUR or not line.strip():
        return line

    stripped = line.strip()
    upper = stripped.upper()

    # Section headings.
    headings = (
        "AGENT PROGRESS",
        "GIT IMPLEMENTATION",
        "BEADS",
        "DEPENDENCY BLOCKERS",
        "LATEST PROGRESS UPDATES",
        "REMAINING WORK",
        "RECENT TEST EVIDENCE",
        "AGENT ACTIVITY",
        "TASK ACTIVITY",
        "ACCEPTANCE CRITERIA",
    )

    if upper.startswith("AGENT PROGRESS"):
        return paint(line, BOLD + CYAN)

    if any(
        upper == heading or upper.startswith(heading + " —")
        for heading in headings
    ):
        return paint(line, BOLD + CYAN)

    # Actual test failures take precedence over success text.
    if (
        "TEST RESULT: FAILED" in upper
        or "ERROR: TEST FAILED" in upper
        or "ERROR: COULD NOT COMPILE" in upper
        or "ASSERTION FAILED" in upper
        or " ... FAILED" in upper
        or upper.startswith("FAILED ")
        or "ERROR[E" in upper
    ):
        return paint(line, RED)

    # A blocked dependency is a pending prerequisite.
    if stripped.startswith(("→ ◐", "→ ○", "→ ✕")):
        return paint(line, RED)

    if "BLOCKED" in upper and not upper.startswith(
        "NO EXPLICIT BLOCKERS"
    ):
        return paint(line, RED)

    # Beads status.
    if "[P" in upper and "IN_PROGRESS" in upper:
        return paint(line, YELLOW)

    if "[P" in upper and "CLOSED" in upper:
        return paint(line, GREEN)

    if "[P" in upper and "OPEN" in upper:
        return paint(line, YELLOW)

    # Test summaries and validation.
    if (
        "TEST RESULT: OK." in upper
        or "0 FAILED" in upper
        or "0 FAILED;" in upper
        or "TYPECHECK PASSED" in upper
    ):
        return paint(line, GREEN)

    if upper.startswith(("PASS ", "PASSED ", "SUCCESS ")):
        return paint(line, GREEN)

    if upper.startswith(("FAIL ", "FAILED ", "ERROR ")):
        return paint(line, RED)

    # Acceptance gates are not failures.
    if "[ ]" in line or "UNVERIFIED" in upper:
        return paint(line, GREY)

    if "[X]" in upper or "[✓]" in line:
        return paint(line, GREEN)

    # Warnings and work in progress.
    if (
        "UNDER INVESTIGATION" in upper
        or "IN PROGRESS" in upper
        or "OUTSTANDING" in upper
        or "REMAINS IN PROGRESS" in upper
    ):
        return paint(line, YELLOW)

    if (
        "UNKNOWN" in upper
        or "NO TASK-SPECIFIC" in upper
        or "NO RECENT IMPLEMENTATION" in upper
    ):
        return paint(line, GREY)

    return line


def status_print(*args, **kwargs):
    """Colour existing output while preserving print semantics."""
    sep = kwargs.get("sep", " ")
    if sep is None:
        sep = " "

    if not args:
        return _original_print(**kwargs)

    rendered = sep.join(str(arg) for arg in args)
    rendered = "\n".join(
        colourise_line(line)
        for line in rendered.split("\n")
    )

    _original_print(rendered, **{
        k: v for k, v in kwargs.items() if k != "sep"
    })


# This module's reporting functions use the colour-aware printer.
print = status_print


def run(*args):
    try:
        return subprocess.run(
            args, cwd=ROOT, capture_output=True,
            text=True, timeout=12, check=False
        ).stdout.strip()
    except (OSError, subprocess.TimeoutExpired):
        return ""


def heading(name):
    print(f"\n{name}\n" + "-" * 62)


def git_summary():
    heading("GIT IMPLEMENTATION")
    output = run("git", "diff", "--shortstat")
    print(output or "No unstaged changes")
    print("Staged:", run("git", "diff", "--cached", "--shortstat") or "none")

    files = run("git", "status", "--short").splitlines()
    print(f"Changed/untracked paths: {len(files)}")

    for label, directory in [
        ("AutoTrader", "src/rust/auto_trader/"),
        ("Insights", "src/rust/insights/"),
        ("React", "src/typescript/workspace/apps/react-app/"),
        ("Other", None),
    ]:
        count = sum(
            directory in line if directory
            else not any(x in line for x in (
                "src/rust/auto_trader/",
                "src/rust/insights/",
                "src/typescript/workspace/apps/react-app/",
            ))
            for line in files
        )
        if count:
            print(f"  {label:<14} {count} files")

    print("Latest commit:", run("git", "log", "-1", "--format=%h %s"))




def parse_bead_comments(result):
    """Parse timestamped Beads comments from human-readable bd show."""
    if "COMMENTS" not in result:
        return []

    section = result.split("COMMENTS", 1)[1]

    # Beads comments commonly have timestamp-first entries.
    pattern = re.compile(
        r"(?m)^[ \t]*"
        r"(?:[•*-][ \t]*)?"
        r"(?P<time>20\d{2}-\d{2}-\d{2}"
        r"(?:[ T]\d{2}:\d{2}(?::\d{2})?)?)"
        r"[ \t]+(?P<author>[^\n]*)"
    )

    matches = list(pattern.finditer(section))
    comments = []

    for i, match in enumerate(matches):
        end = (
            matches[i + 1].start()
            if i + 1 < len(matches)
            else len(section)
        )

        body = section[match.end():end].strip()
        header = match.group("author").strip()

        # Preserve the header if Beads puts the comment text
        # on the same line as the timestamp and author.
        parts = header.split(maxsplit=1)
        author = parts[0] if parts else ""
        first_line = parts[1] if len(parts) > 1 else ""
        combined = (first_line + " " + body).strip()

        comments.append({
            "time": match.group("time"),
            "author": author,
            "body": " ".join(combined.split()),
        })

    return comments

def progress_comments(comments):
    """Exclude instructions and keep implementation evidence."""
    excluded = (
        "USER DECISION",
        "USER CLARIFICATION",
        "FINAL USER DECISION",
        "REQUIREMENTS RECONCILIATION",
        "BOUNDARY CLARIFICATION",
        "SIM-05.2 REQUIREMENTS",
    )

    selected = []

    for comment in comments:
        body = comment["body"]
        upper = body.upper()

        if any(upper.startswith(prefix) for prefix in excluded):
            continue

        if not any(word in upper for word in (
            "PASS", "FAIL", "TEST", "IMPLEMENT",
            "REMOV", "FIX", "REGRESSION",
            "PROGRESS", "BLOCK", "COMPIL",
            "PERSIST", "REMAIN", "RESUM",
        )):
            continue

        selected.append(comment)

    return selected[-3:]


def extract_acceptance(result):
    match = re.search(
        r"ACCEPTANCE CRITERIA(.*?)(?:OUT OF SCOPE|VALIDATION|NOTES|COMMENTS)",
        result, re.S
    )
    if not match:
        return []

    criteria = []

    for line in match.group(1).splitlines():
        line = line.strip()

        if line.startswith(("•", "-")):
            criteria.append(line.lstrip("•- ").strip())

    return criteria


def remaining_work(criteria, comments):
    heading("REMAINING WORK")

    if not criteria:
        print("No acceptance criteria available")
        return

    print("Acceptance gates requiring verification:")

    for i, criterion in enumerate(criteria, 1):
        print(f"  {i:2}. [ ] {criterion}")

    print()
    print("Latest reported blockers / outstanding work:")

    # Only extract explicit unresolved-work clauses.
    # Do not mistake a successful regression description for a blocker.
    patterns = [
        r"(?:work remains on|remaining work(?: includes|:)?|"
        r"still outstanding:|outstanding:)\s*([^.!]+)",
        r"([^.!;]*\b(?:under investigation|not yet verified|"
        r"still failing|remains blocked)\b[^.!;]*)",
        r"([^.!;]*\b(?:restart/live-exit acceptance|"
        r"system-wide path-generation/persistence removal)\b"
        r"[^.!;]*\b(?:outstanding|required|remain)\b[^.!;]*)",
    ]

    found = []
    for comment in reversed(progress_comments(comments)):
        body = comment["body"]
        for pattern in patterns:
            for match in re.finditer(pattern, body, re.I):
                phrase = match.group(1).strip(" :;,.")
                if phrase:
                    found.append((comment["time"], phrase))

    seen = set()
    count = 0

    for timestamp, phrase in found:
        key = phrase.lower()
        if key in seen:
            continue
        seen.add(key)
        print(f"  [{timestamp}] {phrase[:240]}")
        count += 1
        if count >= 6:
            break

    if not count:
        print("  No explicit outstanding-work statements in recent updates.")

    print()
    print(
        "Note: unchecked gates are NOT automatically failures. "
        "Completion requires independent acceptance evidence."
    )

def bead_summary(issue):
    heading(f"BEADS — {issue}")

    result = run("bd", "show", issue)

    if not result:
        print("Bead unavailable")
        return

    lines = result.splitlines()

    for line in lines[:4]:
        print(line[:150])

    for label in ("BLOCKS",):
        try:
            index = next(
                i for i, line in enumerate(lines)
                if line.strip() == label
            )
        except StopIteration:
            continue

        print(f"\n{label}")

        for line in lines[index + 1:index + 7]:
            stripped = line.strip()
            if stripped.isupper():
                break
            if stripped:
                print(" ", stripped[:130])

    # Dependency blockers are distinct from implementation blockers.
    dependency_section = re.search(
        r"DEPENDS ON(.*?)(?:BLOCKS|COMMENTS|$)",
        result, re.S
    )
    if dependency_section:
        pending = [
            line.strip()
            for line in dependency_section.group(1).splitlines()
            if line.strip().startswith(("→ ◐", "→ ○", "→ ✕"))
        ]
        if pending:
            heading("DEPENDENCY BLOCKERS")
            for line in pending:
                print(" ", line)

    comments = parse_bead_comments(result)
    updates = progress_comments(comments)

    heading("LATEST PROGRESS UPDATES")

    if updates:
        for comment in updates:
            print(
                f"  [{comment['time']}] "
                f"{comment['author']}"
            )
            print("   ", comment["body"][:650])
            print()
    else:
        print("No recent implementation/validation comments.")

    criteria = extract_acceptance(result)
    remaining_work(criteria, comments)
    return bool(updates)


def recent_tests():
    """Compact, read-only summary of recent test evidence."""
    heading("CURRENT TEST RESULTS")
    # Latest known completed results, selected from task-specific logs.
    # Never treat a focused pass as clearing a full-suite failure.
    import re as _re
    from datetime import datetime as _dt

    components = {
        "AutoTrader": ["sim052-auto-trader-final.log", "sim052-auto-trader.log", "sim052-autotrader.log"],
        "Learning": ["sim052-learning-final.log", "sim052-learning.log"],
        "Strategy": ["sim052-strategy.log"],
        "PaperExchange": ["sim052-paper-exchange.log"],
        "Insights": ["sim052-insights-pass.log", "sim052-insights-after.log",
                     "sim052-insights-current.log", "sim052-insights.log"],
        "PM lifecycle (focused)": ["sim052-pm-lifecycle-latest.log",
                                   "sim052-pm-lifecycle.log"],
    }
    result_re = _re.compile(
        r"test result:\s*(ok|FAILED)\.\s*(\d+)\s+passed;\s*(\d+)\s+failed",
        _re.I,
    )
    for component, names in components.items():
        found = []
        for name in names:
            path = Path("/tmp") / name
            if not path.is_file():
                continue
            try:
                with path.open("rb") as f:
                    f.seek(0, 2)
                    f.seek(max(0, f.tell() - 262144))
                    content = f.read().decode("utf-8", errors="replace")
                matches = list(result_re.finditer(content))
                if matches:
                    # A Rust invocation can contain several test summaries.
                    # Prefer the largest completed suite rather than a trailing
                    # empty doc-test or integration-test suite.
                    passed = sum(int(m.group(2)) for m in matches)
                    failed = sum(int(m.group(3)) for m in matches)
                    found.append((path.stat().st_mtime, passed,
                                  failed, name))
            except OSError:
                continue
        if found:
            _, passed, failed, name = max(found)
            status = "PASSED" if failed == 0 else "FAILED"
            print(f"  {component}: {status} ({passed} passed, {failed} failed) [{name}]")
        else:
            print(f"  {component}: No completed result found")
    print()
    heading("RECENT TEST EVIDENCE")

    import json

    roots = [
        Path.home() / ".cache/sbe-diagnostics",
        ROOT / "reports",
        Path("/tmp"),
    ]

    candidates = []

    for root in roots:
        if not root.exists():
            continue

        for path in root.iterdir():
            if not path.is_file():
                continue

            name = path.name.lower()

            if path.suffix not in (".log", ".json"):
                continue

            if not any(
                key in name
                for key in ("bounded-", "test_failures-", "test", "affected_tests-")
            ) and not (
                root == Path("/tmp")
                and name.startswith("sim052-")
                and name.endswith(".log")
            ):
                continue

            try:
                stat = path.stat()
                candidates.append((stat.st_mtime, path))
            except OSError:
                continue

    candidates.sort(reverse=True)

    # Include enough evidence to cover several components.
    candidates = candidates[:20]

    if not candidates:
        print("  No recent test evidence found.")
        return

    rust_result = re.compile(
        r"test result:\s*(ok|FAILED)\.\s*"
        r"(\d+)\s+passed;\s*(\d+)\s+failed",
        re.I
    )

    named_failure = re.compile(
        r"^test\s+(.+?)\s+\.\.\.\s+FAILED\s*$",
        re.M
    )

    def inspect(path):
        try:
            # Read at most the last 256 KiB of a log.
            with path.open("rb") as f:
                f.seek(0, 2)
                size = f.tell()
                f.seek(max(0, size - 262144))
                raw = f.read().decode("utf-8", errors="replace")
        except OSError:
            return {"status": "UNKNOWN", "summary": "Unreadable file"}

        if path.suffix == ".json":
            try:
                data = json.loads(raw)
            except (ValueError, TypeError):
                return {
                    "status": "UNKNOWN",
                    "summary": "JSON could not be parsed",
                }

            if "test_failures-" in path.name:
                failures = []

                def collect(value):
                    if isinstance(value, dict):
                        for key, item in value.items():
                            if key in ("test_name", "name") and isinstance(item, str):
                                if "::" in item:
                                    failures.append(item)
                            elif isinstance(item, (dict, list)):
                                collect(item)
                    elif isinstance(value, list):
                        for item in value:
                            collect(item)

                collect(data)
                failures = list(dict.fromkeys(failures))

                if failures:
                    return {
                        "status": "FAILED",
                        "summary": f"{len(failures)} named failure(s)",
                        "failures": failures[:5],
                    }

                # Don't mistake missing structured names for zero failures.
                return {
                    "status": "FAILURE REPORT",
                    "summary": "Failure evidence recorded; names unavailable",
                }

            return {
                "status": "INFO",
                "summary": "Diagnostic metadata (not a test result)",
            }

        results = rust_result.findall(raw)

        if results:
            passed = sum(int(x[1]) for x in results)
            failed = sum(int(x[2]) for x in results)

            status = "FAILED" if failed else "PASSED"

            names = list(dict.fromkeys(named_failure.findall(raw)))

            return {
                "status": status,
                "summary": f"{passed} passed, {failed} failed",
                "failures": names[:5],
            }

        # Handle non-Rust test output, such as React/Vitest/Jest.
        react_pass = re.search(
            r"(?:Tests?:?\s+)?(\d+)\s+passed(?:\s*[,;]\s*0\s+failed)?",
            raw,
            re.I
        )

        react_fail = re.search(
            r"(\d+)\s+failed",
            raw,
            re.I
        )

        if react_pass:
            passed = int(react_pass.group(1))
            failed = int(react_fail.group(1)) if react_fail else 0

            return {
                "status": "FAILED" if failed else "PASSED",
                "summary": f"{passed} passed, {failed} failed",
            }

        if re.search(r"\b(?:FAILED|FAILURES|ERROR)\b", raw, re.I):
            return {
                "status": "CHECK",
                "summary": "Failure/error text present; no reliable summary",
            }

        return {
            "status": "UNKNOWN",
            "summary": "No recognised test summary",
        }

    latest_full_suite_failure = None
    newer_focused_pass = False

    for timestamp, path in candidates:
        result = inspect(path)

        time_label = dt.datetime.fromtimestamp(timestamp).strftime("%H:%M:%S")
        status = result["status"]
        summary = result["summary"]

        # Colouring is handled by the existing output formatter.
        print(f"  {time_label}  {path.name}")
        print(f"    {status}: {summary}")

        for name in result.get("failures", []):
            print(f"      FAILED: {name[:160]}")

        if status == "FAILED" and (
            "bounded-" in path.name or "test_failures-" in path.name
        ):
            if latest_full_suite_failure is None:
                latest_full_suite_failure = timestamp

        if status == "PASSED" and (
            latest_full_suite_failure is not None
            and timestamp > latest_full_suite_failure
        ):
            newer_focused_pass = True

    print()
    print("TEST INTERPRETATION")
    print("  Test files are repository-wide, not task-attributed.")
    print("  Passing focused tests do not clear earlier full-suite failures.")
    print("  UNKNOWN means the result format was not recognised.")

def agent_activity():
    heading("AGENT ACTIVITY")
    output = run("pgrep", "-x", "codex")
    processes = [line for line in output.splitlines() if line.strip()]
    print(f"Codex process matches: {len(processes)}")

    sessions_dir = Path.home() / ".codex/sessions"
    if not sessions_dir.exists():
        print("No local session directory")
        return

    # Bounded to the most recent date directories.
    today = dt.date.today()
    paths = []
    for offset in range(3):
        date = today - dt.timedelta(days=offset)
        directory = (
            sessions_dir / str(date.year)
            / f"{date.month:02d}" / f"{date.day:02d}"
        )
        if directory.exists():
            paths.extend(directory.glob("rollout-*.jsonl"))

    paths.sort(key=lambda p: p.stat().st_mtime, reverse=True)

    for path in paths[:4]:
        age = (dt.datetime.now().timestamp() -
               path.stat().st_mtime) / 60
        print(f"  Session: {path.name}")
        print(f"  Last file update: {age:.1f} minutes ago")
        print("  Activity: UNKNOWN (mtime is not a heartbeat)")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--task", required=True
    )
    args = parser.parse_args()

    print(
        "AGENT PROGRESS — "
        + dt.datetime.now().strftime("%Y-%m-%d %H:%M:%S")
    )
    print("=" * 62)

    task_has_updates = bead_summary(args.task)

    if task_has_updates:
        heading("REPOSITORY-WIDE ACTIVITY (NOT TASK-ATTRIBUTED)")
        git_summary()
        if args.task.startswith("sbe_ts-tcc0.8.2"):
            recent_tests()
        else:
            heading("TEST EVIDENCE")
            print("No task-attributed test results available.")
            print("Historical SIM-05.2 logs excluded.")
        agent_activity()
    else:
        heading("TASK ACTIVITY")
        print("No task-specific implementation or validation updates.")
        print("Repository-wide Git changes and tests are omitted.")
        print("Inspect the unfinished dependencies above for prerequisite work.")


if __name__ == "__main__":
    main()
