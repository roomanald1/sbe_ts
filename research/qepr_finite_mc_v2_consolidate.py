"""Consolidate validated finite-budget v2 calibration artifacts by phase.

This is a descriptive, hash-bound snapshot. It does not select a method or
open the historical strategy-inference gate.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import tempfile
from collections import Counter, defaultdict
from pathlib import Path

from qepr_finite_mc_v2_coordinator import BASE


def sha(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def classify_formal_gate(status_counts: Counter, missing: list[str], total_cells: int) -> str:
    if "size_failure" in status_counts:
        return "BLOCKED_SIZE_FAILURE"
    if missing:
        return "PENDING_INCOMPLETE_FORMAL_NULL"
    if "inconclusive_at_outer_cap" in status_counts:
        return "INCONCLUSIVE_NO_CALIBRATION_PASS"
    if status_counts.get("size_controlled", 0) == total_cells:
        return "PASS_TESTED_NULL_CELLS_ONLY"
    return "INCONCLUSIVE_NO_CALIBRATION_PASS"


def consolidate(base: Path = BASE) -> dict:
    phases = {}
    loaded = {}
    for phase in ("pilot-null", "formal-null", "power"):
        root = base / phase
        manifest_path = root / "run_manifest.json"
        receipt_path = root / "validation-receipt.json"
        status_path = root / "status.json"
        if not all(p.exists() for p in (manifest_path, receipt_path, status_path)):
            raise FileNotFoundError(f"missing {phase} manifest, validation receipt, or status")
        manifest, receipt, status = (json.loads(p.read_text()) for p in (manifest_path, receipt_path, status_path))
        if (receipt.get("run_fingerprint") != manifest.get("run_fingerprint")
                or receipt.get("manifest_sha256") != sha(manifest_path)
                or receipt.get("phase") != phase):
            raise ValueError(f"{phase} receipt does not bind to its current run manifest")
        if receipt.get("coordinator_status", {}).get("failed") != status.get("failed"):
            raise ValueError(f"{phase} validation/status failure counts disagree")
        checked = receipt["results"]
        if len(checked) != receipt.get("checked_results"):
            raise ValueError(f"{phase} checked-result count does not reconcile")
        loaded[phase] = (manifest, receipt, status)

    formal_manifest, formal_receipt, formal_status = loaded["formal-null"]
    formal_results = formal_receipt["results"]
    formal_by_key = {x["key"]: x for x in formal_results}
    cell_statuses = Counter(x["status"] for x in formal_results)
    missing = formal_receipt["missing_or_incomplete_tasks"]
    gate = classify_formal_gate(cell_statuses, missing, len(formal_manifest["tasks"]))

    formal_cells = []
    for task in formal_manifest["tasks"]:
        result = formal_by_key.get(task["key"])
        formal_cells.append({
            "task": task["key"], "cell": task["cell"],
            "status": result["status"] if result else "not_complete",
            "replicates": result["replicates"] if result else 0,
            "rejection_rate": result["rejection_rate"] if result else None,
            "rejection_rate_wilson95": result.get("rejection_rate_wilson95") if result else None,
            "inconclusive_rate": result["inconclusive_rate"] if result else None,
            "inconclusive_rate_wilson95": result.get("inconclusive_rate_wilson95") if result else None,
            "outer_size_state": result["outer_size_state"] if result else None,
        })

    power_manifest, power_receipt, _ = loaded["power"]
    power_results = power_receipt["results"]
    power_group = defaultdict(list)
    for item in power_results:
        task = next(t for t in power_manifest["tasks"] if t["key"] == item["key"])
        key = f"cell={task['cell']}|K={task['positive_candidates']}"
        power_group[key].append({
            "shift_innovation_sd": task["shift_sd"], "replicates": item["replicates"],
            "rejection_rate": item["rejection_rate"],
            "rejection_rate_wilson95": item.get("rejection_rate_wilson95"),
            "inconclusive_rate": item["inconclusive_rate"],
            "inconclusive_rate_wilson95": item.get("inconclusive_rate_wilson95"),
        })
    for rows in power_group.values():
        rows.sort(key=lambda r: r["shift_innovation_sd"])

    phases["pilot-null"] = {
        "checked_results": loaded["pilot-null"][1]["checked_results"],
        "replicates_checked": loaded["pilot-null"][1]["replicates_checked"],
        "incomplete_tasks": loaded["pilot-null"][1]["missing_or_incomplete_tasks"],
        "classification": "diagnostic only; not formal acceptance",
        "receipt_sha256": sha(base / "pilot-null" / "validation-receipt.json"),
    }
    phases["formal-null"] = {
        "gate": gate, "checked_results": formal_receipt["checked_results"],
        "total_cells": len(formal_manifest["tasks"]),
        "replicates_checked": formal_receipt["replicates_checked"],
        "missing_tasks": missing, "cell_status_counts": dict(cell_statuses),
        "cells": formal_cells,
        "classification": "finite-procedure calibration only; failure or inconclusive status keeps historical inference closed",
        "receipt_sha256": sha(base / "formal-null" / "validation-receipt.json"),
    }
    phases["power"] = {
        "checked_results": power_receipt["checked_results"],
        "total_cells": len(power_manifest["tasks"]),
        "replicates_checked": power_receipt["replicates_checked"],
        "missing_tasks": power_receipt["missing_or_incomplete_tasks"],
        "groups": dict(sorted(power_group.items())),
        "classification": "synthetic pointwise power diagnostics only; not method-selection evidence",
        "receipt_sha256": sha(base / "power" / "validation-receipt.json"),
    }
    report = {
        "schema": "qepr-finite-mc-v2-consolidated-snapshot-v1",
        "classification": "validated finite-budget calibration snapshot; no historical strategy inference",
        "formal_inference_gate": gate,
        "phases": phases,
        "limitations": [
            "Only complete cells in the receipts are summarized; queued and active tasks remain pending.",
            "Pilot and power cells are descriptive; only independent formal-null cells count toward calibration.",
            "A size failure or inconclusive null cell prevents calibration acceptance; no pooling across cells.",
            "Synthetic calibration does not resolve ragged-panel full-family inference or V13 search-family exposure.",
        ],
    }
    out = base / "consolidated-snapshot-v1.json"
    fd, temp_name = tempfile.mkstemp(prefix=".consolidated-snapshot-", suffix=".tmp", dir=base)
    with os.fdopen(fd, "w") as stream:
        json.dump(report, stream, sort_keys=True, separators=(",", ":"))
        stream.write("\n")
        stream.flush()
        os.fsync(stream.fileno())
    os.replace(temp_name, out)
    report["report_sha256"] = sha(out)
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", type=Path, default=BASE)
    args = parser.parse_args()
    print(json.dumps(consolidate(args.base), sort_keys=True), flush=True)
