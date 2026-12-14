"""E0 tests for stable-ID QEPR matched-control assignment mechanics."""
import unittest

from qepr_control_adapter import EligibleOpportunity, assign_controls


H = "a" * 64
PROTOCOL = "b" * 64


def opportunity(i: int, *, segment: str = "seg-1", available: int = 100) -> EligibleOpportunity:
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
