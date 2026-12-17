"""Audit scaled review support, title votes, archived ablations and every receipt."""
from copy import deepcopy
import hashlib
import json
from pathlib import Path
import unittest
from zipfile import ZipFile

from beir_replay import DATA, DRAWS, METRICS
from scaled_reviews import METHODS, audit, rebuild, summarize

DOCS = Path(__file__).resolve().parents[1] / "docs"
ASSETS = DOCS / "assets"


class ScaledReviews(unittest.TestCase):
    def test_new_source_needs_a_witness_and_a_direct_match(self):
        direct = list(range(100))
        base = [[d, 1., 1.] for d in direct]
        profile = [1., [1.], [[] for d in direct], direct]
        original = [False, base, [None, None, profile]]
        evidence = [[d, 1., []] for d in direct] + [[100, .01, [[0, 1.]]]]
        winners = [100] + direct[:-1]
        raw = [evidence, winners, [[0]] + [[] for d in direct[:-1]], winners]

        def check(row):
            return rebuild(row, original, direct, 101, 2, [{100}, {2}])

        self.assertEqual(check(raw), (direct, winners, winners))
        for witnesses in ([[0, 1.], [0, 1.]], [[0, .2]], [[0, 1.1]], [[1, 1.]], [[-1, 1.]], []):
            broken = deepcopy(raw)
            broken[0][-1][-1] = witnesses
            with self.assertRaises(ValueError):
                check(broken)
        broken = deepcopy(raw)
        broken[0][-1][1] = 0
        with self.assertRaisesRegex(ValueError, "source"):
            check(broken)
        for position, value, error in [(1, direct, "scaled shortlist"),
                                       (2, [[0]] * 100, "title evidence changed"),
                                       (3, direct, "title order")]:
            broken = deepcopy(raw)
            broken[position] = value
            with self.assertRaisesRegex(ValueError, error):
                check(broken)

    def test_inactive_route_and_both_receipts_must_match(self):
        prior = [["q", [[0, 1]], False, 0, [False, [0, 1], [None]*3], [0, 1]]]
        raw = [False, [[0, 2., 2.], [1, 1., 1.]], [None]*3]
        previous = [["q", raw, [0, 1]]]
        visits = [[3, 5, [0, 1]], [4, 2, [0, 1]]]
        rows = [["q", None, [0], [1, True, visits]]]

        def check(items):
            return audit(items, prior, previous, 2, 1, False)

        self.assertEqual(check(rows)[2]["members"], 4)
        for i in range(2):
            broken = deepcopy(rows)
            broken[0][-1][-1][i][-1].pop()
            with self.assertRaisesRegex(ValueError, "receipt"):
                check(broken)
        for i, value, error in [(1, [], "activation"), (2, [], "overlap"),
                                (3, [1, False, visits], "reuse")]:
            broken = deepcopy(rows)
            broken[0][i] = value
            with self.assertRaisesRegex(ValueError, error):
                check(broken)

    def test_full_report(self):
        article = (DOCS / "SCALED_REVIEWS.md").read_text()
        report = json.loads((DOCS / "scaled-reviews.json").read_bytes())
        training = json.loads((DOCS / "association-search.json").read_bytes())["tables"]
        saved = ASSETS / "scaled-reviews.zip"
        self.assertEqual(hashlib.sha256(saved.read_bytes()).hexdigest(), report["sha256"])
        self.assertEqual(report["draws"], DRAWS)
        self.assertEqual(set(report["tables"]), set(training))
        with (ZipFile(ASSETS / "association-search.zip") as prior,
              ZipFile(ASSETS / "title-reviews.zip") as previous, ZipFile(saved) as archive):
            self.assertCountEqual(archive.namelist(), [k + ".jsonl" for k in training])
            for key, info in training.items():
                path = key + ".jsonl"
                name, part = key.split("-")
                earlier, titles, rows = [list(map(json.loads, z.open(path)))
                                          for z in (prior, previous, archive)]
                count = info["training"]
                labels, runs, check = audit(rows, earlier, titles, DATA[name][1], count, part == "dev")
                self.assertEqual(len(runs), info["questions"])
                table = summarize(rows, earlier, labels, runs, check, DRAWS)
                self.assertEqual({"training": count, **table}, report["tables"][key])
                means = table["means"]
                cells = [f"{means[m][k]:.4f}" for m in ("v1", "v2") for k in METRICS[:2]]
                self.assertIn(f"| {key} | {len(rows)} | {table['active']} | "
                              + " | ".join(cells) + " |", article)
                if part == "test":
                    for method in METHODS:
                        cells = [f"{means[method][k]:.4f}" for k in METRICS]
                        self.assertIn(f"| {name} | {method} | " + " | ".join(cells) + " |", article)


if __name__ == "__main__":
    unittest.main()
