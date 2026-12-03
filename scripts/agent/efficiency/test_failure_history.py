import contextlib
import io
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import failure_history as fh


class FailureHistoryTests(unittest.TestCase):

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)

        db = patch.object(fh, "DB", self.root / "history.sqlite")
        db.start()
        self.addCleanup(db.stop)

    def log(self, name, pid=123, left=503, line=42):
        path = self.root / name
        path.write_text(
            f"thread 'integration_test' ({pid}) "
            f"panicked at src/test.rs:{line}:5:\n"
            "assertion `left == right` failed\n"
            f"  left: {left}\n"
            " right: 200\n"
        )
        return path

    def record(self, path, rc=101):
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            fh.record(["integration-test"], path, rc)
        return output.getvalue()

    def test_pid_independent_signature(self):
        a = self.log("a.log", pid=123)
        b = self.log("b.log", pid=456)
        self.assertEqual(fh.signature(a)[0], fh.signature(b)[0])

    def test_repeated_failure_escalation(self):
        for pid in (123, 456, 789):
            output = self.record(self.log(f"{pid}.log", pid=pid))
        self.assertIn("Matching failures in 24h: 3", output)
        self.assertIn("DEBUGGING REVIEW REQUIRED", output)

    def test_changed_operand(self):
        self.record(self.log("a.log", left=503))
        output = self.record(self.log("b.log", left=500))
        self.assertIn("left: 503 -> 500", output)

    def test_unchanged_operands(self):
        self.record(self.log("a.log"))
        output = self.record(self.log("b.log"))
        self.assertIn("operands and response unchanged", output)

    def test_changed_location(self):
        self.record(self.log("a.log", line=42))
        output = self.record(self.log("b.log", line=99))
        self.assertIn("New, moved or ambiguous", output)

    def test_success_resets_history(self):
        path = self.log("a.log")
        self.record(path)
        self.record(path)
        self.record(path, rc=0)
        output = self.record(path)
        self.assertIn("Matching failures in 24h: 1", output)
        self.assertNotIn("FAILURE COMPARISON", output)


if __name__ == "__main__":
    unittest.main()
