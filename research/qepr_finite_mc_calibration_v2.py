"""Finite-budget WRC robust-block IUT calibration worker v2.

The worker evaluates only synthetic, predeclared calibration DGPs. It is not
connected to historical QEPR strategy returns. Every result is versioned apart
from the unbounded frozen v1 experiment.
"""
from __future__ import annotations

import fcntl
import argparse
import hashlib
import json
import math
import os
import time
from pathlib import Path

import numpy as np

from qepr_stationary_bootstrap_v2 import (
    METHOD_ID,
    component_mc_state,
    iut_decision,
    stationary_bootstrap_exceedances,
)


SCENARIO_SPEC = Path("/home/ronnie/qepr/agent2-validation/v1/research-infra/stats/wrc-robust-block-iut-v1.json")
METHODOLOGY_SPEC = Path(__file__).with_name("qepr_finite_mc_v2_methodology.json")
SCENARIO_SHA256 = "f3529b00a19d86e17d0400e844b8ed4ea9df37d4cd8f1cce174d227fd61d426d"
BLOCKS = (7, 14, 30)
INITIAL_DRAWS = 10_000
MAX_DRAWS_PER_BLOCK = 1_000_000
LOOKS = (10_000, 20_000, 40_000, 80_000, 160_000, 320_000, 640_000, 1_000_000)
ALPHA = 0.05
HOLDOUT_CELLS = 10
OUTER_LOOKS = (500, 1_000, 2_000, 4_000, 8_000, 10_000)
SEED_NAMESPACE = "qepr-wrc-finite-budget-v2-independent-dgp"


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def stable_seed(*parts: object) -> int:
    payload = "|".join(str(part) for part in parts).encode("utf-8")
    return int.from_bytes(hashlib.sha256(payload).digest()[:8], "big")


def atomic_json(path: Path, value: dict) -> None:
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_text(json.dumps(value, sort_keys=True, separators=(",", ":")))
    os.replace(tmp, path)


def scenario_data(scenario: dict, replicate: int, namespace: str = SEED_NAMESPACE) -> tuple[np.ndarray, np.ndarray]:
    """Generate the frozen null DGP with independent v2 seed derivation."""
    rng = np.random.default_rng(stable_seed(namespace, "data", scenario["id"], replicate))
    n, m = int(scenario["n"]), int(scenario["m"])
    rho, phi = float(scenario["cross_rho"]), float(scenario["phi"])
    common = rng.normal(size=(n, 1))
    eps = rng.normal(size=(n, m))
    innov = math.sqrt(rho) * common + math.sqrt(1.0 - rho) * eps
    x = innov.copy()
    if phi:
        scale = math.sqrt(1.0 - phi * phi)
        for t in range(1, n):
            x[t] = phi * x[t - 1] + scale * innov[t]
    if scenario["heteroskedastic"]:
        t = np.arange(n)
        volatility = np.where(t % 180 < 90, 0.55, 1.65) * (0.85 + 0.3 * np.sin(t * 2.0 * np.pi / 365.0))
        x *= volatility[:, None]
    activity = np.ones((n, m), dtype=np.bool_)
    kind = scenario["activity"]
    if kind == "common_15pct_active":
        activity = np.broadcast_to((rng.random((n, 1)) < 0.15), (n, m)).copy()
    elif kind == "candidate_specific_15pct_active":
        activity = rng.random((n, m)) < 0.15
    elif kind != "dense":
        raise ValueError(f"unknown activity specification: {kind}")
    x *= activity
    return x, activity


def apply_mean_shift(x: np.ndarray, active: np.ndarray, scenario: dict,
                     positive_candidates: int, shift_sd: float) -> np.ndarray:
    """Apply the frozen power-design alternative to the first K candidates."""
    shifted = x.copy()
    if shift_sd == 0.0:
        return shifted
    n = x.shape[0]
    scale = np.ones(n, dtype=np.float64)
    if scenario["heteroskedastic"]:
        t = np.arange(n)
        scale = np.where(t % 180 < 90, 0.55, 1.65) * (0.85 + 0.3 * np.sin(t * 2.0 * np.pi / 365.0))
    k = min(positive_candidates, x.shape[1])
    shifted[:, :k] += shift_sd * scale[:, None] * active[:, :k]
    return shifted


