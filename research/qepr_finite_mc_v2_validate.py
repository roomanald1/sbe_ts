"""Independent integrity checks for finite-budget v2 calibration artifacts.

This validates stored decisions and summaries; it does not certify the method
or alter any calibration, inference, or stopping rule.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
from pathlib import Path
from typing import Any

from qepr_finite_mc_calibration_v2 import (
    ALPHA, BLOCKS, LOOKS, OUTER_LOOKS, component_mc_state, outer_size_state,
    wilson_interval,
)
from qepr_finite_mc_v2_coordinator import BASE, result_is_compatible, result_path, task_plan


def _same_number(a: Any, b: Any, tol: float = 1e-14) -> bool:
    return isinstance(a, (int, float)) and isinstance(b, (int, float)) and math.isclose(
        float(a), float(b), rel_tol=tol, abs_tol=tol
    )


def validate_rows(result: dict) -> dict:
    rows = result.get("rows")
    if not isinstance(rows, list) or len(rows) != result.get("outer_replicates") or not rows:
        raise ValueError("replicate rows missing or count does not match outer_replicates")
    counts = {name: 0 for name in ("reject", "non_reject", "inconclusive")}
    total_draws = 0
    for index, row in enumerate(rows):
        if row.get("replicate") != index:
            raise ValueError(f"replicate order/key mismatch at row {index}")
        outcome = row.get("outcome")
        if outcome not in counts:
            raise ValueError(f"unknown outcome at replicate {index}")
        counts[outcome] += 1
        decisions = row.get("component_decisions")
        details = row.get("component_details")
        if not isinstance(decisions, dict) or not isinstance(details, dict):
            raise ValueError(f"missing component decisions/details at replicate {index}")
        if set(decisions) - {str(b) for b in BLOCKS}:
            raise ValueError(f"unknown block component at replicate {index}")
        evaluated_states: list[str] = []
        row_draws = 0
        stopped = False
        for block in BLOCKS:
            key = str(block)
            decision = decisions.get(key)
            detail = details.get(key)
            if decision == "not_evaluated_after_definite_non_reject":
                if not stopped or detail is not None:
                    raise ValueError(f"invalid short-circuit marker at replicate {index}")
                continue
            if detail is None or decision not in {"below_alpha", "above_alpha", "unresolved"}:
                raise ValueError(f"missing or invalid evaluated component {key} at replicate {index}")
            draws, k, look = detail.get("draws"), detail.get("exceedances"), detail.get("look_index")
            if not isinstance(draws, int) or draws not in LOOKS or not isinstance(k, int) or not 0 <= k <= draws:
                raise ValueError(f"invalid K/B or draw look for {key} at replicate {index}")
            if not isinstance(look, int) or look < 1 or look > len(LOOKS) or LOOKS[look - 1] != draws:
                raise ValueError(f"draw count does not match look for {key} at replicate {index}")
            expected = component_mc_state(k, draws, look, len(BLOCKS), ALPHA)
            expected_decision = expected["decision"]
            stored_decision = "unresolved_at_cap" if decision == "unresolved" and draws == LOOKS[-1] else decision
            expected_final_decision = (
                "unresolved_at_cap" if expected_decision == "unresolved" and draws == LOOKS[-1]
                else expected_decision
            )
            if stored_decision != expected_final_decision or detail.get("decision") != expected_final_decision:
                raise ValueError(f"decision does not follow stored K/B interval for {key} at replicate {index}")
            for field in ("tail_k_over_b", "plus_one_p_diagnostic"):
                if not _same_number(detail.get(field), expected[field]):
                    raise ValueError(f"{field} mismatch for {key} at replicate {index}")
            if detail.get("mc_interval") != expected["mc_interval"]:
                raise ValueError(f"interval mismatch for {key} at replicate {index}")
            evaluated_states.append(decision)
            row_draws += draws
            if decision == "above_alpha":
                stopped = True
        expected_outcome = (
            "non_reject" if "above_alpha" in evaluated_states else
            "reject" if len(evaluated_states) == len(BLOCKS) and all(s == "below_alpha" for s in evaluated_states) else
            "inconclusive"
        )
        if outcome != expected_outcome or row.get("draws_used") != row_draws:
            raise ValueError(f"IUT outcome/draw total mismatch at replicate {index}")
        total_draws += row_draws

    if result.get("outcome_counts") != counts:
        raise ValueError("outcome counts do not reconcile to replicate rows")
    n = len(rows)
    rejections = counts["reject"]
    inconclusives = counts["inconclusive"]
    if not _same_number(result.get("rejection_rate"), rejections / n):
        raise ValueError("rejection rate does not reconcile")
    if not _same_number(result.get("inconclusive_rate"), inconclusives / n):
        raise ValueError("inconclusive rate does not reconcile")
    if result.get("rejection_rate_wilson95") != wilson_interval(rejections, n):
        raise ValueError("rejection Wilson interval does not reconcile")
    if result.get("inconclusive_rate_wilson95") != wilson_interval(inconclusives, n):
        raise ValueError("inconclusive Wilson interval does not reconcile")
    return {"replicates": n, "outcomes": counts, "bootstrap_draws": total_draws}


def validate_result(result: dict, task: dict, phase: str) -> dict:
    if not result_is_compatible(result, task):
        raise ValueError("result is not bound to the exact task and current frozen v2 inputs")
    row_summary = validate_rows(result)
    is_power = phase == "power"
    state = result.get("outer_size_state")
    if is_power:
        if state is not None or result.get("status") not in {"power_diagnostic_only", "power_estimated"}:
            raise ValueError("power result contains null-inference status or interval")
    else:
        if state is None:
            raise ValueError("null result lacks outer sequential size bound")
        expected_state = outer_size_state(
            result["outcome_counts"]["reject"], result["outer_replicates"], state.get("look_index")
        )
        if state != expected_state:
            raise ValueError("outer sequential size state does not recompute exactly")
        if phase == "formal-null":
            expected_status = (state["status"] if state["status"] in {"size_failure", "size_controlled"}
                               else "inconclusive_at_outer_cap")
            if result.get("status") != expected_status:
                raise ValueError("formal-null status does not follow its outer bound")
        elif result.get("status") not in {"diagnostic_only", "inconclusive_at_outer_cap"}:
            raise ValueError("pilot result has an unexpected inferential status")
    return {**row_summary, "status": result["status"],
            "rejection_rate": result["rejection_rate"],
            "rejection_rate_wilson95": result["rejection_rate_wilson95"],
            "inconclusive_rate": result["inconclusive_rate"],
            "inconclusive_rate_wilson95": result["inconclusive_rate_wilson95"],
            "outer_size_state": state}


def validate_phase(phase: str, root: Path | None = None) -> dict:
    root = root or BASE / phase
    manifest = json.loads((root / "run_manifest.json").read_text())
    status = json.loads((root / "status.json").read_text())
    if manifest.get("phase") != phase or status.get("phase") != phase:
        raise ValueError("phase manifest/status mismatch")
    tasks = task_plan(phase)
    checked, missing, rows = [], [], 0
    for task in tasks:
        path = result_path(root, task)
        if not path.exists():
            missing.append(task["key"])
            continue
        result = json.loads(path.read_text())
        checked.append({"key": task["key"], "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
                        **validate_result(result, task, phase)})
        rows += result["outer_replicates"]
    receipt = {
        "schema": "qepr-finite-mc-v2-validation-receipt",
        "phase": phase,
        "run_fingerprint": manifest["run_fingerprint"],
        "manifest_sha256": hashlib.sha256((root / "run_manifest.json").read_bytes()).hexdigest(),
        "checked_results": len(checked), "missing_or_incomplete_tasks": missing,
        "replicates_checked": rows, "results": checked,
        "coordinator_status": {k: status.get(k) for k in ("completed", "failed", "queued", "elapsed_seconds")},
        "classification": "artifact-integrity-validation-only; no method acceptance or historical inference",
    }
    out = root / "validation-receipt.json"
    tmp = out.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(receipt, sort_keys=True, separators=(",", ":")) + "\n")
    os.replace(tmp, out)
    return receipt


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--phase", choices=("pilot-null", "formal-null", "power"), required=True)
    parser.add_argument("--root", type=Path)
    args = parser.parse_args()
    print(json.dumps(validate_phase(args.phase, args.root), sort_keys=True), flush=True)
