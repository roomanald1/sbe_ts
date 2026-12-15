from __future__ import annotations

import json
import unittest
from pathlib import Path

from qepr_finite_mc_calibration_v2 import method_fingerprint
from qepr_finite_mc_v2_coordinator import (
    KERNEL,
    METHODOLOGY,
    WORKER,
    result_is_compatible,
    sha,
    task_plan,
)


class FiniteCoordinatorCompatibilityTests(unittest.TestCase):
    def test_exact_result_bindings_are_required_for_reuse(self):
        task = task_plan("pilot-null")[0]
        spec_path = Path(
            "/home/ronnie/qepr/agent2-validation/v1/research-infra/stats/"
            "wrc-robust-block-iut-v1.json"
        )
        scenario = json.loads(spec_path.read_text())["calibration"]["holdout_null_cells"][task["cell"]]
        alternative = {"positive_candidates": 0, "shift_innovation_sd": 0.0}
        scenario_sha = __import__("hashlib").sha256(
            json.dumps({"scenario": scenario, "alternative": alternative},
                       sort_keys=True, separators=(",", ":")).encode()
        ).hexdigest()
        source_sha, kernel_sha, methodology_sha = sha(WORKER), sha(KERNEL), sha(METHODOLOGY)
        method_sha = method_fingerprint(task["namespace"], alternative, methodology_sha,
                                        scenario_sha, source_sha, kernel_sha)
        result = {
            "schema": "qepr-wrc-finite-budget-v2-cell-result",
            "status": "diagnostic_only", "scenario": scenario,
            "alternative": alternative, "namespace": task["namespace"],
            "outer_replicates": 1, "rows": [{"replicate": 0}],
            "source_sha256": source_sha, "kernel_sha256": kernel_sha,
            "methodology_spec_sha256": methodology_sha,
            "scenario_sha256": scenario_sha, "method_sha256": method_sha,
        }
        self.assertTrue(result_is_compatible(result, task))
        for key, bad_value in (("namespace", "wrong"), ("method_sha256", "0" * 64),
                               ("kernel_sha256", "0" * 64)):
            bad = dict(result)
            bad[key] = bad_value
            self.assertFalse(result_is_compatible(bad, task), key)


if __name__ == "__main__":
    unittest.main()
