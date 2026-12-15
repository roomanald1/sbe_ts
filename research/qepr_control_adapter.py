"""Stable-ID matched-control assignment adapter for QEPR research artifacts.

This module assigns controls only. It does not define matching policy, simulate
control outcomes, or infer statistical significance. Callers must pass an
already-filtered eligible pool and a frozen protocol hash.
"""
from __future__ import annotations

from dataclasses import dataclass
import hashlib
import json
import math
import unicodedata
from typing import Literal, Mapping, Sequence


ALGORITHM_VERSION = "qepr-stable-control-rank-v2"
TEMPORAL_POLICY_VERSION = "qepr-control-temporal-eligibility-v1"
TemporalScope = Literal["asof_actual", "retrospective_evaluation", "training"]
_HEX = frozenset("0123456789abcdef")


def _normalise(value: object) -> object:
    if isinstance(value, str):
        return unicodedata.normalize("NFC", value)
    if isinstance(value, list):
        return [_normalise(item) for item in value]
    if isinstance(value, tuple):
        return [_normalise(item) for item in value]
    if isinstance(value, dict):
        return {_normalise(key): _normalise(item) for key, item in value.items()}
    if isinstance(value, float) and not math.isfinite(value):
        raise ValueError("non-finite number in canonical payload")
    return value


def canonical_bytes(value: object) -> bytes:
    return json.dumps(
        _normalise(value), sort_keys=True, separators=(",", ":"),
        ensure_ascii=False, allow_nan=False,
    ).encode("utf-8")


def _sha(value: object) -> str:
    return hashlib.sha256(canonical_bytes(value)).hexdigest()


def _require_hash(value: str, name: str) -> None:
    if len(value) != 64 or any(char not in _HEX for char in value):
        raise ValueError(f"{name} must be a lowercase SHA-256 hex digest")


@dataclass(frozen=True)
class TemporalEligibility:
    """Frozen temporal scope for constructing a matched-control pool.

    ``asof_actual`` is the conservative contemporaneous/live policy.
    Retrospective evaluation may sample any candidate in the declared
    evaluation interval; feature availability is checked at each candidate's
    own decision time. Training pools additionally require resolved outcomes
    strictly before the purged cutoff. Evaluation outcome fields never affect
    pool membership or assignment ranking.
    """

    scope: TemporalScope = "asof_actual"
    interval_start_ms: int | None = None
    interval_end_ms: int | None = None
    purged_cutoff_ms: int | None = None

    def validate(self) -> None:
        if self.scope not in ("asof_actual", "retrospective_evaluation", "training"):
            raise ValueError("unsupported temporal eligibility scope")
        if self.scope == "asof_actual":
            if any(v is not None for v in (self.interval_start_ms, self.interval_end_ms, self.purged_cutoff_ms)):
                raise ValueError("asof_actual scope does not accept interval/cutoff bounds")
            return
        if not isinstance(self.interval_start_ms, int) or not isinstance(self.interval_end_ms, int):
            raise ValueError("scoped eligibility requires interval start and end")
        if self.interval_start_ms < 0 or self.interval_end_ms <= self.interval_start_ms:
            raise ValueError("eligibility interval must be a non-empty UTC millisecond range")
        if self.scope == "retrospective_evaluation":
            if self.purged_cutoff_ms is not None:
                raise ValueError("retrospective evaluation scope does not use a training cutoff")
            return
        if not isinstance(self.purged_cutoff_ms, int) or self.purged_cutoff_ms < 0:
            raise ValueError("training scope requires a purged cutoff")
        if self.purged_cutoff_ms <= self.interval_start_ms:
            raise ValueError("training purge cutoff must follow interval start")

    def fingerprint_payload(self) -> dict[str, object]:
        self.validate()
        return {
            "policy_version": TEMPORAL_POLICY_VERSION,
            "scope": self.scope,
            "interval_start_ms": self.interval_start_ms,
            "interval_end_ms": self.interval_end_ms,
            "purged_cutoff_ms": self.purged_cutoff_ms,
        }


