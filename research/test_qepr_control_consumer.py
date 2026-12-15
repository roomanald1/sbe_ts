"""Read-only consumer integration checks against the completed v3 run."""
import os
from pathlib import Path
import unittest

from qepr_control_consumer import (
    audit_pair_artifact,
    iter_pair_records,
    load_bound_manifest,
    sha256_file,
    validate_pair_record,
    validate_reuse_index,
)


RUN_ROOT = Path(os.environ.get(
    "QEPR_CONTROL_RUN_ROOT",
    "/home/ronnie/qepr/runs/qepr-independent-controls-20261214-v3",
))
MANIFEST_SHA = "e8e7f7e34890195afcee2952d0dbe8121b5a2e893254ba4458eb2649738fbc97"
CONTRACT_SHA = "13fb834a6a82cfc836f7065a66bd09e2b8004ef848f6c434d48191b42dd3c937"
CONTRACT_PATH = Path(__file__).parent / "contracts/qepr-simulation-artifact-v1.md"


@unittest.skipUnless((RUN_ROOT / "run_manifest.json").is_file(), "v3 matched-control artifact not mounted")
class V3ConsumerIntegrationTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.manifest, cls.report = load_bound_manifest(
            RUN_ROOT,
            expected_manifest_sha256=MANIFEST_SHA,
            contract_path=CONTRACT_PATH,
            expected_contract_sha256=CONTRACT_SHA,
            verify_payload_hashes=False,
        )

    def test_manifest_contract_protocol_and_dependency_bindings(self):
        self.assertEqual(self.report.manifest_sha256, MANIFEST_SHA)
        self.assertEqual(self.report.contract_sha256, CONTRACT_SHA)
        self.assertEqual(self.manifest["schema"], "qepr.matched-control-run.v1")
        self.assertEqual(self.manifest["matching_protocol_sha256"], "7f23e3717efeed4beb67e4c33198f8d37927ec9fd9facb8d6e15e75164be7e14")
        self.assertFalse(self.manifest["production_equivalence"])
        self.assertIn("transfer", self.manifest["simulation_policy"]["geometry"])
        self.assertEqual(len(self.manifest["artifacts"]), 5_549)
        self.assertEqual(len(self.manifest["shards"]), 80)
        reuse = validate_reuse_index(RUN_ROOT, self.manifest)
        self.assertEqual(reuse["rows"], self.manifest["reuse_index"]["rows"])
        self.assertEqual(
            reuse["assignment_uses"],
            self.manifest["totals"]["strict_controls_simulated"]
            + self.manifest["totals"]["relaxed_controls_simulated"],
        )

    def test_pair_schema_hash_row_count_and_outcome_accounting(self):
        artifact = self.manifest["artifacts"][0]
        digest, size = sha256_file(RUN_ROOT / artifact["path"])
        self.assertEqual(digest, artifact["sha256"])
        self.assertEqual(size, artifact["bytes"])
        audit = audit_pair_artifact(RUN_ROOT, self.manifest, artifact)
        self.assertEqual(audit.rows, artifact["rows"])
        self.assertEqual(audit.errors, [])
        self.assertGreater(audit.assignments, 0)
        self.assertEqual(audit.missing_actual_decision_time, audit.rows)
        self.assertEqual(audit.missing_actual_feature_availability, audit.rows)

        rows = list(iter_pair_records(RUN_ROOT, artifact))
        for row in rows:
            issues = validate_pair_record(row, manifest=self.manifest, config_id=artifact["config_id"])
            self.assertEqual(set(issues), {
                "actual decision time unavailable; causal actual-side timing cannot be validated",
                "actual feature availability unavailable; causal actual-side timing cannot be validated",
            })
        unresolved = [
            control
            for row in rows
            for control in row["control_assignments"]
            if control["outcome_status"] != "resolved"
        ]
        self.assertTrue(unresolved)
        self.assertTrue(all(
            control["net_return"] is None and control["outcome_available_time_ms"] is None
            for control in unresolved
        ))

    def test_retrospective_future_candidates_and_common_draw_reuse(self):
        first_rows = {}
        duplicate_keys = 0
        identical_draws = 0
        future_count = 0
        artifacts = self.manifest["artifacts"][:24]
        for artifact in artifacts:
            for row in iter_pair_records(RUN_ROOT, artifact):
                key = (row["actual_opportunity_id"], row["matching_mode"])
                ids = [item["control_assignment_id"] for item in row["control_assignments"]]
                if key in first_rows:
                    duplicate_keys += 1
                    self.assertEqual(ids, first_rows[key])
                    identical_draws += 1
                else:
                    first_rows[key] = ids
                future_count += sum(
                    item["control_decision_time_ms"] > row["actual_entry_time_ms"]
                    for item in row["control_assignments"]
                )
        self.assertGreater(duplicate_keys, 0)
        self.assertEqual(identical_draws, duplicate_keys)
        self.assertGreater(future_count, 0)
        self.assertTrue(self.manifest["methodology"]["retrospective_future_control_candidates_allowed"])


if __name__ == "__main__":
    unittest.main(verbosity=2)
