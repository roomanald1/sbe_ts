from __future__ import annotations

import unittest

from qepr_finite_mc_v2_consolidate import classify_formal_gate
from collections import Counter

class ConsolidatedSnapshotRulesTests(unittest.TestCase):
    def test_formal_gate_precedence_is_failure_then_pending_then_inconclusive(self):
        self.assertEqual(
            classify_formal_gate(Counter({"size_failure": 1}), ["formal-null:1"], 10),
            "BLOCKED_SIZE_FAILURE",
        )

    def test_pending_cells_are_not_promoted_to_calibrated(self):
        self.assertEqual(
            classify_formal_gate(Counter({"size_controlled": 1}), ["formal-null:1"], 10),
            "PENDING_INCOMPLETE_FORMAL_NULL",
        )

    def test_all_inconclusive_results_do_not_pass(self):
        self.assertEqual(
            classify_formal_gate(Counter({"inconclusive_at_outer_cap": 10}), [], 10),
            "INCONCLUSIVE_NO_CALIBRATION_PASS",
        )

    def test_every_null_cell_must_be_controlled(self):
        self.assertEqual(
            classify_formal_gate(Counter({"size_controlled": 10}), [], 10),
            "PASS_TESTED_NULL_CELLS_ONLY",
        )


if __name__ == "__main__":
    unittest.main()
