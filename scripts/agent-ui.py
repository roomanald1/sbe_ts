#!/usr/bin/env python3
"""Interactive, read-only Codex/Beads monitoring dashboard."""

import argparse
import base64
import os
import re
import subprocess
import sys
from pathlib import Path
from datetime import datetime

from rich.text import Text
from textual import work
from textual.app import App, ComposeResult
from textual.binding import Binding
from textual.containers import Horizontal, Vertical
from textual.widgets import Button, Footer, Header, RichLog, Static

ROOT = Path(__file__).resolve().parent.parent

SECTIONS = (
    "Overview",
    "Progress",
    "Tests",
    "Beads",
    "Git",
    "Activity",
)

MILESTONES = [
    (
        "Dated-carry path removal",
        r"removed dated-carry quote-path capture",
        r"dated-carry.*(?:verified|acceptance passed)",
    ),
    (
        "Trade path removal",
        r"trade.*path.*(?:removed|eliminated|path-free)",
        r"trade.*path.*(?:verified|acceptance passed)",
    ),
    (
        "Scout path removal",
        r"scout.*path.*(?:removed|eliminated)",
        r"scout.*path.*(?:verified|acceptance passed)",
    ),
    (
        "Insights persistence removal",
        r"insights.*(?:path|persistence).*(?:removed|eliminated)",
        r"insights.*(?:path|persistence).*(?:verified|acceptance passed)",
    ),
    (
        "Learning candle independence",
        r"learning.*(?:okx candles|exchange candles|decoupled)",
        r"learning.*(?:verified|acceptance passed)",
    ),
    (
        "Obsolete storage removal",
        r"obsolete.*(?:storage|table).*(?:removed|dropped)",
        r"obsolete.*(?:storage|table).*(?:verified|acceptance passed)",
    ),
    (
        "Restart recovery",
        r"(?:restart|recovery).*(?:regression passed|test passed)",
        r"(?:restart|recovery).*(?:acceptance passed|verified)",
    ),
    (
        "Live exit regression",
        r"(?:live.exit|exit.behaviour).*(?:regression passed|test passed)",
        r"(?:live.exit|exit.behaviour).*(?:acceptance passed|verified)",
    ),
]

def section(report, start, end=None):
    pos = report.find(start)
    if pos < 0:
        return ""
    result = report[pos:]
    if end:
        stop = result.find(end, len(start))
        if stop >= 0:
            result = result[:stop]
    return result.strip()

def progress_bar(value, width=22):
    value = max(0, min(100, value))
    count = round(value * width / 100)
    return "█" * count + "░" * (width - count)

