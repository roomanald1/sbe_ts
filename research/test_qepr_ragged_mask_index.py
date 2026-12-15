from __future__ import annotations

import unittest
import hashlib
import json
import tempfile
from pathlib import Path

import numpy as np

from qepr_ragged_mask_index import load_row_mapping, signature


class RaggedMaskIndexTests(unittest.TestCase):
    def test_signature_is_exact_and_reports_coverage_geometry(self):
        a = signature(np.array([False, True, True, False, True], dtype=bool))
        b = signature(np.array([False, True, True, False, True], dtype=bool))
        c = signature(np.array([True, False, True, False, True], dtype=bool))
        self.assertEqual(a, b)
        self.assertNotEqual(a[0], c[0])
        self.assertEqual(a[1:], (3, 1, 4, 2))

    def test_all_invalid_mask_is_not_reinterpreted_as_zero_activity(self):
        mask_sha, valid, first, last, runs = signature(np.zeros(17, dtype=bool))
        self.assertEqual(len(mask_sha), 64)
        self.assertEqual((valid, first, last, runs), (0, None, None, 0))

    def test_explicit_row_mapping_handles_non_row_order_jsonl(self):
        payload = (b'{"row":1,"config_idx":20}\n'
                   b'{"row":0,"config_idx":10}\n')
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "configs.jsonl"
            path.write_bytes(payload)
            rows = load_row_mapping(path, hashlib.sha256(payload).hexdigest(), 2)
            self.assertEqual([row["config_idx"] for row in rows], [10, 20])
            with self.assertRaises(RuntimeError):
                load_row_mapping(path, "0" * 64, 2)


if __name__ == "__main__":
    unittest.main()
