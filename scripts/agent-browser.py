#!/usr/bin/env python3
"""Read-only Beads browser with conservative agent activity reporting."""

import json
import re
import subprocess
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path

from textual.app import App, ComposeResult
from textual.binding import Binding
from textual.containers import Horizontal, Vertical
from textual.widgets import (
    Button, DataTable, Footer, Header, Input, Static
)


import importlib.util

_activity_path = Path(__file__).with_name(
    "agent-session-activity.py"
)
_spec = importlib.util.spec_from_file_location(
    "agent_session_activity", _activity_path
)
_activity_module = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_activity_module)
collect_activity = _activity_module.collect_activity

ROOT = Path(__file__).resolve().parent.parent

FILTERS = (
    "All",
    "Active",
    "Recently active",
    "Idle",
    "Unknown",
)

def run_bd(*args):
    result = subprocess.run(
        ["bd", *args],
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=30,
    )
    if result.returncode:
        raise RuntimeError(
            result.stderr.strip() or "Beads command failed"
        )
    return json.loads(result.stdout)

def load_issues():
    data = run_bd("list", "--json")
    if isinstance(data, dict):
        data = (
            data.get("issues")
            or data.get("items")
            or data.get("results")
            or []
        )
    if not isinstance(data, list):
        raise RuntimeError("Unexpected Beads response")
    return [x for x in data if isinstance(x, dict)]

def ident(issue):
    return str(issue.get("id") or "")

def kind(issue):
    return str(
        issue.get("issue_type")
        or issue.get("type")
        or "task"
    ).lower()

def parent(issue):
    value = issue.get("parent_id") or issue.get("parent")
    if isinstance(value, dict):
        value = value.get("id")
    if value:
        return str(value)

    for dependency in issue.get("dependencies") or []:
        if not isinstance(dependency, dict):
            continue
        relation = str(
            dependency.get("type")
            or dependency.get("dependency_type")
            or ""
        ).lower()
        if relation in ("parent-child", "parent_child"):
            return str(
                dependency.get("depends_on_id")
                or dependency.get("id")
                or ""
            )
    return ""

def parse_time(value):
    if not value:
        return None
    try:
        return datetime.fromisoformat(
            str(value).replace("Z", "+00:00")
        ).astimezone(timezone.utc)
    except (ValueError, TypeError):
        return None


def activity(issue, evidence=None):
    """Return task-correlated activity, not Beads workflow status."""
    evidence = evidence or {}
    issue_id = ident(issue)

    if issue_id in evidence:
        return evidence[issue_id]["state"]

    if kind(issue) == "epic":
        prefix = issue_id + "."
        child_states = [
            data["state"]
            for task_id, data in evidence.items()
            if task_id.startswith(prefix)
        ]
        if "Recently active" in child_states:
            return "Recently active"

    if str(issue.get("status", "")).lower() == "closed":
        return "Idle"

    return "Unknown"


