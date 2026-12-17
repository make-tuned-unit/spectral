"""Recompute document-only cue search controls, timing checks and all paired estimates."""
from copy import deepcopy
import hashlib
import json
import math
from pathlib import Path
import unittest
from zipfile import ZipFile

from beir_replay import DATA, DRAWS, METRICS
from recurring_score import ARMS, METHODS, audit, combine, rebuild, summarize, votes

DOCS = Path(__file__).resolve().parents[1] / "docs"
ASSETS = DOCS / "assets"


class RecurringTests(unittest.TestCase):
    def test_cue_weight_requires_distinct_supported_positions(self):
        weight = (2 + .8*math.log(3))*math.sqrt(2)*math.sqrt(math.log(5/3))
        term = [2, weight, [[1, True, 0], [2, False, 2]]]
        votes([term], 4, "recognition")
        for broken, rule in [
            ([1, weight, term[2]], "recognition"),
            ([2, weight + .001, term[2]], "recognition"),
            ([2, weight, [[1, True, 0], [1, False, 2]]], "recognition"),
            ([2, weight, [[1, True, 0], [5, False, 2]]], "recognition"),
            ([2, weight, [[1, False, 0], [2, False, 2]]], "recognition"),
            ([2, weight, [[1, True, 0]]], "recognition"),
            (term, "body"),
        ]:
            with self.assertRaises(ValueError):
                votes([broken], 4, rule)

    def test_protection_and_route(self):
        direct, related = [0, 1, 2, 3], [2, 4, 1]
        self.assertEqual(combine(direct, related), [0, 1, 2, 3, 4])
        # Position two scores .75 + .50, just above 6/7 + 3/8.
        self.assertEqual(combine(direct, related, 0)[0], 2)
        self.assertEqual(rebuild([True, direct, []], 5), dict.fromkeys(METHODS, direct))
        arms = [[[], [], direct] for _ in ARMS]
        with self.assertRaisesRegex(ValueError, "TF-IDF"):
            rebuild([True, direct, arms], 5)
        arms[-1] = [[], related, direct]
        with self.assertRaisesRegex(ValueError, "without terms"):
            rebuild([False, direct, arms], 5)
        arms[-1] = [[], [], direct[::-1]]
        with self.assertRaisesRegex(ValueError, "fused"):
            rebuild([False, direct, arms], 5)

    def test_both_live_receipts_and_original_baseline(self):
        direct = [0, 1]
        prior = [["q", [[0, 1]], False, 0, [False, direct, []], None]]
        earlier = [["q", None, [0], None]]
        runs = [["q", [False, direct, [[[], [], direct] for _ in ARMS]],
                 [[5, 1, [0, 1]], [6, 2, [0, 1]]]]]
        self.assertEqual(audit(runs, prior, earlier, 2, False)[-1]["members"], 4)
        for i in range(2):
            wrong = deepcopy(runs)
            wrong[0][-1][i][-1].reverse()
            with self.assertRaisesRegex(ValueError, "receipt"):
                audit(wrong, prior, earlier, 2, False)
        prior[0][-2][1] = [1, 0]
        with self.assertRaisesRegex(ValueError, "direct route"):
            audit(runs, prior, earlier, 2, False)

    def test_saved_report(self):
        report = json.loads((DOCS / "recurring-cues.json").read_bytes())
        text = (DOCS / "RECURRING_CUES.md").read_text()
        saved = ASSETS / "recurring-cues.zip"
        self.assertEqual(hashlib.sha256(saved.read_bytes()).hexdigest(), report["sha256"])
        self.assertEqual(report["draws"], DRAWS)
        sizes = {"scifact-dev": 216, "scifact-test": 300, "nfcorpus-dev": 324, "nfcorpus-test": 323}
        self.assertEqual(set(report["tables"]), set(sizes))
        with (ZipFile(ASSETS / "association-search.zip") as prior,
              ZipFile(ASSETS / "scaled-reviews.zip") as earlier, ZipFile(saved) as archive):
            self.assertCountEqual(archive.namelist(), [k + ".jsonl" for k in sizes])
            for key, n in sizes.items():
                name, split = key.split("-")
                old, sources, rows = [list(map(json.loads, z.open(key + ".jsonl")))
                                      for z in (prior, earlier, archive)]
                labels, runs, novel, check = audit(rows, old, sources, DATA[name][1], split == "dev")
                self.assertEqual(len(runs), n)
                table = summarize(rows, old, labels, runs, novel, check, DRAWS)
                self.assertEqual(table, report["tables"][key])
                means = table["means"]
                cells = [f"{means[m][k]:.4f}" for m in ("direct", "recognition") for k in METRICS[:2]]
                self.assertIn(f"| {key} | {n} | {table['active']} | " + " | ".join(cells) + " |", text)
                if split == "test":
                    for m in METHODS:
                        cells = [f"{means[m][k]:.4f}" for k in METRICS]
                        self.assertIn(f"| {name} | {m} | " + " | ".join(cells) + " |", text)


if __name__ == "__main__":
    unittest.main()