def _one_block(x: np.ndarray, scenario_id: str, replicate: int, block: int,
               namespace: str) -> dict:
    cumulative_exceedances = 0
    previous_draws = 0
    looks = []
    for look_index, target in enumerate(LOOKS, start=1):
        increment = target - previous_draws
        seed = stable_seed(namespace, "bootstrap", scenario_id, replicate, block, look_index)
        new_exceedances, observed = stationary_bootstrap_exceedances(
            x, increment, block, seed, batch_size=4096
        )
        cumulative_exceedances += new_exceedances
        state = component_mc_state(cumulative_exceedances, target, look_index,
                                   block_family_size=len(BLOCKS), alpha=ALPHA)
        state["new_exceedances"] = new_exceedances
        state["observed_statistic"] = observed
        looks.append(state)
        previous_draws = target
        if state["decision"] != "unresolved":
            break
    final = dict(looks[-1])
    final["decision"] = final["decision"] if final["decision"] != "unresolved" else "unresolved_at_cap"
    final["looks"] = looks
    final["plus_one_p_diagnostic"] = (cumulative_exceedances + 1) / (previous_draws + 1)
    return final


def run_iut_replicate(x: np.ndarray, scenario_id: str, replicate: int,
                      namespace: str = SEED_NAMESPACE) -> dict:
    block_results = {}
    block_details = {}
    for block in BLOCKS:
        result = _one_block(x, scenario_id, replicate, block, namespace)
        decision = "unresolved" if result["decision"] == "unresolved_at_cap" else result["decision"]
        block_results[str(block)] = decision
        block_details[str(block)] = {
            key: result[key] for key in
            ("draws", "exceedances", "tail_k_over_b", "plus_one_p_diagnostic",
             "mc_interval", "look_index", "decision")
        }
        if result["decision"] == "above_alpha":
            # IUT rejection is already impossible; later components need not run.
            for later in BLOCKS[BLOCKS.index(block) + 1:]:
                block_results[str(later)] = "not_evaluated_after_definite_non_reject"
            break
    evaluated = [v for v in block_results.values() if v in {"below_alpha", "above_alpha", "unresolved"}]
    if "above_alpha" in evaluated:
        outcome = "non_reject"
    elif len(evaluated) == len(BLOCKS) and all(v == "below_alpha" for v in evaluated):
        outcome = "reject"
    else:
        outcome = "inconclusive"
    return {"replicate": replicate, "outcome": outcome,
            "component_decisions": block_results,
            "component_details": block_details,
            "draws_used": sum(detail["draws"] for detail in block_details.values())}


def outer_size_state(rejections: int, replicates: int, look_index: int,
                     alpha: float = ALPHA, cell_family_size: int = HOLDOUT_CELLS) -> dict:
    """Anytime one-sided Hoeffding bounds, spent across cells and looks."""
    if replicates <= 0 or not (0 <= rejections <= replicates):
        raise ValueError("invalid outer rejection count")
    delta = 0.05 / (cell_family_size * look_index * (look_index + 1))
    rate = rejections / replicates
    radius = math.sqrt(math.log(2.0 / delta) / (2.0 * replicates))
    lower, upper = max(0.0, rate - radius), min(1.0, rate + radius)
    if upper <= alpha:
        status = "size_controlled"
    elif lower > alpha:
        status = "size_failure"
    else:
        status = "inconclusive"
    return {"rejections": rejections, "replicates": replicates,
            "rejection_rate": rate, "one_sided_simultaneous_interval": [lower, upper],
            "status": status, "look_index": look_index, "delta": delta}


def wilson_interval(successes: int, trials: int, z: float = 1.959963984540054) -> list[float]:
    if trials <= 0 or not (0 <= successes <= trials):
        raise ValueError("invalid binomial count")
    p = successes / trials
    den = 1.0 + z * z / trials
    center = (p + z * z / (2.0 * trials)) / den
    half = z * math.sqrt(p * (1.0 - p) / trials + z * z / (4.0 * trials * trials)) / den
    return [max(0.0, center - half), min(1.0, center + half)]


def method_fingerprint(namespace: str, alternative: dict, methodology_sha: str,
                       scenario_hash: str, source_sha: str, kernel_sha: str) -> str:
    protocol = {
        "method_id": METHOD_ID, "alpha": ALPHA, "blocks": BLOCKS,
        "looks": LOOKS, "outer_looks": OUTER_LOOKS,
        "methodology_spec_sha256": methodology_sha,
        "scenario_sha256": SCENARIO_SHA256,
        "seed_namespace": namespace,
        "alternative": alternative,
        "decision": "conditional_tail_K_over_B_plus_one_diagnostic_only",
        "inner_delta": "0.05/(3*j*(j+1))",
        "outer_delta": "0.05/(10*l*(l+1))",
        "inner_rule": "strict tail-K/B CS; plus-one diagnostic only; unresolved at 1M",
        "iut_rule": "reject iff all three below; any above is non-reject; else inconclusive",
        "outer_rule": "two-sided simultaneous CS; stop on size bound; cap 10k inconclusive",
        "power_rule": "pointwise Wilson 95%; descriptive; no minimum-power acceptance gate",
        "source_sha256": source_sha,
        "kernel_sha256": kernel_sha,
        "scenario_instance_sha256": scenario_hash,
    }
    return hashlib.sha256(json.dumps(protocol, sort_keys=True,
                                     separators=(",", ":")).encode()).hexdigest()


