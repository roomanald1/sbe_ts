import re
import json
import time
import subprocess
from pathlib import Path
from datetime import datetime

SOURCE = Path(
    "src/rust/insights/src/signal_engine/"
    "store/signal_store_audit.rs"
)

OUT = Path("/mnt/c/Users/ronni/Downloads") / (
    "sbe-audit-query-plans-v2-" +
    datetime.now().strftime("%Y%m%d-%H%M%S") +
    ".json"
)

source = SOURCE.read_text()
now = int(time.time() * 1000)
day = now - 86400000

# Exclude the test module.
production = re.split(
    r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]",
    source, maxsplit=1
)[0]

functions = list(re.finditer(
    r"\bfn\s+(\w+)", production
))

queries = []
seen = set()

for match in re.finditer(
    r'"(SELECT\s+[^"]+)"',
    production, re.I | re.S
):
    sql = " ".join(match.group(1).split())

    if "auto_trader_audit" not in sql:
        continue

    if sql in seen or "{" in sql:
        continue

    seen.add(sql)

    preceding = [
        f for f in functions
        if f.start() < match.start()
    ]

    function = (
        preceding[-1].group(1)
        if preceding else "unknown"
    )

    count = max(
        [int(n) for n in re.findall(
            r"\?(\d+)", sql
        )] or [0]
    )

    if count == 0:
        count = sql.count("?")

    params = [None] * count

    for pattern, value in [
        (r"stage\s*=\s*\?(\d+)", "entry"),
        (r"timestamp\s*>=\s*\?(\d+)", day),
        (r"rowid\s*<\s*\?(\d+)", 1000000),
        (r"LIMIT\s+\?(\d+)", 100),
        (r"decision_id\s*=\s*\?(\d+)", "diagnostic"),
    ]:
        for n in re.findall(pattern, sql, re.I):
            params[int(n)-1] = value

    queries.append({
        "function": function,
        "line": source.count("\n", 0, match.start()) + 1,
        "sql": sql,
        "params": params
    })

backend = r'''
import sqlite3
import json
import sys

queries = json.load(sys.stdin)

db = sqlite3.connect(
    "file:/data/auto_trader_audit.sqlite?mode=ro",
    uri=True,
    timeout=1
)

db.execute("PRAGMA query_only=ON")

report = {
    "sqlite_version": sqlite3.sqlite_version,
    "schema": list(db.execute(
        "SELECT name, sql FROM sqlite_master "
        "WHERE type IN ('table','index')"
    )),
    "queries": []
}

for q in queries:
    variants = [("representative", q["params"])]

    optional = [
        int(n)-1 for n in __import__("re").findall(
            r"\?(\d+)\s+IS\s+NULL", q["sql"], 
            __import__("re").I
        )
    ]

    if optional:
        params = q["params"].copy()
        for n in optional:
            params[n] = None
        variants.append(("optional_null", params))

    for label, params in variants:
        result = dict(q)
        result["variant"] = label
        result["params"] = params

        try:
            rows = list(db.execute(
                "EXPLAIN QUERY PLAN " + q["sql"],
                params
            ))

            result["plan"] = rows
            text = " ".join(str(r[3]) for r in rows)

            result["warnings"] = [
                flag for flag, term in [
                    ("SCAN", "SCAN "),
                    ("TEMP_SORT", "USE TEMP B-TREE")
                ] if term in text
            ]

        except sqlite3.Error as e:
            result["error"] = str(e)
            result["warnings"] = ["UNKNOWN"]

        report["queries"].append(result)

print(json.dumps(report))
'''

print("Extracted", len(queries), "production queries")
print("Running read-only query plans...", flush=True)

r = subprocess.run(
    [
        "docker", "run", "--rm", "-i",
        "--network", "none",
        "--memory", "128m",
        "--cpus", "0.25",
        "--volumes-from", "sbe-system-insights-1:ro",
        "python:3.12-slim",
        "python", "-c", backend
    ],
    input=json.dumps(queries),
    capture_output=True,
    text=True,
    timeout=60
)

if r.returncode:
    report = {
        "status": "BLOCKED",
        "error": r.stderr,
        "output": r.stdout
    }
else:
    report = json.loads(r.stdout)

    names = sorted({
        q["function"] for q in queries
        if q["function"] != "unknown"
    })

    calls = subprocess.run(
        [
            "rg", "-n", "|".join(names),
            "src/rust/insights/src",
            "--glob", "*.rs"
        ],
        capture_output=True,
        text=True,
        timeout=15
    )

    report["source_call_sites"] = calls.stdout

    for q in report["queries"]:
        print(
            q["function"],
            q["line"],
            q["variant"],
            ",".join(q["warnings"]) or "NO_FLAGS"
        )

        for row in q.get("plan", []):
            print("  ", row[3])

        if "error" in q:
            print("  ERROR:", q["error"])

    report["status"] = (
        "PARTIAL" if any(
            "error" in q for q in report["queries"]
        ) else "COLLECTED"
    )

OUT.write_text(json.dumps(report, indent=2))
print("\nReport:", OUT)
