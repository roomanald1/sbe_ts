"""Finite-budget stationary-bootstrap engine, version 2.

This implementation generates independent stationary-bootstrap paths with a
vectorized NumPy RNG and aggregates circular segments in a compiled kernel.
It has the same stationary-bootstrap distribution as the frozen v1 generator,
but intentionally does not reproduce v1's exact seeded index stream. Keep it
under a distinct method/seed fingerprint; it is not a v1 resume path.
"""
from __future__ import annotations

import math

import numpy as np
from numba import njit


METHOD_ID = "qepr-stationary-bootstrap-prefix-v2"


@njit(cache=False)
def _close_segment(prefix: np.ndarray, means: np.ndarray, draw: int,
                   start: int, length: int) -> None:
    n = prefix.shape[0] - 1
    m = prefix.shape[1]
    end = start + length
    for j in range(m):
        if end <= n:
            means[draw, j] += prefix[end, j] - prefix[start, j]
        else:
            means[draw, j] += prefix[n, j] - prefix[start, j] + prefix[end - n, j]


@njit(cache=False)
def _aggregate_stationary_segments(prefix: np.ndarray, starts: np.ndarray,
                                   restarts: np.ndarray) -> np.ndarray:
    """Aggregate path means from restart decisions and uniform block starts."""
    draws, n = restarts.shape
    m = prefix.shape[1]
    means = np.zeros((draws, m), dtype=np.float64)
    for d in range(draws):
        current = starts[d, 0]
        segment_start = current
        segment_length = 1
        for t in range(1, n):
            if restarts[d, t]:
                _close_segment(prefix, means, d, segment_start, segment_length)
                current = starts[d, t]
                segment_start = current
                segment_length = 1
            else:
                current += 1
                if current == n:
                    current = 0
                segment_length += 1
        _close_segment(prefix, means, d, segment_start, segment_length)
        for j in range(m):
            means[d, j] /= n
    return means


def stationary_means_from_random_arrays(values: np.ndarray, starts: np.ndarray,
                                        restarts: np.ndarray) -> np.ndarray:
    """Return means for explicit random path primitives (test/reference API)."""
    x = np.asarray(values, dtype=np.float64)
    st = np.asarray(starts)
    rs = np.asarray(restarts)
    if x.ndim != 2 or st.ndim != 2 or rs.ndim != 2:
        raise ValueError("values, starts and restarts must be rank-2 arrays")
    n, m = x.shape
    if n == 0 or m == 0 or st.shape != rs.shape or st.shape[1] != n:
        raise ValueError("path arrays must have shape (draws, len(values))")
    if not np.issubdtype(st.dtype, np.integer):
        raise ValueError("starts must have integer dtype")
    if rs.dtype != np.bool_:
        raise ValueError("restarts must have boolean dtype")
    if st.size and (int(st.min()) < 0 or int(st.max()) >= n):
        raise ValueError("block start out of range")
    prefix = np.empty((n + 1, m), dtype=np.float64)
    prefix[0] = 0.0
    np.cumsum(x, axis=0, dtype=np.float64, out=prefix[1:])
    return _aggregate_stationary_segments(prefix, np.asarray(st, dtype=np.int32), rs)


def _path_indices(starts: np.ndarray, restarts: np.ndarray) -> np.ndarray:
    n = len(starts)
    indices = np.empty(n, dtype=np.int32)
    indices[0] = starts[0]
    for t in range(1, n):
        indices[t] = starts[t] if restarts[t] else (indices[t - 1] + 1) % n
    return indices


def statistic_error_guard(values: np.ndarray) -> float:
    """Forward-error envelope for prefix vs direct path-mean statistics.

    The bound covers sequential prefix accumulation, up to ``n`` segment
    subtractions/additions, segment-mean accumulation/division, the reference
    n-term mean, and the final max-statistic scaling. It is deliberately
    conservative; boundary paths are always recomputed by direct NumPy gather.
    Inputs must be finite float64-scale values without overflow.
    """
    x = np.asarray(values, dtype=np.float64)
    if x.ndim != 2 or x.shape[0] == 0 or x.shape[1] == 0 or not np.isfinite(x).all():
        raise ValueError("guard requires a finite nonempty rank-2 matrix")
    n = x.shape[0]
    u = np.finfo(np.float64).eps / 2.0
    eta = float(np.nextafter(0.0, 1.0))
    gamma = (n * u) / (1.0 - n * u)
    magnitude = float(np.max(np.abs(x)))
    absolute_sum = n * magnitude
    prefix_error = gamma * absolute_sum + n * eta
    segment_error = 3.0 * prefix_error + 4.0 * u * (1.0 + gamma) * absolute_sum + 4.0 * eta
    accumulated_sum_error = (
        n * segment_error
        + gamma * (absolute_sum + n * segment_error)
        + n * eta
    )
    prefix_mean_error = (
        accumulated_sum_error / n
        + u * (magnitude + segment_error + accumulated_sum_error / n)
        + eta
    )
    reference_mean_error = gamma * magnitude + eta
    diff_error = prefix_mean_error + reference_mean_error
    diff_error += 2.0 * u * (2.0 * magnitude + diff_error) + eta
    root_n = math.sqrt(n)
    stat_error = root_n * diff_error + u * root_n * (2.0 * magnitude + diff_error) + eta
    # Guard the comparison against two independently rounded values.
    return 2.0 * stat_error


