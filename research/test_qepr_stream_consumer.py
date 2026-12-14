from __future__ import annotations

import unittest

import numpy as np

from qepr_stream_consumer import (
    consume_batches,
    daily_trade_partial,
    normalize_and_validate_batch,
)


class StreamConsumerTests(unittest.TestCase):
    def test_unresolved_legacy_timestamps_normalize_to_null_with_warning(self):
        columns = {
            "trial_id": np.asarray(["t1"]),
            "status": np.asarray(["unresolved"]),
            "decision_time_ms": np.asarray([1000], dtype=np.int64),
            "available_time_ms": np.asarray([1000], dtype=np.int64),
            "last_observable_time_ms": np.asarray([2000], dtype=np.int64),
        }
        normalized, warnings = normalize_and_validate_batch(columns, record_kind="trial")
        self.assertTrue(np.isnan(normalized["outcome_available_time_ms"][0]))
        self.assertTrue(np.isnan(normalized["outcome_resolved_at_ms"][0]))
        self.assertEqual(warnings["legacy_absent_nullable:outcome_available_time_ms"], 1)
        self.assertEqual(normalized["last_observable_time_ms"][0], 2000)

    def test_resolved_trade_cannot_hide_missing_outcome_times(self):
        columns = {
            "status": np.asarray(["resolved"]),
            "decision_time_ms": np.asarray([1000]),
            "available_time_ms": np.asarray([1000]),
            "net_return": np.asarray([0.01]),
        }
        with self.assertRaisesRegex(ValueError, "outcome_available_time_ms absent"):
            normalize_and_validate_batch(columns, record_kind="trade")

    def test_unresolved_trade_return_is_not_fabricated(self):
        columns = {
            "status": np.asarray(["unresolved"]),
            "decision_time_ms": np.asarray([1000]),
            "available_time_ms": np.asarray([1000]),
            "outcome_available_time_ms": np.asarray([np.nan]),
            "outcome_resolved_at_ms": np.asarray([np.nan]),
            "net_return": np.asarray([np.nan]),
        }
        normalized, _ = normalize_and_validate_batch(columns, record_kind="trade")
        self.assertTrue(np.isnan(normalized["net_return_or_pnl"][0]))

    def test_future_features_are_rejected(self):
        columns = {
            "status": np.asarray(["eligible"]),
            "decision_time_ms": np.asarray([1000]),
            "available_time_ms": np.asarray([1001]),
        }
        with self.assertRaisesRegex(ValueError, "not available at decision"):
            normalize_and_validate_batch(columns, record_kind="trial")

    def test_daily_partials_are_vectorized_and_mergeable(self):
        day = 86_400_000
        batch = {
            "config_id": np.asarray(["a", "a", "b", "a"]),
            "status": np.asarray(["resolved"] * 4),
            "outcome_resolved_at_ms": np.asarray([1000, 2000, 1000, day + 1000]),
            "net_pnl": np.asarray([2.0, -1.0, 5.0, 3.0]),
            "entry_notional": np.asarray([10.0, 20.0, 25.0, 30.0]),
        }
        partial = daily_trade_partial(batch)
        result = {
            (str(config), int(date)): (float(pnl), float(notional), int(count))
            for config, date, pnl, notional, count in zip(
                partial.config_ids, partial.utc_day, partial.net_pnl_sum,
                partial.entry_notional_sum, partial.resolved_trade_count,
            )
        }
        self.assertEqual(result[("a", 0)], (1.0, 30.0, 2))
        self.assertEqual(result[("b", 0)], (5.0, 25.0, 1))
        self.assertEqual(result[("a", 1)], (3.0, 30.0, 1))

    def test_consumer_emits_each_batch_without_accumulating_rows(self):
        emitted = []
        batches = [
            {"status": np.asarray(["resolved"]), "decision_time_ms": np.asarray([1000]),
             "available_time_ms": np.asarray([1000])},
            {"status": np.asarray(["unresolved"]), "decision_time_ms": np.asarray([2000]),
             "available_time_ms": np.asarray([2000])},
        ]
        summary = consume_batches(batches, columns=[], record_kind="trial", emit=emitted.append)
        self.assertEqual(summary.row_count, 2)
        self.assertEqual(summary.batch_count, 2)
        self.assertEqual(summary.maximum_batch_rows, 1)
        self.assertEqual(summary.resolved_rows, 1)
        self.assertEqual(summary.unresolved_rows, 1)
        self.assertEqual(len(emitted), 0)  # trial census is not trade return aggregation


if __name__ == "__main__":
    unittest.main()
