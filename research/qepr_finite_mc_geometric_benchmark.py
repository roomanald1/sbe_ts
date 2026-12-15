#!/usr/bin/env python3
"""Compare experimental v3 geometric kernel with v2 at frozen DGP shapes."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import resource
import time
from pathlib import Path

import numpy as np

from qepr_stationary_bootstrap_geometric_v3 import stationary_bootstrap_exceedances_geometric
from qepr_stationary_bootstrap_v2 import stationary_bootstrap_exceedances


def sha(path: Path) -> str:
    h = hashlib.sha256(path.read_bytes()).hexdigest()
    return h


def run(draws: int, repeats: int) -> dict:
    measurements = []
    root = Path(__file__).parent
    for n, m, rho, phi in ((100, 20, .5, .35), (350, 20, .9, .35),
                           (350, 100, 0., 0.), (1000, 20, .5, .7)):
        rng = np.random.default_rng(20261215 + n + m)
        common = rng.normal(size=(n, 1))
        eps = rng.normal(size=(n, m))
        x = np.sqrt(rho) * common + np.sqrt(1 - rho) * eps
        for t in range(1, n):
            x[t] = phi * x[t - 1] + np.sqrt(1 - phi * phi) * x[t]
        # Compile both implementations before timing.
        stationary_bootstrap_exceedances(x, 8, 14, 13, batch_size=512)
        stationary_bootstrap_exceedances_geometric(x, 8, 14, 13, batch_size=512)
        order = np.random.default_rng(42 + n + m)
        for repeat in range(repeats):
            variants = ["v2-bernoulli", "v3-geometric"]
            order.shuffle(variants)
            for variant in variants:
                seed = 81_000 + repeat
                started = time.perf_counter()
                if variant == "v2-bernoulli":
                    k, observed = stationary_bootstrap_exceedances(x, draws, 14, seed, 4096)
                    fallbacks = None
                else:
                    k, observed, fallbacks = stationary_bootstrap_exceedances_geometric(
                        x, draws, 14, seed, 4096
                    )
                elapsed = time.perf_counter() - started
                measurements.append({"n": n, "m": m, "rho": rho, "phi": phi,
                                     "repeat": repeat, "variant": variant,
                                     "draws": draws, "K": k, "observed": observed,
                                     "fallbacks": fallbacks, "seconds": elapsed,
                                     "draws_per_second": draws / elapsed})
    return {
        "schema": "qepr-finite-mc-geometric-benchmark-v1",
        "classification": "diagnostic kernel benchmark; no method or inference acceptance",
        "draws_per_case": draws, "repeats": repeats, "mean_block_days": 14,
        "batch_size": 4096, "platform": platform.platform(), "numpy": np.__version__,
        "numba": __import__("numba").__version__,
        "thread_limits": {k: os.environ.get(k) for k in
                          ("OMP_NUM_THREADS", "OPENBLAS_NUM_THREADS", "MKL_NUM_THREADS", "NUMBA_NUM_THREADS")},
        "source_sha256": {
            "v2": sha(root / "qepr_stationary_bootstrap_v2.py"),
            "v3": sha(root / "qepr_stationary_bootstrap_geometric_v3.py"),
        },
        "peak_rss_kib": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss,
        "measurements": measurements,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--draws", type=int, default=8192)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    result = run(args.draws, args.repeats)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    temp = args.output.with_suffix(args.output.suffix + ".tmp")
    temp.write_text(json.dumps(result, sort_keys=True, indent=2) + "\n")
    os.replace(temp, args.output)
    print(json.dumps({"output": str(args.output), "rows": len(result["measurements"]),
                      "peak_rss_kib": result["peak_rss_kib"]}, sort_keys=True))
