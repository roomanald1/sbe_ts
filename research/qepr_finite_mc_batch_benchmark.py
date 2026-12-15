#!/usr/bin/env python3
"""Reproducible single-thread batch-size benchmark for the v2 WRC kernel.

This is diagnostic only: it does not modify the frozen methodology, workers,
seeds, checkpoints, or active run configuration.
"""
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

from qepr_stationary_bootstrap_v2 import stationary_bootstrap_exceedances


def sha(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def run(draws: int = 8192, repeats: int = 3) -> dict:
    rng = np.random.default_rng(20261215)
    n, m = 350, 100
    common = rng.normal(size=(n, 1))
    x = 0.7 * common + np.sqrt(1 - 0.7**2) * rng.normal(size=(n, m))
    x[::2] *= 0.55
    rows = []
    # One warm-up compiles the exact production kernel in this process.
    stationary_bootstrap_exceedances(x, 8, 14, 314159, batch_size=512)
    order_rng = np.random.default_rng(31415)
    for repeat in range(repeats):
        batches = np.asarray((512, 1024, 2048, 4096, 8192))
        order_rng.shuffle(batches)
        for batch in batches.tolist():
            seed = 271828 + repeat
            t0 = time.perf_counter()
            k, observed = stationary_bootstrap_exceedances(
                x, draws, 14, seed, batch_size=batch
            )
            elapsed = time.perf_counter() - t0
            rows.append({"repeat": repeat, "batch_size": batch, "draws": draws,
                         "K": k, "observed_statistic": observed, "seconds": elapsed,
                         "draws_per_second": draws / elapsed})
    kernel = Path(__file__).with_name("qepr_stationary_bootstrap_v2.py")
    return {
        "schema": "qepr-finite-mc-v2-batch-benchmark-v1",
        "classification": "single-process kernel microbenchmark; no method acceptance",
        "seed": 20261215, "bootstrap_seed_rule": "271828 + repeat index",
        "repeats": repeats,
        "n": n, "candidate_count": m, "mean_block_days": 14,
        "platform": platform.platform(), "numpy": np.__version__,
        "numba": __import__("numba").__version__,
        "kernel_sha256": sha(kernel),
        "thread_limits": {k: os.environ.get(k) for k in
                          ("OMP_NUM_THREADS", "OPENBLAS_NUM_THREADS", "MKL_NUM_THREADS", "NUMBA_NUM_THREADS")},
        "peak_rss_kib": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss,
        "measurements": rows,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--draws", type=int, default=8192)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    result = run(args.draws, args.repeats)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    tmp = args.output.with_suffix(args.output.suffix + ".tmp")
    tmp.write_text(json.dumps(result, sort_keys=True, indent=2) + "\n")
    os.replace(tmp, args.output)
    print(json.dumps({"output": str(args.output), "measurements": result["measurements"],
                      "peak_rss_kib": result["peak_rss_kib"]}, sort_keys=True))