@dataclass(frozen=True)
class EligibleOpportunity:
    """Causally observed opportunity accepted by an upstream frozen matcher."""

    opportunity_id: str
    event_id: str
    instrument: str
    timeframe: str
    segment_id: str
    matching_stratum_id: str
    decision_time_ms: int
    max_feature_available_time_ms: int
    source_fingerprints: Mapping[str, str]
    outcome_status: str | None = None
    outcome_available_time_ms: int | None = None

    @classmethod
    def from_trial_record(
        cls,
        row: Mapping[str, object],
        *,
        matching_stratum_id: str,
    ) -> "EligibleOpportunity":
        """Adapt a QEPR trial row without using JSONL position as identity.

        The matching stratum is deliberately supplied by the caller because
        its definition belongs to the frozen matching protocol, not this
        adapter. Only immutable dependency fingerprints are used as lineage.
        """
        dependencies = row.get("dependency_fingerprints")
        if not isinstance(dependencies, Mapping):
            dependencies = row.get("source_dependencies")
        if not isinstance(dependencies, Mapping):
            raise ValueError("trial record must include dependency fingerprints")
        instrument = row.get("instrument", row.get("symbol"))
        segment = row.get("segment_id")
        available = row.get("max_feature_available_time_ms")
        if available is None:
            available = row.get("available_time_ms", row.get("decision_available_time_ms"))
        decision = row.get("decision_time_ms", row.get("decision_available_time_ms"))
        if not isinstance(instrument, str) or not isinstance(segment, (str, int)):
            raise ValueError("trial record lacks instrument or segment identity")
        if not isinstance(decision, int) or not isinstance(available, int):
            raise ValueError("trial record lacks causal decision/feature timestamps")
        if not isinstance(row.get("opportunity_id"), str) or not isinstance(row.get("event_id"), str):
            raise ValueError("trial record lacks stable opportunity/event identity")
        if not isinstance(row.get("timeframe"), str):
            raise ValueError("trial record lacks timeframe")
        fingerprints = {str(key): str(value) for key, value in dependencies.items()}
        result = cls(
            opportunity_id=row["opportunity_id"],
            event_id=row["event_id"],
            instrument=instrument,
            timeframe=row["timeframe"],
            segment_id=str(segment),
            matching_stratum_id=matching_stratum_id,
            decision_time_ms=decision,
            max_feature_available_time_ms=available,
            source_fingerprints=fingerprints,
            outcome_status=(str(row["outcome_status"]) if row.get("outcome_status") is not None else None),
            outcome_available_time_ms=(
                row["outcome_available_time_ms"]
                if isinstance(row.get("outcome_available_time_ms"), int) else None
            ),
        )
        result.validate()
        return result

    def validate(self) -> None:
        for name in (
            "opportunity_id", "event_id", "instrument", "timeframe",
            "segment_id", "matching_stratum_id",
        ):
            if not getattr(self, name):
                raise ValueError(f"{name} must be non-empty")
        if self.decision_time_ms < 0 or self.max_feature_available_time_ms < 0:
            raise ValueError("timestamps must be non-negative UTC epoch milliseconds")
        if self.max_feature_available_time_ms > self.decision_time_ms:
            raise ValueError("feature unavailable at opportunity decision")
        if self.outcome_status is not None and not self.outcome_status:
            raise ValueError("outcome_status must be non-empty when present")
        if self.outcome_available_time_ms is not None and self.outcome_available_time_ms < 0:
            raise ValueError("outcome availability timestamp must be non-negative")
        if not self.source_fingerprints:
            raise ValueError("source fingerprints are required")
        for name, fingerprint in self.source_fingerprints.items():
            if not name:
                raise ValueError("source fingerprint name must be non-empty")
            _require_hash(fingerprint, f"source fingerprint {name}")

    def fingerprint_payload(self) -> dict[str, object]:
        return {
            "opportunity_id": self.opportunity_id,
            "event_id": self.event_id,
            "instrument": self.instrument,
            "timeframe": self.timeframe,
            "segment_id": self.segment_id,
            "matching_stratum_id": self.matching_stratum_id,
            "decision_time_ms": self.decision_time_ms,
            "max_feature_available_time_ms": self.max_feature_available_time_ms,
            "source_fingerprints": dict(self.source_fingerprints),
        }


@dataclass(frozen=True)
class ControlDraw:
    status: str
    algorithm_version: str
    actual_opportunity_id: str
    matching_protocol_hash: str
    temporal_scope: str
    temporal_policy_hash: str
    eligible_pool_hash: str
    segment_id: str
    seed: int
    draw_index: int
    requested_count: int
    assigned_count: int
    assignments: tuple[dict[str, str | int], ...]


