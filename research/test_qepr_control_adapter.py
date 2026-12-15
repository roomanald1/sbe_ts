"""E0 tests for stable-ID QEPR matched-control assignment mechanics."""
import unittest

from qepr_control_adapter import EligibleOpportunity, TemporalEligibility, assign_controls


H = "a" * 64
PROTOCOL = "b" * 64


def opportunity(
    i: int,
    *,
    segment: str = "seg-1",
    available: int = 100,
    outcome_status: str | None = None,
    outcome_available: int | None = None,
) -> EligibleOpportunity:
    return EligibleOpportunity(
        opportunity_id=f"opp-{i:03d}",
        event_id=f"event-{i:03d}",
        instrument="BTCUSDT",
        timeframe="15m",
        segment_id=segment,
        matching_stratum_id="stratum-v1",
        decision_time_ms=available,
        max_feature_available_time_ms=available,
        source_fingerprints={"dataset": H},
        outcome_status=outcome_status,
        outcome_available_time_ms=outcome_available,
    )


class ControlAssignmentTests(unittest.TestCase):
    def setUp(self) -> None:
        self.actual = opportunity(0, available=200)
        self.pool = [opportunity(i) for i in range(1, 12)]

    def draw(self, pool=None, count=5):
        return assign_controls(
            self.actual, self.pool if pool is None else pool,
            matching_protocol_hash=PROTOCOL, seed=23, draw_index=0,
            requested_count=count,
        )

    def test_row_order_invariant_and_nested_prefixes(self):
        five = self.draw(count=5)
        larger = self.draw(count=9)
        reversed_pool = self.draw(list(reversed(self.pool)), count=9)
        self.assertEqual(five.status, "assigned")
        self.assertEqual(larger.assignments[:5], five.assignments)
        self.assertEqual(larger.assignments, reversed_pool.assignments)

    def test_assignment_ids_are_stable_and_contract_keyed(self):
        first = self.draw().assignments
        second = self.draw().assignments
        self.assertEqual(first, second)
        self.assertTrue(all(len(row["control_assignment_id"]) == 64 for row in first))
        self.assertTrue(all(row["eligible_pool_hash"] == self.draw().eligible_pool_hash for row in first))

    def test_qepr_trial_adapter_uses_stable_ids_and_dependency_hashes(self):
        row = {
            "opportunity_id": self.actual.opportunity_id,
            "event_id": self.actual.event_id,
            "instrument": self.actual.instrument,
            "timeframe": self.actual.timeframe,
            "segment_id": 7,
            "decision_time_ms": 200,
            "available_time_ms": 200,
            "dependency_fingerprints": {"dataset": H},
        }
        adapted = EligibleOpportunity.from_trial_record(
            row, matching_stratum_id="stratum-v1"
        )
        self.assertEqual(adapted.opportunity_id, "opp-000")
        self.assertEqual(adapted.segment_id, "7")
        self.assertEqual(adapted.source_fingerprints, {"dataset": H})
        with self.assertRaisesRegex(ValueError, "dependency fingerprints"):
            EligibleOpportunity.from_trial_record(
                {k: v for k, v in row.items() if k != "dependency_fingerprints"},
                matching_stratum_id="stratum-v1",
            )

    def test_pool_shortfall_is_explicit_without_fallback(self):
        result = self.draw(self.pool[:2], count=5)
        self.assertEqual(result.status, "shortfall")
        self.assertEqual(result.assigned_count, 2)
        self.assertEqual(len(result.assignments), 2)

    def test_wrong_segment_or_future_control_is_rejected(self):
        with self.assertRaisesRegex(ValueError, "segment"):
            self.draw([opportunity(1, segment="seg-other")])
        with self.assertRaisesRegex(ValueError, "future"):
            self.draw([opportunity(2, available=201)])

    def test_retrospective_evaluation_allows_future_candidates_but_checks_own_causality(self):
        actual = opportunity(0, available=200)
        future_control = opportunity(1, available=300)
        scope = TemporalEligibility("retrospective_evaluation", 100, 500)
        result = assign_controls(
            actual, [future_control], matching_protocol_hash=PROTOCOL,
            seed=23, draw_index=0, requested_count=1,
            temporal_eligibility=scope,
        )
        self.assertEqual(result.assigned_count, 1)
        self.assertEqual(result.temporal_scope, "retrospective_evaluation")
        self.assertGreater(future_control.decision_time_ms, actual.decision_time_ms)
        with self.assertRaisesRegex(ValueError, "outside the declared temporal interval"):
            assign_controls(
                actual, [opportunity(2, available=500)], matching_protocol_hash=PROTOCOL,
                seed=23, draw_index=0, requested_count=1,
                temporal_eligibility=scope,
            )
        with self.assertRaisesRegex(ValueError, "feature unavailable"):
            assign_controls(
                actual, [EligibleOpportunity(**{**future_control.__dict__, "max_feature_available_time_ms": 301})],
                matching_protocol_hash=PROTOCOL, seed=23, draw_index=0,
                requested_count=1, temporal_eligibility=scope,
            )

    def test_evaluation_assignment_identity_ignores_outcomes_but_binds_scope(self):
        actual = opportunity(0, available=200)
        controls = [opportunity(1, available=300)]
        scope = TemporalEligibility("retrospective_evaluation", 100, 500)
        first = assign_controls(
            actual, controls, matching_protocol_hash=PROTOCOL, seed=23,
            draw_index=0, requested_count=1, temporal_eligibility=scope,
        )
        changed_outcome = [EligibleOpportunity(**{
            **controls[0].__dict__, "outcome_status": "unresolved_gap",
            "outcome_available_time_ms": None,
        })]
        second = assign_controls(
            actual, changed_outcome, matching_protocol_hash=PROTOCOL, seed=23,
            draw_index=0, requested_count=1, temporal_eligibility=scope,
        )
        other_scope = assign_controls(
            actual, controls, matching_protocol_hash=PROTOCOL, seed=23,
            draw_index=0, requested_count=1,
            temporal_eligibility=TemporalEligibility("retrospective_evaluation", 100, 600),
        )
        self.assertEqual(first.assignments, second.assignments)
        self.assertNotEqual(first.temporal_policy_hash, other_scope.temporal_policy_hash)
        self.assertNotEqual(first.eligible_pool_hash, other_scope.eligible_pool_hash)

    def test_training_controls_require_resolved_outcomes_strictly_before_cutoff(self):
        scope = TemporalEligibility("training", 100, 450, 500)
        actual = opportunity(0, available=200, outcome_status="resolved", outcome_available=490)
        control = opportunity(1, available=300, outcome_status="resolved", outcome_available=499)
        result = assign_controls(
            actual, [control], matching_protocol_hash=PROTOCOL, seed=23,
            draw_index=0, requested_count=1, temporal_eligibility=scope,
        )
        self.assertEqual(result.assigned_count, 1)
        for bad_control, message in (
            (opportunity(2, available=300, outcome_status="resolved", outcome_available=500), "strictly before"),
            (opportunity(3, available=300, outcome_status="unresolved_gap"), "must be resolved"),
        ):
            with self.assertRaisesRegex(ValueError, message):
                assign_controls(
                    actual, [bad_control], matching_protocol_hash=PROTOCOL,
                    seed=23, draw_index=0, requested_count=1,
                    temporal_eligibility=scope,
                )
        late_actual = opportunity(0, available=200, outcome_status="resolved", outcome_available=500)
        with self.assertRaisesRegex(ValueError, "actual training outcome"):
            assign_controls(
                late_actual, [control], matching_protocol_hash=PROTOCOL,
                seed=23, draw_index=0, requested_count=1,
                temporal_eligibility=scope,
            )

    def test_duplicate_and_actual_identity_are_rejected(self):
        with self.assertRaisesRegex(ValueError, "duplicate"):
            self.draw([self.pool[0], self.pool[0]])
        with self.assertRaisesRegex(ValueError, "actual opportunity"):
            self.draw([self.actual])

    def test_pool_dependency_change_changes_pool_and_assignment_identity(self):
        changed = EligibleOpportunity(
            **{**self.pool[0].__dict__, "source_fingerprints": {"dataset": "c" * 64}}
        )
        a = self.draw([self.pool[0]], count=1)
        b = self.draw([changed], count=1)
        self.assertNotEqual(a.eligible_pool_hash, b.eligible_pool_hash)
        self.assertNotEqual(a.assignments[0]["control_assignment_id"], b.assignments[0]["control_assignment_id"])


if __name__ == "__main__":
    unittest.main(verbosity=2)
