import sqlite3
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import rollout_index


class RolloutDeduplicationTests(unittest.TestCase):

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)

        patcher = patch.object(
            rollout_index, "DB",
            Path(self.tmp.name) / "test.sqlite"
        )
        patcher.start()
        self.addCleanup(patcher.stop)

        self.db = rollout_index.connect()
        self.addCleanup(self.db.close)

        session = "12345678-1234-1234-1234-123456789abc"
        name = f"rollout-2026-12-04T08-00-00-{session}.jsonl"

        self.active = f"/sessions/{name}"
        self.archive = f"/archived_sessions/{name}"
        self.other = self.active.replace(
            session, "87654321-1234-1234-1234-123456789abc"
        )

    def add(self, path, offset, payload="{}"):
        self.db.execute(
            "INSERT INTO events VALUES (?, ?, ?, ?, ?)",
            (path, offset, "2026-12-04T08:00:00Z",
             "token_count", payload)
        )

    def count(self):
        return self.db.execute(
            "SELECT COUNT(*) FROM unique_events"
        ).fetchone()[0]

    def test_identical_copies(self):
        self.add(self.active, 0)
        self.add(self.archive, 0)
        self.assertEqual(self.count(), 1)

    def test_partial_archive(self):
        self.add(self.active, 0)
        self.add(self.active, 100)
        self.add(self.archive, 0)
        self.assertEqual(self.count(), 2)

    def test_unique_events_in_both_copies(self):
        self.add(self.active, 0)
        self.add(self.archive, 0)
        self.add(self.active, 100)
        self.add(self.archive, 200)
        self.assertEqual(self.count(), 3)

    def test_ambiguous_shifted_offsets_preserved(self):
        self.add(self.active, 100)
        self.add(self.archive, 200)
        self.assertEqual(self.count(), 2)

    def test_repeated_identical_events_preserved(self):
        self.add(self.active, 0)
        self.add(self.active, 100)
        self.add(self.archive, 100)
        self.assertEqual(self.count(), 2)

    def test_separate_sessions(self):
        self.add(self.active, 0)
        self.add(self.other, 0)
        self.assertEqual(self.count(), 2)

    def test_conflicting_payloads_preserved(self):
        self.add(self.active, 0, '{"value":1}')
        self.add(self.archive, 0, '{"value":2}')
        self.assertEqual(self.count(), 2)


class RolloutCleanupTests(RolloutDeduplicationTests):

    def prepare_paths(self):
        root = Path(self.tmp.name)
        self.active = str(root / self.active.lstrip("/"))
        self.archive = str(root / self.archive.lstrip("/"))

        archive = Path(self.archive)
        archive.parent.mkdir(parents=True)
        archive.touch()

        for path in (self.active, self.archive):
            self.db.execute(
                "INSERT INTO files VALUES (?, ?, ?, ?, ?)",
                (path, 1, 1, 100, 1)
            )

    def cleanup(self):
        self.db.commit()
        return rollout_index.prune_duplicate_paths(self.db)

    def test_cleanup_duplicate_missing_path(self):
        self.prepare_paths()
        self.add(self.active, 0)
        self.add(self.archive, 0)

        self.assertEqual(self.cleanup(), (1, 1))
        self.assertEqual(self.count(), 1)
        self.assertEqual(self.cleanup(), (0, 0))

    def test_cleanup_preserves_unmatched_history(self):
        self.prepare_paths()
        self.add(self.active, 0)
        self.add(self.active, 100)
        self.add(self.archive, 0)

        self.assertEqual(self.cleanup(), (0, 0))
        self.assertEqual(self.count(), 2)

    def test_cleanup_preserves_existing_files(self):
        self.prepare_paths()
        active = Path(self.active)
        active.parent.mkdir(parents=True)
        active.touch()

        self.add(self.active, 0)
        self.add(self.archive, 0)

        self.assertEqual(self.cleanup(), (0, 0))
        self.assertTrue(active.exists())

    def test_cleanup_preserves_conflicting_records(self):
        self.prepare_paths()
        self.add(self.active, 0, '{"value":1}')
        self.add(self.archive, 0, '{"value":2}')

        self.assertEqual(self.cleanup(), (0, 0))
        self.assertEqual(self.count(), 2)


if __name__ == "__main__":
    unittest.main()