def parse_report(report, bead_id):
    bead = section(
        report, f"BEADS — {bead_id}",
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
    tests = section(
        report, "RECENT TEST EVIDENCE",
        "AGENT ACTIVITY"
    )

    gates = re.findall(
        r"^\s*\d+\.\s+\[([ xX✓])\]\s+(.+)$",
        remaining, re.M
    )
    verified = sum(
        mark.lower() == "x" or mark == "✓"
        for mark, _ in gates
    )
    confirmed = (
        100 * verified / len(gates)
        if gates else None
    )

    status_match = re.search(
        r"\[P\d+\s*·\s*(OPEN|IN_PROGRESS|CLOSED|BLOCKED)\]",
        bead
    )
    status = status_match.group(1) if status_match else "UNKNOWN"

    blocking = len(re.findall(r"^\s*←\s+", bead, re.M))
    dependencies = len(re.findall(r"^\s*→\s+", bead, re.M))

    timestamps = re.findall(
        r"\[(20\d\d-\d\d-\d\d \d\d:\d\d)\]",
        updates
    )
    last_update = max(timestamps) if timestamps else "Unknown"

    lease_match = re.search(r"^Lease:.*$", bead, re.M)
    lease = lease_match.group(0) if lease_match else "Not reported"

    # Each test record starts with a timestamp and filename.
    # Identify the latest recorded full-suite failure separately
    # from focused test results.
    test_records = re.split(
        r"(?=^\s*\d{2}:\d{2}:\d{2}\s+\S+)",
        tests,
        flags=re.M,
    )

    latest_full_failure = None
    latest_failure_file = None
    focused_passes = []

    for record in test_records:
        header = re.search(
            r"^\s*(\d{2}:\d{2}:\d{2})\s+(\S+)",
            record,
            re.M,
        )
        if not header:
            continue

        filename = header.group(2)
        result = re.search(
            r"^\s*FAILED:\s*(\d+)\s+passed,\s*(\d+)\s+failed",
            record,
            re.M,
        )
        passed = re.search(
            r"^\s*PASSED:\s*(\d+)\s+passed,\s*(\d+)\s+failed",
            record,
            re.M,
        )

        if result:
            count = int(result.group(2))
            if latest_full_failure is None:
                latest_full_failure = count
                latest_failure_file = filename

        elif passed:
            focused_passes.append(
                (filename, int(passed.group(1)))
            )

    # Only estimate implementation progress for a task with
    # explicitly defined milestones.
    inferred = None
    milestone_results = []

    if bead_id == "sbe_ts-tcc0.8.2":
        # The latest progress comments are evidence, not proof.
        # Exclude explicitly outstanding-work statements to avoid
        # awarding credit for unfinished implementation.
        evidence_lines = [
            line for line in updates.splitlines()
            if not re.search(
                r"work remains|outstanding|under investigation|"
                r"still failing|not yet verified",
                line,
                re.I,
            )
        ]
        evidence = "\n".join(evidence_lines)

        score = 0

        for name, implementation, validation in MILESTONES:
            if re.search(validation, evidence, re.I):
                state = "Verified implementation signal"
                value = 1.0
            elif re.search(implementation, evidence, re.I):
                state = "Reported implementation"
                value = 0.75
            else:
                state = "No completion evidence"
                value = 0.0

            milestone_results.append((name, state, value))
            score += value

        inferred = min(
            90.0,
            100 * score / len(MILESTONES)
        )

    # Extract outstanding-work statements from the existing report.
    outstanding = section(
        remaining,
        "Latest reported blockers / outstanding work:",
        "Note: unchecked gates"
    )

    return {
        "bead_id": bead_id,
        "status": status,
        "last_update": last_update,
        "lease": lease,
        "blocking": blocking,
        "dependencies": dependencies,
        "confirmed": confirmed,
        "verified": verified,
        "gate_count": len(gates),
        "inferred": inferred,
        "milestones": milestone_results,
        "latest_full_failure": latest_full_failure,
        "latest_failure_file": latest_failure_file,
        "focused_passes": focused_passes,
        "outstanding": outstanding,
        "updates": updates,
        "remaining": remaining,
    }

class AgentUI(App):
    TITLE = "Agent Monitor"

    CSS = """
    Screen {
        background: $surface;
    }
    #top {
        height: auto;
        padding: 1 2;
        background: $panel;
    }
    #summary {
        height: auto;
        padding: 1 2;
    }
    .metric {
        width: 1fr;
        height: 7;
        border: round $primary;
        padding: 1;
        margin-right: 1;
    }
    #navigation {
        height: auto;
        padding: 1 2;
    }
    #navigation Button {
        margin-right: 1;
        min-width: 11;
    }
    #details {
        height: 1fr;
        margin: 1 2;
        border: round $primary;
    }
    #log {
        height: 1fr;
        padding: 1;
    }
    """

    BINDINGS = [
        Binding("r", "refresh", "Refresh"),
        Binding("c", "copy_all", "Copy All"),
        Binding("1", "show_overview", "Overview"),
        Binding("2", "show_progress", "Progress"),
        Binding("3", "show_tests", "Tests"),
        Binding("4", "show_beads", "Beads"),
        Binding("5", "show_git", "Git"),
        Binding("6", "show_activity", "Activity"),
        Binding("escape", "back_to_epics", "Back to Epics"),
        Binding("q", "quit", "Quit"),
    ]

    def __init__(self, bead_id):
        super().__init__()
        self.bead_id = bead_id
        self.report = ""
        self.data = {}
        self.current_section = "Overview"
        self.loading = False

    def compose(self) -> ComposeResult:
        yield Header(show_clock=True)

        with Vertical(id="top"):
            yield Static(
                f"Task: {self.bead_id}",
                id="task-title"
            )
            yield Static(
                "Loading...",
                id="status"
            )

        with Horizontal(id="summary"):
            yield Static(
                "Inferred: —",
                classes="metric",
                id="inferred"
            )
            yield Static(
                "Confirmed: —",
                classes="metric",
                id="confirmed"
            )
            yield Static(
                "Tests: —",
                classes="metric",
                id="tests"
            )
            yield Static(
                "Blocking: —",
                classes="metric",
                id="blocking"
            )

        with Horizontal(id="navigation"):
            for name in SECTIONS:
                yield Button(
                    name,
                    id=f"nav-{name.lower()}"
                )
            yield Button("Copy All", id="copy-all")

        with Vertical(id="details"):
            yield Static(
                "Overview",
                id="detail-title"
            )
            yield RichLog(
                id="log",
                highlight=True,
                markup=False,
                wrap=True
            )

        yield Footer()

    def on_mount(self):
        self.refresh_report()
        self.set_interval(60, self.refresh_report)

    def on_button_pressed(self, event: Button.Pressed):
        name = event.button.label.plain
        if event.button.id == "copy-all":
            self.action_copy_all()
        elif name in SECTIONS:
            self.show_section(name)

    def action_copy_all(self):
        if not self.report:
            self.notify("No report loaded yet.", severity="warning")
            return

        data = self.data
        header = (
            f"AGENT DASHBOARD EXPORT\n"
            f"Task: {self.bead_id}\n"
            f"Status: {data.get('status', 'UNKNOWN')}\n"
            f"Last update: {data.get('last_update', 'Unknown')}\n"
            f"Blocking downstream: {data.get('blocking', 0)}\n"
            f"Prerequisites: {data.get('dependencies', 0)}\n"
            f"Implementation progress: Not estimated\n"
          f"Confirmed: {data.get('verified', 0)}/{data.get('gate_count', 0)} gates\n"
            f"\n{'=' * 65}\n\n"
        )

        content = header + self.report
        encoded = base64.b64encode(content.encode("utf-8")).decode("ascii")

        # OSC 52: request clipboard copy through terminal emulator.
        sequence = f"\x1b]52;c;{encoded}\x07"

        try:
            with open("/dev/tty", "w") as terminal:
                terminal.write(sequence)
                terminal.flush()
            self.notify(
                f"Sent {len(content):,} characters to terminal clipboard."
            )
        except OSError as exc:
            self.notify(
                f"Clipboard unavailable: {exc}",
                severity="error"
            )

    def action_back_to_epics(self):
        self.exit(result="back")


    def action_refresh(self):
        self.refresh_report()

    def action_show_overview(self):
        self.show_section("Overview")

    def action_show_progress(self):
        self.show_section("Progress")

    def action_show_tests(self):
        self.show_section("Tests")

    def action_show_beads(self):
        self.show_section("Beads")

    def action_show_git(self):
        self.show_section("Git")

    def action_show_activity(self):
        self.show_section("Activity")

    def refresh_report(self):
        if self.loading:
            return
        self.loading = True
        self.query_one("#status", Static).update(
            "Refreshing read-only evidence..."
        )
        self.load_report()

    @work(thread=True, exclusive=True)
    def load_report(self):
        try:
            result = subprocess.run(
                [
                    sys.executable,
                    str(ROOT / "scripts/agent-progress.py"),
                    "--task",
                    self.bead_id,
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
                timeout=40,
                env={
                    **os.environ,
                    "NO_COLOR": "1",
                },
            )

            if result.returncode:
                raise RuntimeError(
                    result.stderr.strip()
                    or result.stdout.strip()
                    or f"Reporter exited {result.returncode}"
                )

            data = parse_report(
                result.stdout,
                self.bead_id
            )

            self.call_from_thread(
                self.apply_report,
                result.stdout,
                data
            )

        except Exception as exc:
            self.call_from_thread(
                self.show_error,
                str(exc)
            )

    def show_error(self, message):
        self.loading = False
        self.query_one("#status", Static).update(
            f"[red]Refresh failed: {message}[/red]"
        )

    def apply_report(self, report, data):
        self.report = report
        self.data = data
        self.loading = False

        self.query_one("#status", Static).update(
            f"Status: {data['status']}    "
            f"Last Beads update: {data['last_update']}    "
            f"Auto-refresh: 60s"
        )

        inferred = data["inferred"]
        self.query_one("#inferred", Static).update(
            "INFERRED IMPLEMENTATION\n"
            + (
                f"{progress_bar(inferred)} {inferred:.1f}%\n"
                "Reported estimate"
                if inferred is not None
                else "Not scored"
            )
        )

        confirmed = data["confirmed"]
        self.query_one("#confirmed", Static).update(
            "CONFIRMED ACCEPTANCE\n"
            + (
                f"{progress_bar(confirmed)} {confirmed:.1f}%\n"
                f"{data['verified']}/{data['gate_count']} checked"
                if confirmed is not None
                else "No checklist available"
            )
        )

        failure = data["latest_full_failure"]
        self.query_one("#tests", Static).update(
            "RECORDED TEST FAILURES\n"
            + (
                f"{failure} in latest displayed failing run\n"
                f"{data['latest_failure_file']}"
                if failure is not None
                else "No failing run in displayed logs"
            )
        )

        self.query_one("#blocking", Static).update(
            "TASK RELATIONSHIPS\n"
            f"Blocking: {data['blocking']}\n"
            f"Prerequisites: {data['dependencies']}"
        )

        self.show_section(self.current_section)

    def show_section(self, name):
        self.current_section = name
        self.query_one("#detail-title", Static).update(
            f"{name} — {self.bead_id}"
        )

        log = self.query_one("#log", RichLog)
        log.clear()

        if not self.report:
            log.write("Waiting for report...")
            return

        d = self.data

        if name == "Overview":
            content = (
                f"STATUS: {d['status']}\n"
                f"Last update: {d['last_update']}\n"
                f"{d['lease']}\n\n"
                "LATEST OUTSTANDING WORK\n"
                "-----------------------\n"
                f"{d['outstanding'] or 'No explicit outstanding-work statements.'}\n\n"
                "TEST STATUS\n"
                "-----------\n"
                f"Latest displayed failing run: "
                f"{d['latest_full_failure'] if d['latest_full_failure'] is not None else 'None'} failures\n"
                f"Evidence: {d['latest_failure_file'] or 'Unavailable'}\n\n"
                "TASK RELATIONSHIPS\n"
                "------------------\n"
                f"Blocking downstream tasks: {d['blocking']}\n"
                f"Prerequisites: {d['dependencies']}\n\n"
                "Refreshes automatically every 60 seconds.\n"
                "R = refresh now, Q = quit."
            )



        elif name == "Progress":
            lines = []

            def heading(title):
                lines.extend([
                    "",
                    title,
                    "━" * 66,
                    "",
                ])

            def item(title, detail=None, state=None):
                prefix = f"[{state}] " if state else "• "
                lines.append(prefix + title)
                if detail:
                    lines.append("    " + detail)
                lines.append("")

            # Most recent task-specific progress update.
            updates = re.findall(
                r"(?ms)^\s*\[(20\d{2}-\d{2}-\d{2} "
                r"\d{2}:\d{2})\]\s+([^\n]+)\n"
                r"(.*?)(?=^\s*\[20\d{2}-|\Z)",
                d["updates"],
            )
            updates.sort(key=lambda entry: entry[0], reverse=True)

            heading("CURRENT FOCUS — LAST REPORTED")

            if updates:
                timestamp, author, body = updates[0]
                lines.append(f"Updated: {timestamp}")
                lines.append(f"Agent:   {author.strip()}")
                lines.append("")

                # Split long updates into readable sentences.
                paragraphs = re.split(
                    r"(?<=[.!?])\s+(?=[A-Z])",
                    body.strip(),
                )

                for paragraph in paragraphs:
                    paragraph = paragraph.strip()
                    if paragraph:
                        lines.append("• " + paragraph)
                        lines.append("")
            else:
                lines.append("No recent task-specific update available.")

            heading("IMPLEMENTATION WORK ITEMS")

            milestones = d.get("milestones", [])

            if milestones:
                for title, state, value in milestones:
                    if value >= 1:
                        label = "VERIFIED"
                    elif value > 0:
                        label = "REPORTED"
                    else:
                        label = "PENDING"

                    item(title, state, label)
            else:
                lines.append("No milestone definitions for this task.")

            heading("OUTSTANDING / BLOCKED WORK")

            outstanding = d.get("outstanding", "").strip()

            if outstanding:
                for raw_line in outstanding.splitlines():
                    entry = raw_line.strip()
                    if not entry:
                        continue

                    # Remove date prefix for readability.
                    entry = re.sub(
                        r"^\[20\d{2}-\d{2}-\d{2} "
                        r"\d{2}:\d{2}\]\s*",
                        "",
                        entry,
                    )

                    item(entry)
            else:
                lines.append("No outstanding work recorded.")

            heading("ACCEPTANCE CHECKLIST")

            remaining = d.get("remaining", "")

            gate_lines = re.findall(
                r"^\s*(\d+)\.\s+\[([ xX✓])\]\s+(.+)$",
                remaining,
                re.M,
            )

            if gate_lines:
                for number, mark, title in gate_lines:
                    checked = mark.lower() == "x" or mark == "✓"
                    label = "PASS" if checked else "OPEN"
                    item(f"{number}. {title}", state=label)
            else:
                lines.append("No acceptance gates found.")

            heading("PROGRESS SUMMARY")

            inferred = d.get("inferred")
            confirmed = d.get("confirmed")

            lines.append(
                "Implementation estimate: "
                + (
                    f"{inferred:.1f}%"
                    if inferred is not None
                    else "Not scored"
                )
            )

            lines.append(
                "Acceptance gates checked: "
                f"{d.get('verified', 0)}/"
                f"{d.get('gate_count', 0)}"
            )

            lines.extend([
                "",
                "Implementation is an estimate based on reported evidence.",
                "Acceptance requires independent verification.",
                "Current focus is the last reported update, not a live trace.",
            ])

            content = "\n".join(lines)

        elif name == "Tests":
            content = section(
                self.report,
                "RECENT TEST EVIDENCE",
                "AGENT ACTIVITY"
            )

        elif name == "Beads":
            content = section(
                self.report,
                f"BEADS — {self.bead_id}",
                "REPOSITORY-WIDE ACTIVITY"
            )

        elif name == "Git":
            content = section(
                self.report,
                "GIT IMPLEMENTATION",
                "RECENT TEST EVIDENCE"
            )

        else:
            content = section(
                self.report,
                "AGENT ACTIVITY"
            )

        for line in content.splitlines():
            style = None

            if re.search(
                r"\bFAILED\b|\bBLOCKED\b",
                line
            ):
                style = "red"

            elif re.search(
                r"\bPASSED\b|test result: ok",
                line
            ):
                style = "green"

            elif re.search(
                r"IN_PROGRESS|\[ \]|outstanding",
                line,
                re.I
            ):
                style = "yellow"

            log.write(Text(line, style=style))

if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--task", default=None)
    parser.add_argument(
        "--from-browser",
        action="store_true"
    )
    args = parser.parse_args()
    if args.task is None:
        raise SystemExit(
            subprocess.call(
                [sys.executable, str(ROOT / "scripts/agent-browser.py")],
                cwd=ROOT,
            )
        )
    outcome = AgentUI(args.task).run()

    if args.from_browser and outcome == "back":
        raise SystemExit(10)