class Browser(App):
    TITLE = "Agent Monitor — Epics & Tasks"

    CSS = """
    Screen {
        background: $surface;
    }
    #intro {
        height: auto;
        padding: 1 2;
        background: $panel;
    }
    #controls {
        height: auto;
        padding: 1 2;
    }
    #search {
        width: 2fr;
    }
    #filter {
        width: 1fr;
        margin-left: 1;
    }
    #table {
        height: 1fr;
        margin: 0 2 1 2;
    }
    #hint {
        height: auto;
        padding: 1 2;
        background: $panel;
    }
    """

    BINDINGS = [
        Binding("r", "reload", "Reload"),
        Binding("escape", "back", "Back"),
        Binding("q", "quit_browser", "Quit"),
    ]

    def __init__(self, initial_epic=None):
        super().__init__()
        self.activity_evidence = {}
        self.issues = []
        self.visible_issues = []
        self.selected_epic = initial_epic
        self.filter_index = 0
        self.chosen_task = None

    def compose(self) -> ComposeResult:
        yield Header(show_clock=True)

        with Vertical(id="intro"):
            yield Static("EPICS", id="heading")
            yield Static("Loading Beads...", id="status")

        with Horizontal(id="controls"):
            yield Input(
                placeholder="Search ID or title",
                id="search"
            )
            yield Button(
                "Filter: All",
                id="filter"
            )

        yield DataTable(
            id="table",
            cursor_type="row"
        )

        yield Static(
            "Enter: Open   Esc: Back   "
            "Filter: Cycle activity   R: Reload   Q: Quit",
            id="hint"
        )

        yield Footer()

    def on_mount(self):
        table = self.query_one("#table", DataTable)
        table.add_columns(
            "ID",
            "Agent activity",
            "Beads status",
            "Type",
            "Title",
        )
        self.action_reload()
        self.set_interval(60, self.action_reload)

    def action_reload(self):
        try:
            self.issues = load_issues()
            self.activity_evidence = collect_activity(
                [ident(issue) for issue in self.issues]
            )
            self.populate()
        except Exception as exc:
            self.issues = []
            self.populate()
            self.query_one("#status", Static).update(
                f"Beads error: {exc}"
            )

    def action_back(self):
        if self.selected_epic is not None:
            self.selected_epic = None
            self.query_one("#search", Input).value = ""
            self.populate()

    def action_quit_browser(self):
        self.exit(result=None)

    def on_button_pressed(self, event: Button.Pressed):
        if event.button.id == "filter":
            self.filter_index = (
                self.filter_index + 1
            ) % len(FILTERS)

            self.query_one("#filter", Button).label = (
                f"Filter: {FILTERS[self.filter_index]}"
            )
            self.populate()

    def on_input_changed(self, event: Input.Changed):
        if event.input.id == "search":
            self.populate()

    def populate(self):
        table = self.query_one("#table", DataTable)
        table.clear()
        self.visible_issues = []

        query = self.query_one(
            "#search", Input
        ).value.lower().strip()

        by_id = {
            ident(issue): issue
            for issue in self.issues
        }

        if self.selected_epic is None:
            candidates = [
                issue for issue in self.issues
                if kind(issue) == "epic"
            ]

            if not candidates:
                candidates = [
                    issue for issue in self.issues
                    if not parent(issue)
                ]

            heading = "EPICS — select to browse tasks"

        else:
            epic = by_id.get(self.selected_epic, {})
            heading = (
                f"{self.selected_epic} — "
                f"{epic.get('title', 'Tasks')}"
            )

            candidates = [
                issue for issue in self.issues
                if parent(issue) == self.selected_epic
                or ident(issue).startswith(
                    self.selected_epic + "."
                )
            ]

        self.query_one("#heading", Static).update(heading)

        selected_filter = FILTERS[self.filter_index]

        candidates.sort(
            key=lambda issue: (
                str(issue.get("status", "")).lower()
                == "closed",
                ident(issue),
            )
        )

        for issue in candidates:
            issue_id = ident(issue)
            title = str(issue.get("title", ""))
            agent_state = activity(issue, self.activity_evidence)

            if query and query not in (
                issue_id + " " + title
            ).lower():
                continue

            if (
                selected_filter != "All"
                and agent_state != selected_filter
            ):
                continue

            self.visible_issues.append(issue)

            table.add_row(
                issue_id,
                agent_state,
                str(issue.get("status", "unknown")),
                kind(issue),
                title,
            )

        self.query_one("#status", Static).update(
            f"{len(self.visible_issues)} shown / "
            f"{len(self.issues)} loaded | "
            "Activity requires task-specific evidence"
        )

    def on_data_table_row_selected(
        self,
        event: DataTable.RowSelected
    ):
        index = event.cursor_row

        if not 0 <= index < len(self.visible_issues):
            return

        issue = self.visible_issues[index]
        issue_id = ident(issue)

        if kind(issue) == "epic":
            self.selected_epic = issue_id
            self.query_one("#search", Input).value = ""
            self.populate()
            return

        self.chosen_task = issue_id
        self.exit(
            result={
                "task": issue_id,
                "epic": self.selected_epic,
            }
        )

def main():
    selected_epic = None

    while True:
        browser = Browser(initial_epic=selected_epic)
        choice = browser.run()

        if not isinstance(choice, dict):
            break

        selected_epic = choice.get("epic")
        task_id = choice.get("task")

        if not task_id:
            continue

        result = subprocess.run(
            [
                sys.executable,
                str(ROOT / "scripts/agent-ui.py"),
                "--task",
                task_id,
                "--from-browser",
            ],
            cwd=ROOT,
        )

        # Esc in dashboard returns 10.
        # Q returns 0 and exits the whole application.
        if result.returncode == 10:
            continue

        break

if __name__ == "__main__":
    main()
