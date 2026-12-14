from __future__ import annotations

import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import numpy as np

import qepr_binary_outcome_reader as reader
from qepr_binary_outcome_reader import OUT_DTYPE, iter_record_batches, summarize_shard


class BinaryOutcomeReaderTests(unittest.TestCase):
    def test_authoritative_record_layout_streams_bounded_slices(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "fixture.bin"
            records = np.zeros(5, dtype=OUT_DTYPE)
            records["config_idx"] = [0, 0, 1, 1, 1]
            records["source_row"] = [3, 4, 3, 4, 5]
            records["status"] = [0, 0, 1, 2, 3]
            records["net_return"] = [0.1, 0.2, np.nan, np.nan, np.nan]
            records.tofile(path)

            batches = list(iter_record_batches(path, batch_records=2))
            self.assertEqual([len(batch) for batch in batches], [2, 2, 1])
            self.assertTrue(all(batch.dtype == OUT_DTYPE for batch in batches))
            summary = summarize_shard(path, batch_records=2)
            self.assertEqual(summary.records, 5)
            self.assertEqual(summary.status_counts, {0: 2, 1: 1, 2: 1, 3: 1})
            self.assertEqual(summary.finite_net_returns, 2)

    def test_truncated_binary_record_fails_closed(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "truncated.bin"
            path.write_bytes(b"x" * (OUT_DTYPE.itemsize + 1))
            with self.assertRaisesRegex(ValueError, "not divisible"):
                list(iter_record_batches(path, batch_records=1))

    def test_outcome_scan_requires_accepted_combined_handover(self):
        with patch("sys.argv", ["reader", "--scan-shard", "0"]), patch.object(
            reader, "validate_handover", return_value={"handover_complete": False}
        ):
            with self.assertRaisesRegex(SystemExit, "combined base-plus-delta census"):
                reader.main()


if __name__ == "__main__":
    unittest.main()
