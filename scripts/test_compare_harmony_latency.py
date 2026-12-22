import json
import tempfile
import unittest
from pathlib import Path

from compare_harmony_latency import compare, read_run


def row(qid, ns=100):
    return dict(question_id=qid, turns=500, hits=40, deliveries=["hits"], traces=["trace"],
                first_ns=ns * 5, warm_ns=[ns, ns, ns * 20])


class ComparisonTests(unittest.TestCase):
    def test_pairing_by_id_and_median_per_history(self):
        before = {"a": row("a"), "b": row("b", 400)}
        after = {"b": row("b", 200), "a": row("a", 50)}
        before["a"]["traces"].append("tied-witness")
        report = compare(before, after)
        self.assertEqual(report["warm"]["median_paired_speedup"], 2)
        self.assertEqual(report["warm"]["after_median_ms"], 125 / 1e6)
        self.assertEqual(report["unstable_traces_before"], 1)
        self.assertFalse(report["changed_or_unstable_deliveries"])

    def test_delivery_and_witness_failures_are_separate(self):
        before = {"a": row("a"), "b": row("b")}
        after = {"a": row("a"), "b": row("b")}
        after["a"]["deliveries"] = ["changed"]
        after["b"]["traces"].append("other")
        report = compare(before, after)
        self.assertEqual(report["changed_or_unstable_deliveries"], ["a"])
        self.assertEqual(report["unstable_traces_after"], ["b"])

    def test_rejects_incomplete_or_duplicate_runs(self):
        with self.assertRaises(ValueError):
            compare({"a": row("a")}, {})
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "run.jsonl"
            path.write_text((json.dumps(row("a")) + "\n") * 2)
            with self.assertRaises(ValueError):
                read_run([path])
