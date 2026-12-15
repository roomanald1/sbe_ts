from __future__ import annotations

import unittest

import numpy as np

from qepr_stationary_bootstrap_v2 import (
    METHOD_ID,
    component_mc_state,
    guarded_stationary_statistics,
    iut_decision,
    stationary_bootstrap_exceedances,
    stationary_means_from_random_arrays,
    statistic_error_guard,
)


class StationaryBootstrapV2Tests(unittest.TestCase):
    def test_compiled_segment_means_match_explicit_path_gather(self):
        rng = np.random.default_rng(20261215)
        x = rng.normal(size=(73, 20))
        starts = rng.integers(0, len(x), size=(128, len(x)), dtype=np.int32)
        restarts = rng.random(starts.shape) < (1 / 14)
        restarts[:, 0] = True
        ix = np.empty_like(starts)
        ix[:, 0] = starts[:, 0]
        for t in range(1, len(x)):
            ix[:, t] = np.where(restarts[:, t], starts[:, t], (ix[:, t - 1] + 1) % len(x))
        actual = stationary_means_from_random_arrays(x, starts, restarts)
        reference = x[ix].mean(axis=1)
        np.testing.assert_allclose(actual, reference, rtol=2e-13, atol=2e-13)

    def test_wraparound_and_uninterrupted_path(self):
        x = np.arange(1, 25, dtype=np.float64).reshape(8, 3)
        starts = np.array([[6] * 8, [3] * 8], dtype=np.int32)
        restarts = np.zeros((2, 8), dtype=np.bool_)
        restarts[:, 0] = True
        ix = np.array([[6, 7, 0, 1, 2, 3, 4, 5], [3, 4, 5, 6, 7, 0, 1, 2]])
        actual = stationary_means_from_random_arrays(x, starts, restarts)
        np.testing.assert_allclose(actual, x[ix].mean(axis=1))

    def test_floating_boundary_paths_fall_back_to_direct_reference(self):
        rng = np.random.default_rng(20261216)
        x = rng.normal(size=(73, 20)) * 1e4
        starts = rng.integers(0, len(x), size=(128, len(x)), dtype=np.int32)
        restarts = rng.random(starts.shape) < (1 / 14)
        restarts[:, 0] = True
        ix = np.empty_like(starts)
        ix[:, 0] = starts[:, 0]
        for t in range(1, len(x)):
            ix[:, t] = np.where(restarts[:, t], starts[:, t], (ix[:, t - 1] + 1) % len(x))
        mu = x.mean(axis=0)
        ref_means = x[ix].mean(axis=1)
        reference = np.maximum(0.0, np.sqrt(len(x)) * np.max(ref_means - mu, axis=1))
        prefix = stationary_means_from_random_arrays(x, starts, restarts)
        prefix_stats = np.maximum(0.0, np.sqrt(len(x)) * np.max(prefix - mu, axis=1))
        guard = statistic_error_guard(x)
        for threshold in (float(reference[0]), float(np.median(reference)), float(np.max(reference))):
            actual, fallback_count = guarded_stationary_statistics(x, starts, restarts, threshold)
            self.assertEqual(np.count_nonzero(actual >= threshold), np.count_nonzero(reference >= threshold))
            expected_near = int(np.count_nonzero(np.abs(prefix_stats - threshold) <= guard))
            self.assertEqual(fallback_count, expected_near)
        self.assertGreaterEqual(
            guarded_stationary_statistics(x, starts, restarts, float(reference[0]))[1], 1
        )

    def test_seeded_bootstrap_is_reproducible_and_reports_both_tail_values(self):
        x = np.random.default_rng(73).normal(size=(47, 12))
        first = stationary_bootstrap_exceedances(x, 2048, 7, 991, batch_size=256)
        second = stationary_bootstrap_exceedances(x, 2048, 7, 991, batch_size=256)
        self.assertEqual(first, second)
        k, _ = first
        state = component_mc_state(k, 2048, look_index=1)
        self.assertEqual(state["tail_k_over_b"], k / 2048)
        self.assertEqual(state["plus_one_p_diagnostic"], (k + 1) / 2049)
        self.assertEqual(METHOD_ID, "qepr-stationary-bootstrap-prefix-v2")

    def test_finite_budget_iut_keeps_inconclusive_explicit(self):
        self.assertEqual(iut_decision(["below_alpha"] * 3), "reject")
        self.assertEqual(iut_decision(["below_alpha", "above_alpha", "unresolved"]), "non_reject")
        self.assertEqual(iut_decision(["below_alpha", "unresolved", "below_alpha"]), "inconclusive")
        with self.assertRaises(ValueError):
            iut_decision(["not-a-state"])


if __name__ == "__main__":
    unittest.main()
