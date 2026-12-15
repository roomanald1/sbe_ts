from __future__ import annotations

import importlib.util
from pathlib import Path
import unittest

import numpy as np

from qepr_stationary_bootstrap_prefix import (
    exceedance_count_guarded,
    prefix_statistics,
    prefix_statistics_numba,
    stationary_path_means_prefix,
    stationary_path_means_prefix_numba,
)


WORKER_PATH = Path("/home/ronnie/qepr/agent2-validation/v1/research-infra/stats/wrc_robust_block_iut_formal_worker.py")
spec = importlib.util.spec_from_file_location("frozen_wrc_worker_reference", WORKER_PATH)
worker = importlib.util.module_from_spec(spec)
assert spec.loader is not None
spec.loader.exec_module(worker)


class PrefixAggregationTests(unittest.TestCase):
    def test_matches_frozen_stationary_bootstrap_indices(self):
        rng = np.random.default_rng(20261215)
        x = rng.normal(size=(73, 20))
        for block in (7, 14, 30):
            indices = worker.sb_indices(73, 512, block, np.random.default_rng(314159 + block))
            actual = stationary_path_means_prefix(x, indices)
            compiled = stationary_path_means_prefix_numba(x, indices)
            reference = x[indices].mean(axis=1)
            np.testing.assert_allclose(actual, reference, rtol=2e-13, atol=2e-13)
            np.testing.assert_allclose(compiled, reference, rtol=2e-13, atol=2e-13)
            np.testing.assert_allclose(prefix_statistics(x, indices), worker_stats(x, indices), rtol=2e-13, atol=2e-13)
            np.testing.assert_allclose(prefix_statistics_numba(x, indices), worker_stats(x, indices), rtol=2e-13, atol=2e-13)

    def test_wraparound_and_single_block_paths(self):
        x = np.arange(1, 25, dtype=np.float64).reshape(8, 3)
        indices = np.array([
            [6, 7, 0, 1, 2, 3, 4, 5],
            [3, 4, 5, 6, 7, 0, 1, 2],
        ], dtype=np.int32)
        np.testing.assert_allclose(stationary_path_means_prefix(x, indices), x[indices].mean(axis=1))

    def test_guarded_boundary_decisions_match_reference(self):
        rng = np.random.default_rng(91)
        x = rng.normal(size=(53, 20))
        indices = worker.sb_indices(53, 1024, 14, np.random.default_rng(92))
        ref = worker_stats(x, indices)
        for threshold in (0.0, float(np.median(ref)), float(ref[17]), float(ref.max() + 0.1)):
            got, fallback = exceedance_count_guarded(x, indices, threshold)
            self.assertEqual(got, int(np.count_nonzero(ref >= threshold)))
            self.assertGreaterEqual(fallback, 0)
        _, boundary_fallback = exceedance_count_guarded(x, indices, float(ref[17]))
        self.assertGreater(boundary_fallback, 0)

    def test_rejects_malformed_indices(self):
        x = np.ones((4, 2))
        with self.assertRaises(ValueError):
            stationary_path_means_prefix(x, np.array([[0, 1, 4, 3]]))


def worker_stats(x, ix):
    mu = x.mean(axis=0)
    means = x[ix].mean(axis=1)
    return np.maximum(0.0, np.sqrt(x.shape[0]) * np.max(means - mu, axis=1))


if __name__ == "__main__":
    unittest.main()
