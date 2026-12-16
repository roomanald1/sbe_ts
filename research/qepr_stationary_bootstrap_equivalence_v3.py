#!/usr/bin/env python3
"""Independent Monte Carlo comparison of v2 and geometric v3 path laws."""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import time
from pathlib import Path

import numpy as np

from qepr_finite_mc_calibration_v2 import SCENARIO_SPEC, scenario_data, stable_seed
from qepr_stationary_bootstrap_geometric_v3 import stationary_bootstrap_exceedances_geometric
from qepr_stationary_bootstrap_v2 import stationary_bootstrap_exceedances


def sha(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def run(draws: int) -> dict:
    spec = json.loads(SCENARIO_SPEC.read_text())
    cells = spec["calibration"]["holdout_null_cells"]
    selected = ["iid-n350-m20", "ar-cross-n350-m20", "candidate-sparse-hetero-n1000-m20"]
    by_id = {x["id"]: x for x in cells}
    data_namespace = "qepr-geometric-v3-kernel-equivalence-independent-20261215"
    rows = []
    for name in selected:
        cell = by_id[name]
        x, _ = scenario_data(cell, 987654321, namespace=data_namespace)
        for block in (7, 14, 30):
            for method in ("v2-bernoulli", "v3-geometric"):
                seed = stable_seed(data_namespace, "bootstrap", name, block, method)
                t0 = time.perf_counter()
                if method == "v2-bernoulli":
                    k, observed = stationary_bootstrap_exceedances(x, draws, block, seed, 4096)
                    fallbacks = None
                else:
                    k, observed, fallbacks = stationary_bootstrap_exceedances_geometric(
                        x, draws, block, seed, 4096
                    )
                elapsed = time.perf_counter() - t0
                rows.append({"scenario": name, "mean_block_days": block, "method": method,
                             "draws": draws, "K": k, "K_over_B": k / draws,
                             "plus_one_diagnostic": (k + 1) / (draws + 1),
                             "observed_statistic": observed, "fallbacks": fallbacks,
                             "seconds": elapsed, "draws_per_second": draws / elapsed})
    comparisons = []
    index = {(x["scenario"], x["mean_block_days"], x["method"]): x for x in rows}
    for name in selected:
        for block in (7, 14, 30):
            a = index[(name, block, "v2-bernoulli")]
            b = index[(name, block, "v3-geometric")]
            delta = b["K_over_B"] - a["K_over_B"]
            se = math.sqrt(a["K_over_B"] * (1 - a["K_over_B"]) / draws
                           + b["K_over_B"] * (1 - b["K_over_B"]) / draws)
            comparisons.append({"scenario": name, "mean_block_days": block,
                                "delta_v3_minus_v2": delta, "independent_mc_se": se,
                                "normal_95_interval": [delta - 1.96 * se, delta + 1.96 * se],
                                "z": delta / se if se else 0.0})
    root = Path(__file__).parent
    return {
        "schema": "qepr-stationary-bootstrap-kernel-equivalence-v1",
        "classification": "distributional implementation validation only; not statistical calibration or inference",
        "path_law": "independent uniform circular starts and Geometric(1/L) segment lengths, truncated at n; equals Bernoulli restart stationary bootstrap",
        "data_namespace": data_namespace, "scenario_spec_sha256": sha(SCENARIO_SPEC),
        "draws_per_method_scenario_block": draws, "blocks_mean_days": [7, 14, 30],
        "v2_kernel_sha256": sha(root / "qepr_stationary_bootstrap_v2.py"),
        "v3_kernel_sha256": sha(root / "qepr_stationary_bootstrap_geometric_v3.py"),
        "measurements": rows, "comparisons": comparisons,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--draws", type=int, default=250_000)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    out = run(args.draws)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    tmp = args.output.with_suffix(args.output.suffix + ".tmp")
    tmp.write_text(json.dumps(out, sort_keys=True, indent=2) + "\n")
    os.replace(tmp, args.output)
    print(json.dumps({"output": str(args.output), "measurements": len(out["measurements"]),
                      "comparisons": len(out["comparisons"])}, sort_keys=True))
