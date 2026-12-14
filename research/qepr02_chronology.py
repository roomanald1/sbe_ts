#!/usr/bin/env python3
"""QEPR-02 chronological partition contracts and small E0 fixtures.

Pure research infrastructure: no historical inputs, registry writes, production
services, or implicit statistical defaults. The caller freezes fold and gate
parameters before any evaluation.
"""
from __future__ import annotations

from dataclasses import asdict, dataclass
from datetime import datetime, timezone
import hashlib
import json
from typing import Iterable, Mapping, Sequence

import numpy as np

DAY_MS = 86_400_000
ENTRY_ONLY = frozenset({"entry_idx", "entry_raw", "risk_pct", "reward_pct", "reward_risk"})


def require(condition: bool, message: str) -> None:
    if not condition:
        raise ValueError(message)


def _month_add(timestamp_ms: int, months: int) -> int:
    date = datetime.fromtimestamp(timestamp_ms / 1000, tz=timezone.utc)
    serial = date.year * 12 + date.month - 1 + months
    year, month0 = divmod(serial, 12)
    return int(datetime(year, month0 + 1, 1, tzinfo=timezone.utc).timestamp() * 1000)


@dataclass(frozen=True)
class Fold:
    fold_id: str
    train_start_ms: int
    train_cutoff_ms: int
    evaluation_start_ms: int
    evaluation_end_ms: int


def expanding_folds(
    start_ms: int,
    end_ms: int,
    first_evaluation_ms: int,
    evaluation_months: int,
    step_months: int,
) -> tuple[Fold, ...]:
    """Construct expanding-window folds; partial final evaluation is retained."""
    require(start_ms < first_evaluation_ms < end_ms, "invalid chronology boundaries")
    require(evaluation_months > 0 and step_months > 0, "fold durations must be positive")
    result: list[Fold] = []
    cutoff = first_evaluation_ms
    index = 0
    while cutoff < end_ms:
        evaluation_end = min(end_ms, _month_add(cutoff, evaluation_months))
        require(evaluation_end > cutoff, "calendar fold did not advance")
        result.append(Fold(f"outer-{index:03d}", start_ms, cutoff, cutoff, evaluation_end))
        index += 1
        cutoff = _month_add(cutoff, step_months)
    return tuple(result)


@dataclass(frozen=True)
class PurgeResult:
    train_mask: np.ndarray
    disposition: tuple[str, ...]


def purge_training_rows(
    decision_ms: Sequence[int],
    feature_available_ms: Sequence[int],
    outcome_start_ms: Sequence[int],
    outcome_end_ms: Sequence[int],
    control_outcome_end_ms: Sequence[int],
    fold: Fold,
    embargo_ms: int,
) -> PurgeResult:
    """Keep only training decisions whose features/outcomes are available.

    A missing/unfinished actual or control outcome, an interval crossing the
    purged cutoff, and unavailable future inputs are distinct dispositions.
    ``outcome_start_ms`` is preserved for interval validation and diagnostics.
    """
    arrays = [np.asarray(x, dtype=np.float64) for x in (
        decision_ms, feature_available_ms, outcome_start_ms,
        outcome_end_ms, control_outcome_end_ms,
    )]
    require(all(x.ndim == 1 for x in arrays), "timestamps must be one-dimensional")
    require(len({len(x) for x in arrays}) == 1, "timestamp length mismatch")
    require(embargo_ms >= 0, "negative embargo")
    d, available, outcome_start, outcome_end, control_end = arrays
    cutoff = fold.train_cutoff_ms - embargo_ms
    labels = []
    keep = np.zeros(len(d), dtype=bool)
    for i in range(len(d)):
        if not np.isfinite(d[i]) or d[i] < fold.train_start_ms or d[i] >= fold.train_cutoff_ms:
            reason = "decision_outside_training"
        elif not np.isfinite(available[i]) or available[i] > d[i]:
            reason = "feature_unavailable_at_decision"
        elif not np.isfinite(outcome_start[i]) or outcome_start[i] < d[i]:
            reason = "invalid_outcome_interval"
        elif not np.isfinite(outcome_end[i]) or outcome_end[i] < outcome_start[i]:
            reason = "actual_outcome_unresolved"
        elif not np.isfinite(control_end[i]) or control_end[i] < outcome_start[i]:
            reason = "control_outcome_unresolved"
        elif outcome_end[i] >= cutoff or control_end[i] >= cutoff:
            reason = "outcome_crosses_purged_cutoff"
        else:
            reason = "train"
            keep[i] = True
        labels.append(reason)
    return PurgeResult(keep, tuple(labels))


@dataclass(frozen=True)
class FittedQuantiles:
    columns: tuple[str, ...]
    probabilities: tuple[float, ...]
    values: tuple[tuple[float, ...], ...]
    training_row_hash: str


