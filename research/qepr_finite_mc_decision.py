"""Finite-budget decision semantics for bootstrap Monte Carlo inference.

This module is an unbound research helper. It does not choose a draw cap,
confidence sequence, error-spending rule, test estimand, or calibration policy.
Callers must supply valid anytime-valid intervals and freeze those choices in a
separate versioned methodology before applying this to any QEPR result.
"""
from __future__ import annotations

from collections.abc import Iterable


def classify_component_interval(lower: float, upper: float, alpha: float) -> str:
    """Classify a component only when its confidence interval resolves it.

    Strict inequalities deliberately leave an interval touching ``alpha``
    unresolved, matching the frozen v1 worker's relation decisions.
    """
    if not (0.0 <= lower <= upper <= 1.0):
        raise ValueError("interval must satisfy 0 <= lower <= upper <= 1")
    if not (0.0 < alpha < 1.0):
        raise ValueError("alpha must be between zero and one")
    if upper < alpha:
        return "below_alpha"
    if lower > alpha:
        return "above_alpha"
    return "unresolved"


def classify_iut_intervals(
    intervals: Iterable[tuple[float, float]], alpha: float
) -> str:
    """Return reject, definite non-reject, or inconclusive for an IUT.

    A union-null IUT rejects only when every component is resolved below alpha.
    Any component resolved above alpha makes rejection impossible; all other
    finite-budget ambiguity remains explicitly inconclusive.
    """
    component_states = [
        classify_component_interval(lower, upper, alpha)
        for lower, upper in intervals
    ]
    if not component_states:
        raise ValueError("IUT requires at least one component")
    if "above_alpha" in component_states:
        return "non_reject"
    if all(state == "below_alpha" for state in component_states):
        return "reject"
    return "inconclusive"
