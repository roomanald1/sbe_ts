import math
import unittest

import numpy as np

from qepr_stationary_bootstrap_geometric_v3 import (
    _segment_stats,
    stationary_bootstrap_exceedances_geometric,
    stationary_means_from_indices,
)


class GeometricStationaryBootstrapV3Tests(unittest.TestCase):
    def test_transition_law_matches_stationary_restart_kernel(self):
        n, mean_block, draws = 8, 4, 100_000
        prefix = np.zeros((n + 1, 1), dtype=np.float64)
        mu = np.zeros(1, dtype=np.float64)
        _, paths = _segment_stats(prefix, mu, draws, mean_block, np.uint64(923741))
        counts = np.zeros((n, n), dtype=np.int64)
        for t in range(n - 1):
            np.add.at(counts, (paths[:, t], paths[:, t + 1]), 1)
        probabilities = counts / counts.sum(axis=1, keepdims=True)
        p = 1.0 / mean_block
        expected = np.full((n, n), p / n)
        for i in range(n):
            expected[i, (i + 1) % n] += 1.0 - p
        self.assertLess(float(np.max(np.abs(probabilities - expected))), 0.012)

    def test_explicit_path_mean_reference_and_repeatability(self):
        x = np.arange(24, dtype=np.float64).reshape(8, 3) / 7.0
        paths = np.array([[0, 1, 2, 3, 4, 5, 6, 7], [6, 7, 0, 1, 5, 6, 7, 0]])
        np.testing.assert_allclose(stationary_means_from_indices(x, paths), x[paths].mean(axis=1))
        a = stationary_bootstrap_exceedances_geometric(x, 256, 4, 12345, batch_size=64)
        b = stationary_bootstrap_exceedances_geometric(x, 256, 4, 12345, batch_size=64)
        self.assertEqual(a, b)
        self.assertGreaterEqual(a[0], 0)
        self.assertLessEqual(a[0], 256)
        self.assertTrue(math.isfinite(a[1]))

    def test_exact_threshold_paths_take_direct_fallback(self):
        x = np.zeros((32, 5), dtype=np.float64)
        k, observed, fallbacks = stationary_bootstrap_exceedances_geometric(
            x, 64, 14, 771, batch_size=32
        )
        self.assertEqual(observed, 0.0)
        self.assertEqual(k, 64)
        self.assertEqual(fallbacks, 64)

    def test_rejects_invalid_inputs(self):
        with self.assertRaises(ValueError):
            stationary_bootstrap_exceedances_geometric(np.empty((0, 1)), 1, 4, 1)
        with self.assertRaises(ValueError):
            stationary_means_from_indices(np.ones((3, 1)), np.array([[0, 1, 3]]))


if __name__ == "__main__":
    unittest.main()