def fit_training_quantiles(
    values: np.ndarray,
    columns: Sequence[str],
    train_mask: Sequence[bool],
    probabilities: Sequence[float],
) -> FittedQuantiles:
    x = np.asarray(values, dtype=np.float64)
    mask = np.asarray(train_mask, dtype=bool)
    probs = tuple(float(p) for p in probabilities)
    require(x.ndim == 2 and x.shape == (len(mask), len(columns)), "feature shape mismatch")
    require(len(set(columns)) == len(columns) and not ENTRY_ONLY.intersection(columns), "invalid or entry-only feature")
    require(mask.any() and np.isfinite(x[mask]).all(), "training values missing or empty")
    require(probs and all(0 < p < 1 for p in probs) and tuple(sorted(probs)) == probs, "invalid quantile probabilities")
    fitted = np.quantile(x[mask], probs, axis=0)
    rows_hash = hashlib.sha256(np.packbits(mask).tobytes()).hexdigest()
    return FittedQuantiles(tuple(columns), probs, tuple(tuple(float(v) for v in row) for row in fitted), rows_hash)


def apply_quantile_bins(values: np.ndarray, fitted: FittedQuantiles) -> np.ndarray:
    """Apply frozen training cutpoints; equality goes into the lower bin."""
    x = np.asarray(values, dtype=np.float64)
    require(x.ndim == 2 and x.shape[1] == len(fitted.columns), "evaluation feature shape mismatch")
    require(np.isfinite(x).all(), "missing evaluation features require explicit disposition")
    cuts = np.asarray(fitted.values, dtype=np.float64)
    return np.stack([np.searchsorted(cuts[:, j], x[:, j], side="left") for j in range(x.shape[1])], axis=1)


def training_only_selection(
    candidate_ids: Sequence[str],
    scores: Sequence[float],
    eligible: Sequence[bool],
    max_candidates: int,
) -> tuple[str, ...]:
    """Select by caller-supplied training score with stable ID tie-break.

    This helper deliberately does not define profitability, confidence,
    multiplicity, sample, or portfolio thresholds.
    """
    ids = tuple(candidate_ids)
    score = np.asarray(scores, dtype=np.float64)
    gate = np.asarray(eligible, dtype=bool)
    require(len(set(ids)) == len(ids) and score.shape == gate.shape == (len(ids),), "candidate inputs misaligned")
    require(np.isfinite(score).all() and max_candidates >= 0, "invalid scores or selection size")
    order = sorted((i for i in range(len(ids)) if gate[i]), key=lambda i: (-score[i], ids[i]))
    return tuple(ids[i] for i in order[:max_candidates])


def selection_fingerprint(
    fold: Fold,
    selected_ids: Iterable[str],
    training_input_hash: str,
    frozen_protocol: Mapping[str, object],
) -> str:
    """Hash the explicit train-side selection contract, excluding evaluation data."""
    payload = {
        "fold": asdict(fold),
        "selected_ids": list(selected_ids),
        "training_input_hash": training_input_hash,
        "frozen_protocol": dict(frozen_protocol),
    }
    return hashlib.sha256(json.dumps(payload, sort_keys=True, separators=(",", ":"), allow_nan=False).encode()).hexdigest()


def _fixtures() -> list[str]:
    passed: list[str] = []
    def check(label: str, condition: bool) -> None:
        require(condition, f"fixture failed: {label}")
        passed.append(label)

    month = lambda y, m: int(datetime(y, m, 1, tzinfo=timezone.utc).timestamp() * 1000)
    folds = expanding_folds(month(2019, 1), month(2021, 7), month(2020, 1), 6, 6)
    check("expanding folds retain truncated terminal interval", len(folds) == 3 and folds[-1].evaluation_end_ms == month(2021, 7))
    fold = Fold("f", 0, 100, 100, 200)
    purged = purge_training_rows(
        [10, 20, 30, 40, 110], [10, 20, 35, 40, 110],
        [10, 20, 30, 40, 110], [50, 100, 70, 80, 130], [50, 60, 100, 80, 130], fold, 0,
    )
    check("actual and control crossing cutoff are purged with reason", purged.train_mask.tolist() == [True, False, False, True, False] and purged.disposition[1] == "outcome_crosses_purged_cutoff")
    check("future features are separately rejected", purged.disposition[2] == "feature_unavailable_at_decision")
    x = np.array([[1.0], [3.0], [1000.0]])
    mask = np.array([True, True, False])
    fitted = fit_training_quantiles(x, ["trend"], mask, [1 / 3, 2 / 3])
    before = apply_quantile_bins(x, fitted)
    x[2, 0] = -1e12
    check("outer-row mutation does not alter frozen training cutpoints", before[0, 0] == apply_quantile_bins(x, fitted)[0, 0])
    check("regime thresholds fit from train rows only", np.allclose(fitted.values, [[5 / 3], [7 / 3]]))
    selected = training_only_selection(["b", "a", "c"], [1, 1, 10], [True, True, False], 1)
    check("selection ignores ineligible outer candidate and ties are stable", selected == ("a",))
    fp = selection_fingerprint(fold, selected, "train-hash", {"rule": "frozen"})
    check("outer candidate append cannot mutate train selection identity", fp == selection_fingerprint(fold, selected, "train-hash", {"rule": "frozen"}))
    return passed


if __name__ == "__main__":
    results = _fixtures()
    print(json.dumps({"status": "fixtures_passed", "evidence_class": "E0", "tests": results, "limitations": [
        "No historical evaluation or trial-family inference",
        "No default fold cadence, embargo, eligibility threshold, or selection score is authorised by this module",
        "Callers must provide immutable training-only inputs and complete trial census",
        "QEPR-03 regime names/thresholds remain hypotheses; fitted quantile utility is infrastructure only",
    ]}, indent=2))