def validate_cap_schedule() -> None:
    if LOOKS[0] != INITIAL_DRAWS or LOOKS[-1] != MAX_DRAWS_PER_BLOCK:
        raise ValueError("frozen v2 look schedule must start at 10k and end at the approved 1M cap")
    if any(a >= b for a, b in zip(LOOKS, LOOKS[1:])):
        raise ValueError("look schedule must be strictly increasing")
    if sha256_file(SCENARIO_SPEC) != SCENARIO_SHA256:
        raise ValueError("frozen null scenario specification hash mismatch")
    protocol = json.loads(METHODOLOGY_SPEC.read_text())
    if (protocol.get("method_id") != "qepr-wrc-finite-budget-v2"
            or protocol.get("estimand") != "conditional stationary-bootstrap tail probability q=K/B for the WRC max statistic"
            or protocol.get("reported_diagnostic") != "plus_one=(K+1)/(B+1), never used for v2 decision"
            or protocol.get("inner_mc", {}).get("draw_looks_per_block_per_replicate") != list(LOOKS)
            or protocol.get("outer_null_calibration", {}).get("sequential_looks") != list(OUTER_LOOKS)):
        raise ValueError("methodology JSON and executable schedule are incompatible")


def run_cell(cell_index: int, output_dir: Path, outer_limit: int = 500,
             namespace: str = "qepr-wrc-finite-budget-v2-diagnostic",
             positive_candidates: int = 0, shift_sd: float = 0.0) -> dict:
    """Run one independent null cell with exclusive lock and atomic checkpoints."""
    validate_cap_schedule()
    if not 0 <= cell_index < HOLDOUT_CELLS:
        raise ValueError("cell index outside frozen holdout family")
    if outer_limit not in OUTER_LOOKS:
        raise ValueError("outer limit must be one of the predeclared outer looks")
    spec = json.loads(SCENARIO_SPEC.read_text())
    scenario = spec["calibration"]["holdout_null_cells"][cell_index]
    if positive_candidates < 0 or positive_candidates > int(scenario["m"]):
        raise ValueError("positive candidate count is outside this scenario family")
    if shift_sd < 0.0:
        raise ValueError("shift must be nonnegative")
    alternative = {"positive_candidates": positive_candidates, "shift_innovation_sd": shift_sd}
    task_name = scenario["id"]
    if positive_candidates or shift_sd:
        task_name += f"-k{positive_candidates}-shift{shift_sd:g}"
    output_dir.mkdir(parents=True, exist_ok=True)
    name = task_name
    cp = output_dir / f"{name}.checkpoint.json"
    result_path = output_dir / f"{name}.result.json"
    lock_path = output_dir / f"{name}.lock"
    with lock_path.open("a+") as lock:
        try:
            fcntl.flock(lock.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as exc:
            raise RuntimeError(f"cell already owned: {name}") from exc
        if sha256_file(SCENARIO_SPEC) != SCENARIO_SHA256:
            raise RuntimeError("frozen null scenario specification hash mismatch")
        methodology_sha = sha256_file(METHODOLOGY_SPEC)
        source_sha = sha256_file(Path(__file__))
        kernel_path = Path(__file__).with_name("qepr_stationary_bootstrap_v2.py")
        kernel_sha = sha256_file(kernel_path)
        scenario_hash = hashlib.sha256(json.dumps({"scenario": scenario, "alternative": alternative},
                                                   sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        method_sha = method_fingerprint(namespace, alternative, methodology_sha,
                                        scenario_hash, source_sha, kernel_sha)
        rows = []
        terminal_checkpoint = False
        if cp.exists():
            old = json.loads(cp.read_text())
            expected = {"method_sha256": method_sha, "source_sha256": source_sha,
                        "kernel_sha256": kernel_sha, "scenario_sha256": scenario_hash,
                        "namespace": namespace}
            for key, value in expected.items():
                if old.get(key) != value:
                    raise RuntimeError(f"resume fingerprint mismatch for {key}")
            if old.get("status") != "running" and result_path.exists():
                return json.loads(result_path.read_text())
            rows = old.get("rows", [])
            terminal_checkpoint = (old.get("outer_state") or {}).get("status") in {"size_controlled", "size_failure"}
        target = len(rows) if terminal_checkpoint else outer_limit
        if len(rows) > target:
            raise RuntimeError("checkpoint contains more rows than requested outer look")
        started = time.time()
        power_mode = positive_candidates > 0 or shift_sd > 0.0
        for rep in range(len(rows), target):
            x, active = scenario_data(scenario, rep, namespace)
            x = apply_mean_shift(x, active, scenario, positive_candidates, shift_sd)
            # The bootstrap seed uses the base scenario ID, so alternatives at
            # a given replicate share exactly the same calendar draws.
            row = run_iut_replicate(x, scenario["id"], rep, namespace)
            rows.append(row)
            if len(rows) % 25 == 0 or len(rows) in OUTER_LOOKS or len(rows) == target:
                at_outer_look = len(rows) in OUTER_LOOKS and not power_mode
                look_index = next((i for i, v in enumerate(OUTER_LOOKS, 1) if v == len(rows)),
                                  max(1, math.ceil(math.log2(max(len(rows), OUTER_LOOKS[0]) / OUTER_LOOKS[0])) + 1))
                rejects = sum(r["outcome"] == "reject" for r in rows)
                state = outer_size_state(rejects, len(rows), look_index) if at_outer_look else None
                counts = {k: sum(r["outcome"] == k for r in rows)
                          for k in ("reject", "non_reject", "inconclusive")}
                atomic_json(cp, {
                    "schema": "qepr-wrc-finite-budget-v2-checkpoint",
                    "scenario": scenario, "method_sha256": method_sha,
                    "methodology_spec_sha256": methodology_sha,
                    "source_sha256": source_sha, "kernel_sha256": kernel_sha,
                    "scenario_sha256": scenario_hash, "namespace": namespace,
                    "rows": rows, "counts": counts, "outer_state": state,
                    "status": "running", "pid": os.getpid(),
                    "updated_unix": time.time(),
                })
                if at_outer_look and state["status"] in {"size_controlled", "size_failure"}:
                    break
        rejects = sum(r["outcome"] == "reject" for r in rows)
        inconclusive = sum(r["outcome"] == "inconclusive" for r in rows)
        look_index = next((i for i, v in enumerate(OUTER_LOOKS, 1) if v == len(rows)),
                          max(1, math.ceil(math.log2(len(rows) / OUTER_LOOKS[0])) + 1))
        outer = None if power_mode else outer_size_state(rejects, len(rows), look_index)
        formal_namespace = "formal-holdout" in namespace
        if power_mode:
            final_status = "power_diagnostic_only" if len(rows) < OUTER_LOOKS[-1] else "power_estimated"
        elif len(rows) >= OUTER_LOOKS[-1] and outer["status"] == "inconclusive":
            final_status = "inconclusive_at_outer_cap"
        elif outer["status"] in {"size_controlled", "size_failure"} and formal_namespace:
            final_status = outer["status"]
        elif outer["status"] in {"size_controlled", "size_failure"}:
            final_status = "diagnostic_only"
        elif len(rows) < OUTER_LOOKS[-1]:
            final_status = "diagnostic_only"
        else:
            final_status = outer["status"]
        counts = {k: sum(r["outcome"] == k for r in rows)
                  for k in ("reject", "non_reject", "inconclusive")}
        output = {
            "schema": "qepr-wrc-finite-budget-v2-cell-result",
            "status": final_status, "scenario": scenario,
            "alternative": alternative,
            "outer_replicates": len(rows), "outcome_counts": counts,
            "rejection_rate": rejects / len(rows),
            "inconclusive_rate": inconclusive / len(rows),
            "rejection_rate_wilson95": wilson_interval(rejects, len(rows)),
            "inconclusive_rate_wilson95": wilson_interval(inconclusive, len(rows)),
            "outer_size_state": outer,
            "methodology_spec_sha256": methodology_sha,
            "method_sha256": method_sha, "source_sha256": source_sha,
            "kernel_sha256": kernel_sha, "scenario_sha256": scenario_hash,
            "namespace": namespace,
            "elapsed_seconds_this_invocation": time.time() - started,
            "rows": rows,
        }
        atomic_json(result_path, output)
        atomic_json(cp, {**{k: v for k, v in output.items() if k != "rows"},
                         "schema": "qepr-wrc-finite-budget-v2-checkpoint",
                         "rows": rows, "status": final_status,
                         "updated_unix": time.time()})
        return {k: v for k, v in output.items() if k != "rows"}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cell", type=int, required=True)
    parser.add_argument("--outer-limit", type=int, choices=OUTER_LOOKS, default=500)
    parser.add_argument("--namespace", default="qepr-wrc-finite-budget-v2-diagnostic")
    parser.add_argument("--positive-candidates", type=int, default=0)
    parser.add_argument("--shift-sd", type=float, default=0.0)
    parser.add_argument("--output-dir", type=Path, required=True)
    args = parser.parse_args()
    print(json.dumps(run_cell(args.cell, args.output_dir, args.outer_limit,
                              args.namespace, args.positive_candidates,
                              args.shift_sd), sort_keys=True), flush=True)
