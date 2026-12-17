"""Check eligibility, routing, live receipts and archived results for reviewed cues."""
from copy import deepcopy
import hashlib
import json
import math
from pathlib import Path
import unittest
from zipfile import ZipFile

from beir_replay import DRAWS, METRICS
from reviewed_cues import METHODS, VISITS, audit, eligible_hits, rebuild, receipt, summarize

DOCS = Path(__file__).resolve().parents[1] / "docs"
ASSETS = DOCS / "assets"


class ReviewedCueTests(unittest.TestCase):
    def test_proof_before_secondary_rank(self):
        direct = list(range(100))
        reviewed = [1, 0] + direct[2:]
        valid = [[101, None], [100, [101, 101, .1]], [0, [1, 2, 1.]]]

        def eligible(hits):
            return eligible_hits(hits, direct, reviewed, 103, {0: 1.})

        self.assertEqual(eligible(valid), [100, 0])
        for wrong in ([[0, None]], [[0, [1, 1, 1.]]], [[0, [1, 2, .5]]],
                      [[0, [102, 2, 1.]]], [[101, [101, 101, math.nan]]],
                      valid + [[102, [101, 102, .2]]], valid + [[102, [102, 101, .1]]],
                      valid + [[102, [102, 102, .2]]], valid + [[101, None]]):
            with self.assertRaises(ValueError):
                eligible(wrong)

    def test_branch_and_promotion(self):
        base = list(range(100))
        old = dict(v2=base, direct=base)
        weight = 3.6 * math.sqrt(2) * math.sqrt(math.log(101 / 3))
        terms = [[2, weight, [[1, True, 0], [2, True, 0]]]]
        related = [[101, None], [100, [101, 101, .1]]]
        # After filtering, the first eligible secondary ties the seventh direct hit.
        merged = base[:7] + [100] + base[7:99]
        raw = [False, base, terms, related, merged]
        self.assertEqual(rebuild(raw, False, None, old, 102), (merged, merged, False, True))
        self.assertEqual(rebuild([True, *raw[1:4], base], False, [[], base], old, 102),
                         (merged, base, True, False))
        self.assertEqual(rebuild(None, True, None, old, 102), (base, base, False, False))
        for broken in (None, [True, *raw[1:]], [*raw[:-1], base], [False, base, [], related, merged]):
            with self.assertRaises(ValueError):
                rebuild(broken, False, None, old, 102)

    def test_every_receipt_and_activation(self):
        live = [1000, True, [False, True], [[7, 5, [1, 2]], [8, 9, [1, 3]], [9, 3, [1, 3]]]]

        def check(row):
            return receipt(row, 0, False, False, True, dict(v2=[1, 2], joint=[1, 3]), 4,
                           {m: [] for m in VISITS.values()})

        self.assertEqual(check(live), (1000, 6))
        for i in range(3):
            wrong = deepcopy(live)
            wrong[3][i][2].reverse()
            with self.assertRaisesRegex(ValueError, "receipt"):
                check(wrong)
        for field, wrong in enumerate([0, False, [True, False], live[3][::-1]]):
            modified = deepcopy(live)
            modified[field] = wrong
            with self.assertRaises(ValueError):
                check(modified)

    def test_saved_report(self):
        report = json.loads((DOCS / "reviewed-cues.json").read_bytes())
        text = (DOCS / "REVIEWED_CUES.md").read_text()
        saved = ASSETS / "reviewed-cues.zip"
        self.assertEqual(hashlib.sha256(saved.read_bytes()).hexdigest(), report["sha256"])
        self.assertEqual(report["draws"], DRAWS)
        sizes = {"scifact-dev": 216, "scifact-test": 300, "nfcorpus-dev": 324, "nfcorpus-test": 323}
        self.assertEqual(set(report["tables"]), set(sizes))
        with ZipFile(saved) as archive:
            self.assertCountEqual(archive.namelist(), [k + ".jsonl" for k in sizes])
            for key, n in sizes.items():
                rows = list(map(json.loads, archive.open(key + ".jsonl")))
                self.assertEqual(len(rows), n)
                table = summarize(*audit(rows, ASSETS, key), DRAWS)
                self.assertEqual(table, report["tables"][key])
                means = table["means"]
                cells = [f"{means[m][k]:.4f}" for m in ("v2", "joint") for k in METRICS[:2]]
                self.assertIn(f"| {key} | {n} | {table['titles']} | {table['recurring']} | "
                              + " | ".join(cells) + " |", text)
                if key.endswith("-test"):
                    for m in METHODS:
                        cells = [f"{means[m][k]:.4f}" for k in METRICS]
                        self.assertIn(f"| {key.split('-')[0]} | {m} | " + " | ".join(cells) + " |", text)


if __name__ == "__main__":
    unittest.main()
