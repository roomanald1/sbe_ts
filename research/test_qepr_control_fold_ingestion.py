from pathlib import Path
import tempfile
import unittest
from datetime import datetime, timezone
from unittest.mock import patch

from research.qepr_control_fold_ingestion import (
    FOLD_PROTOCOL_ID,
    FOLD_PROTOCOL_SHA256,
    PURGE_RULE_ID,
    classify_fold_row,
    ingest_fold_artifact,
)


def ms(value: str) -> int:
    return int(datetime.fromisoformat(value).replace(tzinfo=timezone.utc).timestamp() * 1000)


class FoldEligibilityProjectionTests(unittest.TestCase):
    def base(self, *, year=2024, window=0, decision="2023-10-11T02:40:00", status="eligible_training"):
        cutoff = ms(f"{year}-01-01T00:00:00")
        end = ms(f"{year + 1}-01-01T00:00:00")
        start = ms("2019-01-01T00:00:00") if window == 0 else ms(
            datetime(year, 1, 1, tzinfo=timezone.utc).replace(year=year - window // 12).isoformat()
        )
        decision_ms = ms(decision)
        exit_ms = decision_ms + 900_000
        return {
            "fold_id": f"agent4-{year}-{window}",
            "fold_scheme": "expanding" if window == 0 else "rolling",
            "eval_year": year,
            "window_months": window,
            "training_window_start_ms": start,
            "purge_cutoff_ms": cutoff,
            "purge_rule_id": PURGE_RULE_ID,
            "embargo_rule": "none_in_source_protocol",
            "embargo_duration_ms": None,
            "evaluation_start_ms": cutoff,
            "evaluation_end_ms": end,
            "fold_protocol_id": FOLD_PROTOCOL_ID,
            "fold_protocol_sha256": FOLD_PROTOCOL_SHA256,
            "outcome_id": "a" * 64,
            "role": "actual",
            "config_idx": 22934,
            "source_row": 123,
            "decision_ms": decision_ms,
            "feature_available_ms": decision_ms,
            "entry_ms": decision_ms,
            "causal_exit_ms": exit_ms,
            "outcome_available_ms": exit_ms + 900_000,
            "causal_outcome_available_ms": exit_ms + 900_000,
            "causal_net_return": 0.01,
            "eligibility_status": status,
            "eligibility_reason": None,
        }

    def test_strictly_pre_cutoff_training_row_is_label(self):
        row = self.base()
        self.assertEqual(classify_fold_row(row).partition, "training")

    def test_availability_equal_to_cutoff_fails_closed(self):
        row = self.base()
        cutoff = row["purge_cutoff_ms"]
        row["causal_exit_ms"] = cutoff - 900_000
        row["causal_outcome_available_ms"] = cutoff
        row["outcome_available_ms"] = cutoff
        with self.assertRaisesRegex(ValueError, "strictly before cutoff"):
            classify_fold_row(row)

    def test_unresolved_training_observation_is_excluded_without_label(self):
        row = self.base(status="unresolved")
        row.update(causal_exit_ms=None, outcome_available_ms=None, causal_outcome_available_ms=None,
                   causal_net_return=None, eligibility_reason="producer_status_unresolved")
        self.assertEqual(classify_fold_row(row).partition, "excluded")

    def test_resolved_pre_cutoff_row_with_wrong_disposition_fails_closed(self):
        row = self.base(status="resolved")
        with self.assertRaisesRegex(ValueError, "not marked eligible_training"):
            classify_fold_row(row)

    def test_in_window_row_cannot_claim_outside_training_window(self):
        row = self.base(status="outside_training_window")
        row["eligibility_reason"] = "outside_training_window"
        with self.assertRaisesRegex(ValueError, "incorrectly marked outside_training_window"):
            classify_fold_row(row)

    def test_resolved_late_training_outcome_is_excluded_with_explicit_reason(self):
        row = self.base(status="resolved")
        cutoff = row["purge_cutoff_ms"]
        row["causal_exit_ms"] = cutoff
        row["outcome_available_ms"] = cutoff + 900_000
        row["causal_outcome_available_ms"] = cutoff + 900_000
        disposition = classify_fold_row(row)
        self.assertEqual(disposition.partition, "excluded")
        self.assertEqual(disposition.reason, "outcome_available_at_or_after_purge_cutoff")

    def test_ingestion_rejects_equal_nested_and_ancestor_output_paths_before_validation(self):
        with tempfile.TemporaryDirectory() as td:
            parent = Path(td).resolve()
            producer = parent / "producer"
            producer.mkdir()
            outputs = (producer, producer / "derived", parent)
            for output in outputs:
                with self.subTest(output=output):
                    with patch("research.qepr_control_fold_ingestion._consumer_validate") as validator:
                        with self.assertRaisesRegex(ValueError, "disjoint path tree"):
                            ingest_fold_artifact(
                                producer,
                                output,
                                expected_manifest_sha256="0" * 64,
                                agent4_crosswalk_path=parent / "unused-crosswalk.json",
                                expected_crosswalk_sha256="0" * 64,
                            )
                        validator.assert_not_called()
            self.assertFalse((producer / "derived").exists())

    def test_rolling_prior_window_row_is_excluded(self):
        row = self.base(year=2025, window=12, decision="2023-10-11T02:40:00", status="resolved")
        row["eligibility_reason"] = "outside_training_window"
        self.assertEqual(classify_fold_row(row).partition, "excluded")

    def test_evaluation_row_is_scoring_only(self):
        row = self.base(year=2024, decision="2024-01-01T00:00:00", status="eligible_evaluation")
        self.assertEqual(classify_fold_row(row).partition, "evaluation")

    def test_evaluation_rows_cannot_be_mislabeled_as_training(self):
        row = self.base(year=2024, decision="2024-01-01T00:00:00", status="eligible_training")
        with self.assertRaisesRegex(ValueError, "training disposition assigned to an evaluation"):
            classify_fold_row(row)

    def test_future_feature_availability_is_rejected(self):
        row = self.base()
        row["feature_available_ms"] = row["decision_ms"] + 1
        with self.assertRaisesRegex(ValueError, "feature availability"):
            classify_fold_row(row)

    def test_wrong_protocol_hash_is_rejected(self):
        row = self.base()
        row["fold_protocol_sha256"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "protocol identity/hash"):
            classify_fold_row(row)

    def test_evaluation_exit_must_be_fold_contained(self):
        row = self.base(year=2024, decision="2024-12-31T23:30:00", status="eligible_evaluation")
        row["causal_exit_ms"] = row["evaluation_end_ms"]
        row["causal_outcome_available_ms"] = row["causal_exit_ms"] + 900_000
        row["outcome_available_ms"] = row["causal_outcome_available_ms"]
        with self.assertRaisesRegex(ValueError, "not contained"):
            classify_fold_row(row)


if __name__ == "__main__":
    unittest.main(verbosity=2)
