"""Reconstruct scoped review promotion counts and both timed receipt checks."""
import copy
import hashlib
import json
from pathlib import Path
import unittest
from zipfile import ZipFile

from review_reads import promotions, summarize
from title_timing import DATA, SIZES, runs_for

DOCS = Path(__file__).resolve().parents[1] / "docs"
ASSETS = DOCS / "assets"


class ReviewReads(unittest.TestCase):
    def test_pool_boundaries_and_no_title_route(self):
        base = [[i, 1., 2.] for i in range(4)]
        ranks = [11, 12, 22, 23]
        old = {"trace": [[i, r, 1., 2., []] for i, r in enumerate(ranks)]}
        raw = [False, base, [None]*3]
        self.assertEqual(promotions(raw, old), (3, 1))
        raw[-1][-1] = [.5, [1.], [[]]*4, [0, 1, 2, 3]]
        self.assertEqual(promotions(raw, old), (0, 0))
        self.assertIsNone(promotions([True, [], None], {}))
        old["trace"][3][1] = 11
        with self.assertRaisesRegex(ValueError, "passage ranks"):
            promotions(raw, old)
        old["trace"][0][3] = 1.1
        with self.assertRaisesRegex(ValueError, "snapshot"):
            promotions(raw, old)

    def test_stale_or_incomplete_replay_rejected(self):
        runs = {"a": {"recognition": [0]}}
        before = [["a", [100, False, [[3, 1200, [0]], [4, 1000, [0]]]]]]
        after = copy.deepcopy(before)
        after[0][1][1] = True
        old = [{"trace": [[0, 35, 1., 2., []]]}]
        records = [["a", [False, [[0, 1., 2.]], [None]*3], [0]]]
        result = summarize(before, after, runs, 1, records, old)
        self.assertEqual(result["formerly_retried"]["queries"], 1)
        with self.assertRaisesRegex(ValueError, "prepared fallback"):
            summarize(before, before, runs, 1, records, old)
        with self.assertRaisesRegex(ValueError, "prior reuse"):
            summarize(after, after, runs, 1, records, old)
        after[0][1][2][1][2] = []
        with self.assertRaisesRegex(ValueError, "prepared receipt"):
            summarize(before, after, runs, 1, records, old)

    def test_published_replays(self):
        report = json.loads((DOCS / "review-reads.json").read_bytes())
        path = ASSETS / "review-reads.zip"
        article = (DOCS / "REVIEW_READS.md").read_text()
        self.assertEqual(hashlib.sha256(path.read_bytes()).hexdigest(), report["sha256"])
        self.assertEqual(set(report["tables"]), set(SIZES))
        with (ZipFile(ASSETS / "association-search.zip") as previous,
              ZipFile(ASSETS / "title-reviews.zip") as titles,
              ZipFile(ASSETS / "review-ranks.zip") as controls, ZipFile(path) as archive):
            self.assertCountEqual(archive.namelist(), [
                f"{n}-{stage}.jsonl" for n in SIZES for stage in ("before", "after")])
            for n in SIZES:
                runs = runs_for(n, previous, titles)
                key = n + "-test.jsonl"
                before = list(map(json.loads, archive.open(n + "-before.jsonl")))
                after = list(map(json.loads, archive.open(n + "-after.jsonl")))
                table = summarize(before, after, runs, DATA[n][1],
                                  map(json.loads, titles.open(key)), map(json.loads, controls.open(key)))
                self.assertEqual(table, report["tables"][n])
                self.assertEqual(table["after"]["reused"], table["eligible"])
                self.assertEqual(table["before"]["reused"] + table["formerly_retried"]["queries"],
                                 table["eligible"])
                for stage in ("before", "after"):
                    row = table[stage]
                    timing = row["times"]
                    cells = [f"{timing[m][k]:.2f}" for m in ("fresh", "prepared")
                             for k in ("median_ms", "p95_ms")]
                    self.assertIn(f"| {n} | {stage} | {row['reused']} / {table['eligible']} | "
                                  + " | ".join(cells) + " |", article)


if __name__ == "__main__":
    unittest.main()
