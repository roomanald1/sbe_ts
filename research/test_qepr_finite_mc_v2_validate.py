from __future__ import annotations

import unittest

from qepr_finite_mc_calibration_v2 import BLOCKS, component_mc_state, wilson_interval
from qepr_finite_mc_v2_validate import validate_rows


def fixture_result():
    details = {str(block): component_mc_state(0, 10_000, 1) for block in BLOCKS}
    decisions = {str(block): "below_alpha" for block in BLOCKS}
    row = {"replicate": 0, "outcome": "reject", "component_decisions": decisions,
           "component_details": details, "draws_used": len(BLOCKS) * 10_000}
    counts = {"reject": 1, "non_reject": 0, "inconclusive": 0}
    return {"rows": [row], "outer_replicates": 1, "outcome_counts": counts,
            "rejection_rate": 1.0, "inconclusive_rate": 0.0,
            "rejection_rate_wilson95": wilson_interval(1, 1),
            "inconclusive_rate_wilson95": wilson_interval(0, 1)}


class FiniteMCV2ArtifactValidationTests(unittest.TestCase):
    def test_exact_row_and_plus_one_reconciliation(self):
        summary = validate_rows(fixture_result())
        self.assertEqual(summary["outcomes"]["reject"], 1)
        self.assertEqual(summary["bootstrap_draws"], 30_000)

    def test_rejects_plus_one_or_tail_tampering(self):
        result = fixture_result()
        result["rows"][0]["component_details"]["7"]["plus_one_p_diagnostic"] += 0.001
        with self.assertRaisesRegex(ValueError, "plus_one"):
            validate_rows(result)

    def test_rejects_inconsistent_inconclusive_outcome(self):
        result = fixture_result()
        result["rows"][0]["outcome"] = "inconclusive"
        result["outcome_counts"] = {"reject": 0, "non_reject": 0, "inconclusive": 1}
        result["rejection_rate"] = 0.0
        result["inconclusive_rate"] = 1.0
        result["rejection_rate_wilson95"] = wilson_interval(0, 1)
        result["inconclusive_rate_wilson95"] = wilson_interval(1, 1)
        with self.assertRaisesRegex(ValueError, "IUT outcome"):
            validate_rows(result)


if __name__ == "__main__":
    unittest.main()
