"""Check the title-review policy and four-policy SQLite replay offline."""
import hashlib
import json
from pathlib import Path
import unittest
from zipfile import ZipFile

from beir_replay import DATA, DRAWS, METRICS
from title_score import METHODS, adjust, audit, summarize
from title_timing import POLICIES, compare, timing

DOCS = Path(__file__).resolve().parents[1] / "docs"
ASSETS = DOCS / "assets"


class TitleTests(unittest.TestCase):
    def test_independent_terms_and_stable_ties(self):
        base = [[2, 2., 2.], [1, 1.5, 1.8], [0, 1.5, 1.5]]
        arm = [1., [1.], [[], [], [0]], [0, 1, 2]]
        self.assertEqual(adjust(base, arm, 3), [[0, 1, 2], [1, 2, 0], [0, 2, 1]])
        self.assertEqual(adjust(base, None, 3), ([2, 1, 0],)*3)
        ties = [[0, 1., 1.], [1, 1., 1.]]
        self.assertEqual(adjust(ties, [.375, [1.], [[0], [0]], [0, 1]], 2)[0], [0, 1])
        for broken in [[.374, [1.], [[], []], [0, 1]],
                       [.4, [.9], [[], []], [0, 1]],
                       [.4, [1.], [[], [0, 0]], [1, 0]],
                       [.4, [1.], [[], [0]], [0, 1]],
                       [.4, [1.], [[], [1]], [1, 0]]]:
            with self.assertRaises(ValueError):
                adjust(ties, broken, 2)

    def test_receipts_and_reused_rankings(self):
        prior = [["q", [[1, 1]], False, 0, [False, [0, 1], [None]*3], [0, 1]]]
        raw = [False, [[0, 2., 2.], [1, 1., 1.]], [None]*3]
        row = ["q", raw, [0, 1]]
        audit(prior, [row], 2, False)
        with self.assertRaisesRegex(ValueError, "wrong receipt"):
            audit(prior, [["q", raw, [1, 0]]], 2, False)
        with self.assertRaisesRegex(ValueError, "prior reviews"):
            audit(prior, [row], 2, False, [{"trace": []}])
        with self.assertRaisesRegex(ValueError, "changed route"):
            audit(prior, [["q", [True, [0, 1], None], [0, 1]]], 2, False)

    def test_rotation_and_timing_validation(self):
        runs = {"a": dict.fromkeys(POLICIES, [0])}
        visits = [[m, 10000, [0]] for m in (0, 1, 3, 2)]
        self.assertEqual(timing([["a", visits]], runs, 1)["members"], 4)
        with self.assertRaisesRegex(ValueError, "rotation"):
            timing([["a", visits[::-1]]], runs, 1)
        visits[0][2] = []
        with self.assertRaisesRegex(ValueError, "receipt"):
            timing([["a", visits]], runs, 1)
        pair = [1, True, [[3, 12000, [0]], [4, 6000, [0]]]]
        self.assertEqual(compare([["a", pair]], runs, 1)["faster"], 1)
        pair[2][1][2] = []
        with self.assertRaisesRegex(ValueError, "prepared receipt"):
            compare([["a", pair]], runs, 1)

    def test_all_frozen_results_and_live_timings(self):
        report = json.loads((DOCS / "title-reviews.json").read_bytes())
        clock = json.loads((DOCS / "title-timing.json").read_bytes())
        article = (DOCS / "TITLE_REVIEWS.md").read_text()
        self.assertEqual(report["draws"], DRAWS)
        self.assertEqual(report["sha256"], "256013512c8c0aa4a24cecdf56741a8d56217bebde970936142ec4066b79b5c4")
        for name, data in [("title-reviews", report), ("title-timing", clock)]:
            digest = hashlib.sha256((ASSETS / (name + ".zip")).read_bytes()).hexdigest()
            self.assertEqual(digest, data["sha256"])
        sizes = {"scifact-dev": 216, "scifact-test": 300, "nfcorpus-dev": 324, "nfcorpus-test": 323}
        self.assertEqual(set(report["tables"]), set(sizes))
        self.assertEqual(set(clock["tables"]), {"scifact", "nfcorpus",
                                               "scifact-prepared", "nfcorpus-prepared"})
        with (ZipFile(ASSETS / "title-reviews.zip") as archive,
              ZipFile(ASSETS / "title-timing.zip") as timed,
              ZipFile(ASSETS / "review-ranks.zip") as controls,
              ZipFile(ASSETS / "association-search.zip") as prior):
            self.assertCountEqual(archive.namelist(), [key + ".jsonl" for key in sizes])
            self.assertCountEqual(timed.namelist(), [k + ".jsonl" for k in clock["tables"]])
            for key, count in sizes.items():
                name, split = key.split("-")
                size = DATA[name][1]
                path = key + ".jsonl"
                dev = split == "dev"
                earlier = list(map(json.loads, prior.open(path)))
                rows = list(map(json.loads, archive.open(path)))
                old = None if dev else map(json.loads, controls.open(path))
                labels, runs, active = audit(earlier, rows, size, dev, old)
                self.assertEqual(len(runs), count)
                table = summarize(earlier, rows, labels, runs, active, DRAWS)
                self.assertEqual(table, report["tables"][key])
                means = table["means"]
                cells = [f"{means[m]['ndcg@10']:.4f}" for m in POLICIES]
                self.assertIn(f"| {key} | {count} | {active} | {table['changed_top10']} | "
                              + " | ".join(cells) + " |", article)
                if not dev:
                    for m in METHODS:
                        cells = [f"{means[m][k]:.4f}" for k in METRICS]
                        self.assertIn(f"| {name} | {m} | " + " | ".join(cells) + " |", article)
                    visits = list(map(json.loads, timed.open(name + ".jsonl")))
                    elapsed = timing(visits, runs, size)
                    self.assertEqual(elapsed, clock["tables"][name])
                    other = name + "-prepared"
                    pairs = list(map(json.loads, timed.open(other + ".jsonl")))
                    second = compare(pairs, runs, size)
                    self.assertEqual(second, clock["tables"][other])
                    for m, values in {**elapsed["times"], **second["times"]}.items():
                        self.assertIn(f"| {name} | {m} | {values['median_ms']:.2f} | "
                                      f"{values['p95_ms']:.2f} |", article)


if __name__ == "__main__":
    unittest.main()
