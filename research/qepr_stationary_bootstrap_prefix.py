"""Standalone exact-index aggregation prototype for QEPR stationary bootstrap.

This does not generate bootstrap indices and is not wired into the frozen v1
worker.  It aggregates an already-generated stationary-bootstrap path by
contiguous circular runs, so callers can compare against the reference gather.
"""
from __future__ import annotations

import numpy as np
from numba import njit


def stationary_path_means_prefix(x: np.ndarray, indices: np.ndarray) -> np.ndarray:
    """Compute per-path, per-column means using circular prefix sums.

    `indices` must be the exact integer paths from the reference stationary
    bootstrap generator: consecutive indices either advance modulo n or start
    a new block.  Same path indices are therefore reusable bit-for-bit; floating
    summation order differs from NumPy's gather/mean reference.
    """
    values = np.asarray(x)
    ix = np.asarray(indices)
    if values.ndim != 2 or ix.ndim != 2:
        raise ValueError("x and indices must be rank-2 arrays")
    n, m = values.shape
    if n <= 0 or m <= 0 or ix.shape[1] != n:
        raise ValueError("indices must have the same nonempty time dimension as x")
    if not np.issubdtype(ix.dtype, np.integer):
        raise ValueError("indices must be integers")
    if ix.size and (np.min(ix) < 0 or np.max(ix) >= n):
        raise ValueError("stationary-bootstrap index out of range")

    # Prefix row n allows end == n without a wrap branch.
    prefix = np.empty((n + 1, m), dtype=np.float64)
    prefix[0] = 0.0
    np.cumsum(values, axis=0, dtype=np.float64, out=prefix[1:])
    means = np.zeros((ix.shape[0], m), dtype=np.float64)
    if ix.shape[0] == 0:
        return means

    continuation = ix[:, 1:] == (ix[:, :-1] + 1) % n
    for row in range(ix.shape[0]):
        starts = np.r_[0, np.flatnonzero(~continuation[row]) + 1]
        ends = np.r_[starts[1:], n]
        lengths = ends - starts
        source_starts = ix[row, starts]
        source_ends = source_starts + lengths
        nonwrapped_ends = np.minimum(source_ends, n)
        wrapped_prefix_ends = np.maximum(source_ends - n, 0)
        sums = (prefix[nonwrapped_ends] - prefix[source_starts]
                + prefix[wrapped_prefix_ends])
        means[row] = sums.sum(axis=0) / n
    return means


@njit(cache=False, fastmath=False)
def _stationary_path_means_prefix_numba(values: np.ndarray, ix: np.ndarray) -> np.ndarray:
    n, m = values.shape
    prefix = np.zeros((n + 1, m), dtype=np.float64)
    for t in range(n):
        for j in range(m):
            prefix[t + 1, j] = prefix[t, j] + values[t, j]
    means = np.zeros((ix.shape[0], m), dtype=np.float64)
    for d in range(ix.shape[0]):
        t = 0
        while t < n:
            start = ix[d, t]
            length = 1
            while t + length < n and ix[d, t + length] == (ix[d, t + length - 1] + 1) % n:
                length += 1
            end = start + length
            for j in range(m):
                if end <= n:
                    means[d, j] += prefix[end, j] - prefix[start, j]
                else:
                    means[d, j] += prefix[n, j] - prefix[start, j] + prefix[end - n, j]
            t += length
        for j in range(m):
            means[d, j] /= n
    return means


def stationary_path_means_prefix_numba(x: np.ndarray, indices: np.ndarray) -> np.ndarray:
    """Compiled serial path aggregation; index generation remains unchanged."""
    values = np.asarray(x, dtype=np.float64)
    ix = np.asarray(indices)
    if values.ndim != 2 or ix.ndim != 2:
        raise ValueError("x and indices must be rank-2 arrays")
    n, m = values.shape
    if n <= 0 or m <= 0 or ix.shape[1] != n:
        raise ValueError("indices must have the same nonempty time dimension as x")
    if not np.issubdtype(ix.dtype, np.integer):
        raise ValueError("indices must be integers")
    if ix.size and (np.min(ix) < 0 or np.max(ix) >= n):
        raise ValueError("stationary-bootstrap index out of range")
    return _stationary_path_means_prefix_numba(values, np.asarray(ix, dtype=np.int32))


def reference_statistics(x: np.ndarray, indices: np.ndarray) -> np.ndarray:
    """Frozen worker's statistic from fixed paths, for parity checks only."""
    values = np.asarray(x)
    ix = np.asarray(indices)
    mu = values.mean(axis=0)
    means = values[ix].mean(axis=1)
    return np.maximum(0.0, np.sqrt(values.shape[0]) * np.max(means - mu, axis=1))


def prefix_statistics(x: np.ndarray, indices: np.ndarray) -> np.ndarray:
    """Prefix aggregation counterpart to :func:`reference_statistics`."""
    values = np.asarray(x)
    mu = values.mean(axis=0)
    means = stationary_path_means_prefix(values, indices)
    return np.maximum(0.0, np.sqrt(values.shape[0]) * np.max(means - mu, axis=1))


def prefix_statistics_numba(x: np.ndarray, indices: np.ndarray) -> np.ndarray:
    """Compiled aggregation counterpart, preserving the supplied index paths."""
    values = np.asarray(x, dtype=np.float64)
    mu = values.mean(axis=0)
    means = stationary_path_means_prefix_numba(values, indices)
    return np.maximum(0.0, np.sqrt(values.shape[0]) * np.max(means - mu, axis=1))


def prefix_statistics_guarded(x: np.ndarray, indices: np.ndarray, observed: float) -> tuple[np.ndarray, int]:
    """Use prefix aggregation with reference recomputation near the boundary.

    The guard is a deliberately conservative floating-point error envelope for
    cumulative-prefix subtraction/segment summation.  Any bootstrap statistic
    within it of the decision threshold is recomputed by the frozen gather/
    mean path, preserving the reference `>= observed` decision for that draw.
    This is a prototype guard, not a formal proof for arbitrary dtype/platform.
    """
    values = np.asarray(x)
    ix = np.asarray(indices)
    stats = prefix_statistics_numba(values, ix)
    n = values.shape[0]
    magnitude = float(np.max(np.abs(values))) if values.size else 0.0
    guard = 32.0 * np.finfo(np.float64).eps * (n ** 2.5) * magnitude
    near = np.flatnonzero(np.abs(stats - observed) <= guard)
    if near.size:
        stats[near] = reference_statistics(values, ix[near])
    return stats, int(near.size)


def exceedance_count_guarded(x: np.ndarray, indices: np.ndarray, observed: float) -> tuple[int, int]:
    """Return reference-decision exceedance count and number of fallback paths."""
    stats, fallback_count = prefix_statistics_guarded(x, indices, observed)
    return int(np.count_nonzero(stats >= observed)), fallback_count
