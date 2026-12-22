import unittest
from speed import ORDERS, receipt, summarize


def row(i, before, after):
    def data(ns):
        return {"unit": "ms per request", "queries": 12, "input": "q", "answers": {"text": "reply"}, "wall_ns": ns}

    return {"order": list(ORDERS[i % 2]), "before": data(before), "after": data(after)}


class PairedTimings(unittest.TestCase):
    def test_processes_are_paired_even_when_repeats_are_noisy(self):
        got = summarize([row(0, [24, 25, 24], [12, 1, 12]), row(1, [72], [36])])
        self.assertAlmostEqual(got["paired_geomean_speedup"], 2)
        self.assertEqual(got["paired_95"], [2, 2])
        self.assertAlmostEqual(got["before_ms"], 4 / 1e6)

    def test_different_outputs_do_not_get_a_speedup(self):
        for field in ("input", "answers", "queries"):
            pair = row(1, [30], [2])
            pair["after"][field] = "different"
            result = summarize([row(0, [20], [2]), pair])
            self.assertFalse(result["equivalent"])
            self.assertNotIn("paired_geomean_speedup", result)

    def test_maintenance_excludes_only_first_report(self):
        r = {"shape": "mixed", "records": 4, "wall_ns": [100, 40, 90], "answers": {"memory_count": 4}}
        self.assertEqual(receipt(r, "mixed", 4, 2)["wall_ns"], [40, 90])
        with self.assertRaises(ValueError):
            receipt(r, "mixed", 4, 3)
        with self.assertRaises(ValueError):
            receipt(r, "common", 4, 2)

    def test_verification_queries_do_not_divide_build_or_edit_time(self):
        for name in ("docs_build", "docs_batch", "docs_one"):
            sample = {"shape": name, "records": 128, "input": "a" * 64, "wall_ns": [5_000_000],
                      "queries": 1, "answers": {"delivered": "x"*64, "scores": "y"*64,
                                              "lengths": [12]*12}}
            data = receipt(sample, name, 128, 1)
            pairs = [{"order": list(order), "before": data, "after": data} for order in ORDERS]
            result = summarize(pairs)
            self.assertEqual(result["after_ms"], 5)
            self.assertNotIn("request", result["unit"])
            sample["queries"] = 12
            with self.assertRaises(ValueError):
                receipt(sample, name, 128, 1)

    def test_unpaired_runs_are_rejected(self):
        with self.assertRaises(ValueError):
            summarize([row(0, [1], [1])])
        with self.assertRaises(ValueError):
            summarize([row(0, [1], [1]), row(0, [1], [1])])


if __name__ == "__main__":
    unittest.main()