def guarded_stationary_statistics(values: np.ndarray, starts: np.ndarray,
                                  restarts: np.ndarray, observed: float) -> tuple[np.ndarray, int]:
    """Compute path max statistics with direct fallback near a threshold."""
    x = np.asarray(values, dtype=np.float64)
    st = np.asarray(starts, dtype=np.int32)
    rs = np.asarray(restarts, dtype=np.bool_)
    if x.ndim != 2 or st.ndim != 2 or rs.shape != st.shape or st.shape[1] != x.shape[0]:
        raise ValueError("incompatible values and stationary-bootstrap path primitives")
    if not np.isfinite(x).all() or st.size and (int(st.min()) < 0 or int(st.max()) >= x.shape[0]):
        raise ValueError("nonfinite values or out-of-range block start")
    n, m = x.shape
    prefix = np.empty((n + 1, m), dtype=np.float64)
    prefix[0] = 0.0
    np.cumsum(x, axis=0, dtype=np.float64, out=prefix[1:])
    mu = x.mean(axis=0)
    means = _aggregate_stationary_segments(prefix, st, rs)
    stats = np.maximum(0.0, math.sqrt(n) * np.max(means - mu, axis=1))
    guard = statistic_error_guard(x)
    near = np.flatnonzero(np.abs(stats - observed) <= guard)
    for d in near:
        indices = _path_indices(st[d], rs[d])
        exact_means = x[indices].mean(axis=0)
        stats[d] = max(0.0, math.sqrt(n) * float(np.max(exact_means - mu)))
    return stats, int(near.size)


def stationary_bootstrap_exceedances(
    values: np.ndarray,
    draws: int,
    mean_block: int,
    seed: int,
    batch_size: int = 4096,
) -> tuple[int, float]:
    """Count WRC max-statistic exceedances under a stationary bootstrap.

    Returns ``(K, observed_statistic)``. RNG and statistic are shared across
    candidate columns per path. Batch memory is O(batch_size * n), not O(D*n*m).
    The caller owns the MC confidence sequence, alpha spending and draw cap.
    """
    x = np.asarray(values, dtype=np.float64)
    if x.ndim != 2 or x.shape[0] == 0 or x.shape[1] == 0:
        raise ValueError("values must be a nonempty rank-2 matrix")
    if draws < 0 or mean_block < 1 or batch_size < 1:
        raise ValueError("draws must be nonnegative; block and batch sizes positive")
    n, m = x.shape
    mu = x.mean(axis=0)
    observed = max(0.0, math.sqrt(n) * float(np.max(mu)))
    prefix = np.empty((n + 1, m), dtype=np.float64)
    prefix[0] = 0.0
    np.cumsum(x, axis=0, dtype=np.float64, out=prefix[1:])
    rng = np.random.default_rng(seed)
    guard = statistic_error_guard(x)
    exceedances = 0
    for lo in range(0, draws, batch_size):
        b = min(batch_size, draws - lo)
        starts = rng.integers(0, n, size=(b, n), dtype=np.int32)
        restarts = rng.random((b, n)) < (1.0 / mean_block)
        restarts[:, 0] = True
        means = _aggregate_stationary_segments(prefix, starts, restarts)
        stats = np.maximum(0.0, math.sqrt(n) * np.max(means - mu, axis=1))
        # On decisions close enough that summation order could matter, rebuild
        # only those exact paths and use the frozen direct gather/mean arithmetic.
        for d in np.flatnonzero(np.abs(stats - observed) <= guard):
            indices = _path_indices(starts[d], restarts[d])
            exact_means = x[indices].mean(axis=0)
            stats[d] = max(0.0, math.sqrt(n) * float(np.max(exact_means - mu)))
        exceedances += int(np.count_nonzero(stats >= observed))
    return exceedances, observed


def component_mc_state(exceedances: int, draws: int, look_index: int,
                       block_family_size: int = 3, alpha: float = 0.05) -> dict:
    """Frozen v2 Hoeffding-CS look and strict conditional-tail decision."""
    if draws <= 0 or not (0 <= exceedances <= draws):
        raise ValueError("require 0 <= exceedances <= positive draws")
    if look_index < 1 or block_family_size < 1 or not (0.0 < alpha < 1.0):
        raise ValueError("invalid look, family size, or alpha")
    delta = 0.05 / (block_family_size * look_index * (look_index + 1))
    estimate = exceedances / draws
    radius = math.sqrt(math.log(2.0 / delta) / (2.0 * draws))
    lower, upper = max(0.0, estimate - radius), min(1.0, estimate + radius)
    if upper < alpha:
        decision = "below_alpha"
    elif lower > alpha:
        decision = "above_alpha"
    else:
        decision = "unresolved"
    return {
        "draws": draws,
        "exceedances": exceedances,
        "tail_k_over_b": estimate,
        "plus_one_p_diagnostic": (exceedances + 1) / (draws + 1),
        "mc_interval": [lower, upper],
        "decision": decision,
        "look_index": look_index,
        "delta": delta,
    }


def iut_decision(component_states: list[str]) -> str:
    """Classify the three-way finite-budget IUT outcome without coercion."""
    if not component_states:
        raise ValueError("IUT requires at least one component")
    if any(state not in {"below_alpha", "above_alpha", "unresolved"} for state in component_states):
        raise ValueError("unknown component state")
    if all(state == "below_alpha" for state in component_states):
        return "reject"
    if any(state == "above_alpha" for state in component_states):
        return "non_reject"
    return "inconclusive"