def assign_controls(
    actual: EligibleOpportunity,
    eligible_pool: Sequence[EligibleOpportunity],
    *,
    matching_protocol_hash: str,
    seed: int,
    draw_index: int,
    requested_count: int,
    temporal_eligibility: TemporalEligibility | None = None,
) -> ControlDraw:
    """Return a deterministic nested draw from a prefiltered causal pool.

    Ineligible or mismatched pool members are rejected rather than silently
    removed. A short pool returns all available assignments with status
    ``shortfall``; it never falls back to another segment or stratum.
    """
    actual.validate()
    temporal = temporal_eligibility or TemporalEligibility()
    temporal.validate()
    _require_hash(matching_protocol_hash, "matching_protocol_hash")
    if seed < 0 or draw_index < 0 or requested_count <= 0:
        raise ValueError("seed/draw index must be non-negative; draw size must be positive")

    candidates = tuple(eligible_pool)
    seen: set[str] = set()
    for candidate in candidates:
        candidate.validate()
        if candidate.opportunity_id in seen:
            raise ValueError("duplicate opportunity_id in eligible control pool")
        seen.add(candidate.opportunity_id)
        if candidate.opportunity_id == actual.opportunity_id:
            raise ValueError("actual opportunity cannot appear in its control pool")
        if candidate.instrument != actual.instrument or candidate.timeframe != actual.timeframe:
            raise ValueError("control pool must match actual instrument and timeframe")
        if candidate.segment_id != actual.segment_id:
            raise ValueError("control pool must match actual segment")
        if candidate.matching_stratum_id != actual.matching_stratum_id:
            raise ValueError("control pool must match the frozen matching stratum")
        if temporal.scope == "asof_actual":
            if candidate.decision_time_ms > actual.decision_time_ms:
                raise ValueError("future control opportunity is unavailable at actual decision")
        else:
            start, end = temporal.interval_start_ms, temporal.interval_end_ms
            if not (start <= candidate.decision_time_ms < end):
                raise ValueError("control decision is outside the declared temporal interval")
            if not (start <= actual.decision_time_ms < end):
                raise ValueError("actual decision is outside the declared temporal interval")
            if temporal.scope == "training":
                cutoff = temporal.purged_cutoff_ms
                for opportunity, label in ((actual, "actual"), (candidate, "control")):
                    if opportunity.decision_time_ms >= cutoff:
                        raise ValueError(f"{label} training decision must precede purge cutoff")
                    if opportunity.outcome_status != "resolved" or opportunity.outcome_available_time_ms is None:
                        raise ValueError(f"{label} training outcome must be resolved and available before purge cutoff")
                    if opportunity.outcome_available_time_ms >= cutoff:
                        raise ValueError(f"{label} training outcome must resolve strictly before purge cutoff")

    temporal_hash = _sha({"domain": "qepr.control_temporal_eligibility.v1", **temporal.fingerprint_payload()})
    pool_payload = [row.fingerprint_payload() for row in sorted(candidates, key=lambda x: x.opportunity_id)]
    pool_hash = _sha({
        "domain": "qepr.control_pool.v1",
        "temporal_policy_hash": temporal_hash,
        "opportunities": pool_payload,
    })

    def rank(candidate: EligibleOpportunity) -> tuple[str, str]:
        key = _sha({
            "domain": "qepr.control_draw.v1",
            "algorithm_version": ALGORITHM_VERSION,
            "matching_protocol_hash": matching_protocol_hash,
            "temporal_policy_hash": temporal_hash,
            "eligible_pool_hash": pool_hash,
            "actual_opportunity_id": actual.opportunity_id,
            "segment_id": actual.segment_id,
            "seed": seed,
            "draw_index": draw_index,
            "control_opportunity_id": candidate.opportunity_id,
        })
        return key, candidate.opportunity_id

    ranked = sorted(candidates, key=rank)[:requested_count]
    assignments: list[dict[str, str | int]] = []
    for candidate in ranked:
        payload = {
            "actual_opportunity_id": actual.opportunity_id,
            "matching_protocol_hash": matching_protocol_hash,
            "temporal_scope": temporal.scope,
            "temporal_policy_hash": temporal_hash,
            "eligible_pool_hash": pool_hash,
            "segment_id": actual.segment_id,
            "seed": seed,
            "draw_index": draw_index,
            "control_opportunity_id": candidate.opportunity_id,
        }
        assignment_id = _sha({
            "domain": "qepr.simulation.v1",
            "kind": "control_assignment_id",
            "payload": payload,
        })
        assignments.append({
            **payload,
            "control_event_id": candidate.event_id,
            "control_assignment_id": assignment_id,
        })

    return ControlDraw(
        status="assigned" if len(ranked) == requested_count else "shortfall",
        algorithm_version=ALGORITHM_VERSION,
        actual_opportunity_id=actual.opportunity_id,
        matching_protocol_hash=matching_protocol_hash,
        temporal_scope=temporal.scope,
        temporal_policy_hash=temporal_hash,
        eligible_pool_hash=pool_hash,
        segment_id=actual.segment_id,
        seed=seed,
        draw_index=draw_index,
        requested_count=requested_count,
        assigned_count=len(ranked),
        assignments=tuple(assignments),
    )
