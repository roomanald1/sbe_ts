from __future__ import annotations

import unittest

import numpy as np

from qepr_support_intersection_scan import intersect_packed, summarize_packed


class SupportIntersectionTests(unittest.TestCase):
    def test_packed_intersection_and_geometry(self):
        a = np.array([1, 1, 0, 1, 1, 1, 0, 1, 1], dtype=bool)
        b = np.array([1, 0, 0, 1, 1, 0, 0, 1, 1], dtype=bool)
        packed = intersect_packed(None, a)
        packed = intersect_packed(packed, b)
        self.assertEqual(summarize_packed(packed, len(a)), {
            "common_days": 5,
            "first_common_day_index": 0,
            "last_common_day_index": 8,
            "common_segments": 3,
        })

    def test_zero_common_support_is_explicit(self):
        packed = intersect_packed(None, np.array([1, 0, 1], dtype=bool))
        packed = intersect_packed(packed, np.array([0, 1, 0], dtype=bool))
        self.assertEqual(summarize_packed(packed, 3), {
            "common_days": 0,
            "first_common_day_index": None,
            "last_common_day_index": None,
            "common_segments": 0,
        })


if __name__ == "__main__":
    unittest.main()
