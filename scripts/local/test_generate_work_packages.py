import contextlib
import importlib.util
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location(
    "generate_work_packages", HERE / "generate_work_packages.py"
)
GENERATOR = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(GENERATOR)


class WorkPackagePlanTests(unittest.TestCase):
    def test_active_plan_generates_twelve_objective_bundles_without_matrix(self):
        with tempfile.TemporaryDirectory() as temp:
            with patch.object(GENERATOR, "CACHE", Path(temp)):
                with patch.object(
                    sys, "argv", ["generate_work_packages.py"]
                ), contextlib.redirect_stdout(io.StringIO()):
                    GENERATOR.main()

            manifests = list(Path(temp).glob("work-packages/*/manifest.json"))
            self.assertEqual(len(manifests), 1)
            manifest = json.loads(manifests[0].read_text())
            self.assertEqual(manifest["package_count"], 12)
            bundle = manifests[0].parent
            self.assertEqual(
                len(list(bundle.glob("WP[0-9][0-9]/requirements.md"))), 12
            )
            for acceptance in bundle.glob("WP*/acceptance.md"):
                content = acceptance.read_text()
                self.assertNotIn("- [ ]", content)
                self.assertNotIn("Acceptance status: NOT_EVALUATED", content)
            self.assertIn(
                "Acceptance", (bundle / "WP01" / "requirements.md").read_text()
            )


if __name__ == "__main__":
    unittest.main()
