from __future__ import annotations

import unittest

from qepr_finite_mc_decision import (
    classify_component_interval,
    classify_iut_intervals,
)


class FiniteMonteCarloDecisionTests(unittest.TestCase):
    def test_component_interval_uses_strict_resolution(self):
        self.assertEqual(classify_component_interval(0.01, 0.049, 0.05), "below_alpha")
        self.assertEqual(classify_component_interval(0.051, 0.08, 0.05), "above_alpha")
        self.assertEqual(classify_component_interval(0.04, 0.05, 0.05), "unresolved")
        self.assertEqual(classify_component_interval(0.05, 0.06, 0.05), "unresolved")

    def test_iut_rejects_only_when_every_component_is_below(self):
        self.assertEqual(
            classify_iut_intervals([(0.01, 0.04), (0.02, 0.049), (0.0, 0.01)], 0.05),
            "reject",
        )

    def test_iut_reports_nonreject_or_inconclusive_without_coercion(self):
        self.assertEqual(
            classify_iut_intervals([(0.01, 0.04), (0.06, 0.08), (0.0, 0.9)], 0.05),
            "non_reject",
        )
        self.assertEqual(
            classify_iut_intervals([(0.01, 0.04), (0.04, 0.07), (0.0, 0.02)], 0.05),
            "inconclusive",
        )

    def test_rejects_invalid_inputs(self):
        for interval in [(-0.1, 0.2), (0.4, 0.3), (0.0, 1.1)]:
            with self.subTest(interval=interval), self.assertRaises(ValueError):
                classify_component_interval(*interval, 0.05)
        with self.assertRaises(ValueError):
            classify_component_interval(0.0, 1.0, 1.0)
        with self.assertRaises(ValueError):
            classify_iut_intervals([], 0.05)


if __name__ == "__main__":
    unittest.main()
