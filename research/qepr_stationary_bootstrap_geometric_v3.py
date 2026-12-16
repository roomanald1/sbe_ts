"""Experimental geometric-segment stationary bootstrap (separate method v3).

Each segment length is Geometric(1/L), truncated only at the finite path end;
segment starts are iid uniform on the circular sample. This is distribution-
equivalent to the Bernoulli-restart stationary bootstrap, but uses a distinct
SplitMix64 seed stream and is not a v2 checkpoint-resume implementation.
"""
from __future__ import annotations

import math

import numpy as np
from numba import njit

from qepr_stationary_bootstrap_v2 import statistic_error_guard


METHOD_ID = "qepr-stationary-bootstrap-geometric-v3-experimental"


@njit
def _next_u64(state: np.uint64) -> tuple[np.uint64, np.uint64]:
    state = state + np.uint64(0x9E3779B97F4A7C15)
    z = state
    z = (z ^ (z >> np.uint64(30))) * np.uint64(0xBF58476D1CE4E5B9)
    z = (z ^ (z >> np.uint64(27))) * np.uint64(0x94D049BB133111EB)
    z = z ^ (z >> np.uint64(31))
    return state, z


@njit
def _uniform_index(state: np.uint64, n: int) -> tuple[np.uint64, int]:
    n64 = np.uint64(n)
    threshold = (np.uint64(0) - n64) % n64
    state, value = _next_u64(state)
    while value < threshold:
        state, value = _next_u64(state)
    return state, int(value % n64)


@njit
def _uniform01(state: np.uint64) -> tuple[np.uint64, float]:
    state, value = _next_u64(state)
    return state, float(value >> np.uint64(11)) * (1.0 / 9007199254740992.0)


@njit(cache=False)
def _segment_stats(prefix: np.ndarray, mu: np.ndarray, draws: int,
                   mean_block: int, seed: np.uint64) -> tuple[np.ndarray, np.ndarray]:
    n = prefix.shape[0] - 1
    m = prefix.shape[1]
    stats = np.empty(draws, dtype=np.float64)
    paths = np.empty((draws, n), dtype=np.int32)
    log_continue = math.log1p(-1.0 / mean_block)
    root_n = math.sqrt(n)
    state = seed
    for d in range(draws):
        totals = np.zeros(m, dtype=np.float64)
        pos = 0
        while pos < n:
            state, start = _uniform_index(state, n)
            state, u = _uniform01(state)
            length = int(math.floor(math.log1p(-u) / log_continue)) + 1
            remaining = n - pos
            if length > remaining:
                length = remaining
            for j in range(length):
                paths[d, pos + j] = (start + j) % n
            end = start + length
            for j in range(m):
                if end <= n:
                    totals[j] += prefix[end, j] - prefix[start, j]
                else:
                    totals[j] += prefix[n, j] - prefix[start, j] + prefix[end - n, j]
            pos += length
        max_centered_mean = -math.inf
        for j in range(m):
            centered = totals[j] / n - mu[j]
            if centered > max_centered_mean:
                max_centered_mean = centered
        stats[d] = max(0.0, root_n * max_centered_mean)
    return stats, paths


def stationary_bootstrap_exceedances_geometric(
    values: np.ndarray, draws: int, mean_block: int, seed: int,
    batch_size: int = 4096,
) -> tuple[int, float, int]:
    """Return exceedances, observed statistic and direct numerical fallbacks."""
    x = np.asarray(values, dtype=np.float64)
    if x.ndim != 2 or x.shape[0] == 0 or x.shape[1] == 0:
        raise ValueError("values must be a nonempty rank-2 array")
    if not np.isfinite(x).all() or draws < 0 or mean_block < 1 or batch_size < 1:
        raise ValueError("invalid input, draw count, mean block or batch size")
    n, m = x.shape
    mu = x.mean(axis=0)
    observed = max(0.0, math.sqrt(n) * float(np.max(mu)))
    guard = statistic_error_guard(x)
    prefix = np.empty((n + 1, m), dtype=np.float64)
    prefix[0] = 0.0
    np.cumsum(x, axis=0, dtype=np.float64, out=prefix[1:])
    exceedances = fallbacks = 0
    for batch_index, lo in enumerate(range(0, draws, batch_size)):
        b = min(batch_size, draws - lo)
        batch_seed = np.uint64((int(seed) + batch_index) & 0xFFFFFFFFFFFFFFFF)
        stats, paths = _segment_stats(prefix, mu, b, mean_block, batch_seed)
        for d in np.flatnonzero(np.abs(stats - observed) <= guard):
            indices = paths[d]
            exact_means = x[indices].mean(axis=0)
            stats[d] = max(0.0, math.sqrt(n) * float(np.max(exact_means - mu)))
            fallbacks += 1
        exceedances += int(np.count_nonzero(stats >= observed))
    return exceedances, observed, fallbacks


def stationary_means_from_indices(values: np.ndarray, paths: np.ndarray) -> np.ndarray:
    """Reference helper used by tests for explicit circular path identities."""
    x = np.asarray(values, dtype=np.float64)
    idx = np.asarray(paths)
    if x.ndim != 2 or idx.ndim != 2 or idx.shape[1] != x.shape[0]:
        raise ValueError("incompatible value and path matrices")
    if not np.issubdtype(idx.dtype, np.integer) or idx.size and (idx.min() < 0 or idx.max() >= x.shape[0]):
        raise ValueError("path indices must be integral and in range")
    return x[idx].mean(axis=1)
