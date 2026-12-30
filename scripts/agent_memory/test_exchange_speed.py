import tempfile
import unittest
from pathlib import Path

from exchange_speed import compare, sample
from prepare import pack


class SpeedTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.rows = [dict(key=str(i), linked=linked, ns=100, digest="a" * 64)
                     for i in range(110) for linked in (i % 2 == 0, i % 2 != 0)]

    def save(self, name="test"):
        path = self.root / (name + ".jsonl")
        path.write_text("".join(pack(row) + "\n" for row in self.rows))
        return path

    def test_proof_changes_and_incomplete_runs_fail(self):
        expected, _ = sample(self.save(), None)
        self.rows[-1]["digest"] = "b" * 64
        with self.assertRaisesRegex(ValueError, "proof mismatch"):
            sample(self.save(), expected)
        del self.rows[-1]["digest"]
        with self.assertRaisesRegex(ValueError, "invalid pool digest"):
            sample(self.save(), None)
        self.rows.pop()
        with self.assertRaisesRegex(ValueError, "two searches"):
            sample(self.save(), None)

    def test_inconsistent_or_repeated_keys_fail(self):
        self.rows[0]["key"] = self.rows[2]["key"]
        with self.assertRaisesRegex(ValueError, "duplicate query"):
            sample(self.save(), None)
        self.rows[0]["key"] = "other"
        with self.assertRaisesRegex(ValueError, "inconsistent query order"):
            sample(self.save(), None)

    def test_timings_excluded_and_ten_percent_threshold_is_strict(self):
        for i in range(1, 6):
            self.save(f"{i}-base")
        for row in self.rows:
            row["ns"] = 110 if row["linked"] else 80
        for i in range(1, 6):
            self.save(f"{i}-new")
        summary = compare(self.root, "new")["comparisons"]
        self.assertEqual(summary["linked_p95_ns"]["over_10_percent_slower"], 0)
        self.assertEqual(summary["control_median_ns"]["median_reduction_percent"], 20)


if __name__ == "__main__":
    unittest.main()
