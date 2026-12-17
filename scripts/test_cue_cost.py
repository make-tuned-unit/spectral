"""Check paired reads and independently reconstruct the saved latency tables."""
from collections import Counter
from copy import deepcopy
import hashlib
import json
from pathlib import Path
import unittest
from zipfile import ZipFile

from beir_replay import DATA, DRAWS
from cue_cost import METHODS, SIZES, compare_passes, controls, extraction, verify_before, verify_visit, visit_order

DOCS = Path(__file__).resolve().parents[1] / "docs"
ASSETS = DOCS / "assets"


class CueCostTests(unittest.TestCase):
    def test_balanced_visits(self):
        orders = [visit_order(i) for i in range(6)]
        for order in orders + list(zip(*orders)):
            self.assertCountEqual(order, METHODS.keys())
        pairs = Counter((a, b) for order in orders for a, b in zip(order, order[1:]))
        self.assertEqual(pairs, Counter((a, b) for a in METHODS for b in METHODS if a != b))

    def test_receipts_reuse_and_promotions(self):
        run = {"direct": [0, 1, 2], "recurring": [0, 1, 3], "v2": [2, 0, 1], "joint": [2, 0, 3]}
        reads = {"recurring": (3, 3), "joint": (3, 1)}
        old = [[5, 11, run["direct"]], [6, 20, run["recurring"]]]
        verify_before(0, old, run, 4)
        with self.assertRaises(ValueError):
            verify_before(1, old, run, 4)
        usage, deliveries = [], []
        for method in visit_order(0):
            usage.append([3 if method in (10, 11) else 0, int(method in (6, 9, 10, 11))])
            deliveries.append([method, 7, run[METHODS[method].removeprefix("indexed_")]])
        live = [11, 22, usage, deliveries]
        self.assertEqual(verify_visit(0, live, run, reads, 4, set())[0], (11, 22))
        with self.assertRaisesRegex(ValueError, "wrong cue reuse"):
            verify_visit(0, live, run, reads, 4, {2})
        partial = deepcopy(live)
        for visit in partial[2]:
            if visit[0]:
                visit[0] -= 1
        verify_visit(0, partial, run, reads, 4, {2})
        for i in range(6):
            for group, field, value in [(2, 0, 4), (2, 1, 3), (3, 1, 0), (3, 2, [1, 0, 3])]:
                changed = deepcopy(live)
                changed[group][i][field] = value
                with self.assertRaises(ValueError):
                    verify_visit(0, changed, run, reads, 4, set())

    def test_timed_extraction_checks_both_prefix_and_all_eight_calls(self):
        samples = [[bool(i), 2 if i else 5, i * 3] for i in (0, 1, 1, 0, 1, 0, 0, 1)]
        probe = [[0, 2, 1], samples]
        self.assertEqual(extraction(0, probe, probe[0], 4), {"fresh": 5, "indexed": 2})
        empty = [[], [[cached, ns, 0] for cached, ns, _ in samples]]
        self.assertEqual(extraction(0, empty, [], 4), {"fresh": 5, "indexed": 2})
        with self.assertRaises(ValueError):
            extraction(1, probe, probe[0], 4)
        with self.assertRaises(ValueError):
            extraction(0, probe, [0, 1, 2], 4)
        samples[-1][2] = 2
        with self.assertRaises(ValueError):
            extraction(0, probe, probe[0], 4)
        samples.pop()
        with self.assertRaises(ValueError):
            extraction(0, probe, probe[0], 4)

    def test_saved_latency_and_rankings(self):
        report = json.loads((DOCS / "cue-cost.json").read_bytes())
        text = (DOCS / "CUE_COST.md").read_text()
        saved = ASSETS / "cue-cost.zip"
        self.assertEqual(hashlib.sha256(saved.read_bytes()).hexdigest(), report["sha256"])
        self.assertEqual(report["draws"], DRAWS)
        self.assertEqual(set(report["tables"]), set(SIZES))
        with ZipFile(saved) as archive:
            self.assertCountEqual(archive.namelist(), [k + "-test.jsonl" for k in SIZES])
            for name in SIZES:
                rows = list(map(json.loads, archive.open(name + "-test.jsonl")))
                self.assertEqual(len(rows), DATA[name][2])
                table = compare_passes(rows, name, controls(ASSETS, name), DRAWS,
                                       report["tables"][name]["changed_texts"])
                self.assertEqual(table, report["tables"][name])
                for m, times in table["times"].items():
                    self.assertIn(f"| {name} | {m} | {times['median_ms']:.3f} | {times['p95_ms']:.3f} |", text)
                for m, data in table["readers"].items():
                    self.assertIn(f"| {name} | {m} | {data['queries_with_text']} | {data['texts']} | "
                                  f"{data['secondary_before']} | {data['secondary_after']} |", text)


if __name__ == "__main__":
    unittest.main()
