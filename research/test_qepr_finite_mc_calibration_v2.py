from __future__ import annotations

import unittest
from unittest.mock import patch

from qepr_finite_mc_calibration_v2 import (
    LOOKS,
    MAX_DRAWS_PER_BLOCK,
    OUTER_LOOKS,
    _one_block,
    outer_size_state,
    run_iut_replicate,
    validate_cap_schedule,
)


class FiniteCalibrationV2Tests(unittest.TestCase):
    def test_approved_inner_cap_and_finite_look_schedule(self):
        validate_cap_schedule()
        self.assertEqual(LOOKS[0], 10_000)
        self.assertEqual(LOOKS[-1], 1_000_000)
        self.assertEqual(MAX_DRAWS_PER_BLOCK, 1_000_000)
        self.assertEqual(OUTER_LOOKS[-1], 10_000)
        self.assertEqual(sum(b - a for a, b in zip((0, *LOOKS[:-1]), LOOKS)), 1_000_000)

    def test_component_remains_inconclusive_at_cap_when_tail_is_alpha(self):
        # Each sequential increment has q=0.05, so the aggregate remains at alpha.
        with patch("qepr_finite_mc_calibration_v2.stationary_bootstrap_exceedances",
                   side_effect=lambda x, draws, block, seed, batch_size: (round(draws * 0.05), 1.0)):
            state = _one_block([[0.0], [0.0]], "fixture", 0, 7, "test")
        self.assertEqual(state["draws"], 1_000_000)
        self.assertEqual(state["decision"], "unresolved_at_cap")
        self.assertEqual(state["tail_k_over_b"], 0.05)
        self.assertEqual(state["plus_one_p_diagnostic"], (state["exceedances"] + 1) / 1_000_001)

    def test_iut_short_circuits_only_after_definite_non_rejection(self):
        calls = []

        def fake_bootstrap(x, draws, block, seed, batch_size):
            calls.append(block)
            if block == 7:
                return round(draws * 0.2), 1.0
            return 0, 1.0

        with patch("qepr_finite_mc_calibration_v2.stationary_bootstrap_exceedances", side_effect=fake_bootstrap):
            result = run_iut_replicate([[0.0], [0.0]], "fixture", 0, "test")
        self.assertEqual(result["outcome"], "non_reject")
        self.assertEqual(calls, [7])
        self.assertEqual(result["component_decisions"]["14"], "not_evaluated_after_definite_non_reject")
        self.assertEqual(result["draws_used"], 10_000)

    def test_outer_sequential_bound_is_multiplicity_adjusted(self):
        state = outer_size_state(0, 10_000, look_index=1)
        self.assertEqual(state["status"], "size_controlled")
        self.assertAlmostEqual(state["delta"], 0.05 / (10 * 1 * 2))
        undecided = outer_size_state(500, 10_000, look_index=1)
        self.assertEqual(undecided["status"], "inconclusive")


if __name__ == "__main__":
    unittest.main()
