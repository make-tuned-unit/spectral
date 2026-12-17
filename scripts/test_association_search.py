"""Verify every association replay from archived offsets without the BEIR text."""
import hashlib
import json
from pathlib import Path
import unittest
from zipfile import ZipFile

from association_run import ARMS, training
from association_score import audit, rebuild, summarize
from beir_replay import DATA, DRAWS, payload

DOCS = Path(__file__).resolve().parents[1] / "docs"


class AssociationChecks(unittest.TestCase):
    def test_no_test_labels_in_reader_and_no_bodies_in_training(self):
        docs = {"a": {"title": "first", "text": "body"}, "z": {"title": "last", "text": "text"}}
        queries = {q: {"text": "ask " + q} for q in ("one", "two", "test")}
        train = {"one": {"a": 1, "z": 0}, "two": {"z": 1}}
        a = training(docs, queries, train, False)
        b = training(docs, queries, train, True)
        self.assertEqual(set(a), {"titles", "examples"})
        self.assertEqual(a["titles"], ["first", "last"])
        self.assertEqual(dict(a["examples"]), {"ask one": [0], "ask two": [1]})
        self.assertEqual(dict(b["examples"]), {"ask one": [1], "ask two": [0]})
        search = payload(docs, queries, {"test": {"a": 1}})
        self.assertEqual(search, payload(docs, queries, {"test": {"z": 1}}))
        self.assertEqual(set(search), {"documents", "queries"})
        self.assertEqual(search["queries"], ["ask test"])

    def test_union_ties_and_malformed_predictions(self):
        def row(merged, weight=1.0, long=False):
            return [long, [0, 1], [None, None, [weight, 1, 2, [2, 1], merged]]]

        good = [1, 0, 2]
        self.assertEqual(rebuild(row(good), 3)["recognition"], good)
        self.assertEqual(rebuild(row(good), 3)["literal"], [0, 1])
        for broken in [row([1, 2, 0]), row([1, 1]), row([1, 0]), row([1, 0, 3]),
                       row(good, 1.01), row(good, long=True), row(good, float("nan"))]:
            with self.assertRaises(ValueError):
                rebuild(broken, 3)

    def test_live_receipts_and_baseline_are_checked_separately(self):
        row = ["q", [[0, 1]], False, 0, [False, [0, 1], [None]*3], [0, 1]]
        old = ["q", [[0, 1]], -1, [[[0], [0], [0, 1]], []], None, [0, 1]]
        audit([row], 2, [old])
        with self.assertRaisesRegex(ValueError, "delivery mismatch"):
            audit([row[:-1]+[[0]]], 2, [old])
        old[3][0][2].reverse()
        with self.assertRaisesRegex(ValueError, "baseline changed"):
            audit([row], 2, [old])

    def test_all_rankings_intervals_and_article(self):
        files = DOCS / "assets"
        path = files / "association-search.zip"
        report = json.loads((DOCS / "association-search.json").read_bytes())
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        self.assertEqual(digest, "20e345de10085074ae7f3e8f7b5dd9f5ebea82982c9bc4d3a2ac45cfc82f9abe")
        self.assertEqual(report["sha256"], digest)
        self.assertEqual(report["draws"], DRAWS)
        article = (DOCS / "ASSOCIATION_SEARCH.md").read_text()
        sizes = {"scifact-dev": (593, 216), "scifact-test": (809, 300),
                 "nfcorpus-dev": (2590, 324), "nfcorpus-test": (2590, 323)}
        self.assertEqual(set(report["tables"]), set(sizes))
        with ZipFile(path) as archive, ZipFile(files / "response-search.zip") as previous:
            self.assertCountEqual(archive.namelist(), [key + ".jsonl" for key in sizes])
            for key, (fit, count) in sizes.items():
                name, split = key.split("-")
                table = report["tables"][key].copy()
                self.assertEqual(table.pop("training"), fit)
                hashes = table.pop("profiles")
                self.assertEqual(set(hashes), set(ARMS))
                self.assertEqual(len(set(hashes.values())), 3)
                for h in hashes.values():
                    self.assertRegex(h, r"^[0-9a-f]{64}$")
                rows = list(map(json.loads, archive.open(key + ".jsonl")))
                self.assertEqual(len(rows), count)
                old = None if split == "dev" else map(json.loads, previous.open(name + ".jsonl"))
                labels, runs = audit(rows, DATA[name][1], old)
                self.assertEqual(table, summarize(rows, labels, runs, DRAWS))
                cells = [f"{table['means'][m]['ndcg@10']:.4f}" for m in ("direct", *ARMS)]
                self.assertIn(f"| {key} | {count} | " + " | ".join(cells) + " |", article)


if __name__ == "__main__":
    unittest.main()
