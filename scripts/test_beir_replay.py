import hashlib
import json
import zipfile
from pathlib import Path
import math
import unittest

import beir_replay as beir
import routing_replay as routing


class EvaluationTests(unittest.TestCase):
    def test_routing_validates_raw_offsets_before_self_filtering(self):
        fixed = [json.dumps({"bm25": [], "tfidf": [1, 0], "passage": [0, 1]})]
        labels = {"q": {"gold": 1}}
        keys = ["q", "gold"]
        rows = [json.dumps({"route": "tfidf", "offsets": [1, 0]})]
        runs, routes = routing.verify(rows, fixed, keys, labels)
        self.assertEqual(routes, {"tfidf": 1})
        self.assertEqual(runs["q"]["routed"], ["gold"])
        for route, offsets in [("tfidf", [0, 1]), ("oracle", []), ("tfidf", [True, 0])]:
            bad = [json.dumps({"route": route, "offsets": offsets})]
            with self.assertRaises(ValueError):
                routing.verify(bad, fixed, keys, labels)
        with self.assertRaises(ValueError):
            routing.verify([], fixed, keys, labels)

    def test_routing_keeps_losses_and_missing_references(self):
        labels = {"a": {"a1": 1}, "b": {"missing": 1}, "c": {"c1": 1}}
        runs = {q: {m: [] for m in (*beir.METHODS, "routed")} for q in labels}
        runs["a"]["routed"] = runs["a"]["tfidf"] = ["a1"]
        runs["c"]["passage"] = ["c1"]
        report = routing.score(runs, labels, 0)
        self.assertAlmostEqual(report["means"]["routed"]["ndcg@10"], 1 / 3)
        delta = report["routed_minus_fixed_ndcg@10"]["passage"]
        self.assertEqual([delta[k] for k in ("wins", "ties", "losses")], [1, 1, 1])

    def test_published_route_counts_and_averages(self):
        root = Path(__file__).resolve().parents[1] / "docs"
        followup = json.loads((root / "routing-results.json").read_text())
        original = json.loads((root / "beir-results.json").read_text())
        results = followup["collections"]
        self.assertEqual(set(results), set(beir.DATA))
        for name, result in results.items():
            base = original["collections"][name]
            self.assertEqual(result["baseline_sha256"], base["rankings_sha256"])
            self.assertEqual(result["archive_sha256"], beir.DATA[name][0])
            self.assertEqual(sum(result["routes"].values()), beir.DATA[name][2])
            for m in beir.METHODS:
                self.assertEqual(result["means"][m], base["means"][m])
                pair = result["routed_minus_fixed_ndcg@10"][m]
                self.assertEqual(sum(pair[k] for k in ("wins", "losses", "ties")), base["queries"])
        for m, value in followup["macro_ndcg@10"].items():
            mean = sum(c["means"][m]["ndcg@10"] for c in results.values()) / len(results)
            self.assertAlmostEqual(value, mean, delta=0.0000001)

    def test_grade_and_denominator(self):
        scores = beir.metrics(["missing", "low", "high"], {"high": 2, "low": 1, "other": 1})
        expected = (1 / math.log2(3) + 1) / (2 + 1 / math.log2(3) + 0.5)
        self.assertAlmostEqual(scores["ndcg@10"], expected)
        self.assertEqual(scores["mrr@10"], 0.5)
        self.assertEqual(scores["recall@100"], 2 / 3)

    def test_empty_and_cutoffs(self):
        labels = {"gold": 1}
        self.assertEqual(sum(beir.metrics([], labels).values()), 0)
        result = beir.metrics([str(i) for i in range(99)] + ["gold"], labels)
        self.assertEqual(result, {"ndcg@10": 0, "mrr@10": 0, "recall@100": 1})
        self.assertEqual(beir.metrics([str(i) for i in range(100)] + ["gold"], labels)["recall@100"], 0)

    def test_no_id_or_metadata_leak(self):
        docs = {"id": {"title": "heading", "text": "body", "metadata": {"gold": 1}}}
        queries = {"q": {"text": "question", "metadata": {"answer": "id"}}}
        data = beir.payload(docs, queries, ["q"])
        self.assertEqual(data, {"documents": [["heading", "body"]], "queries": ["question"]})

    def test_filter_identical_and_reject_invalid_runs(self):
        def row(ids):
            return json.dumps({m: ids for m in beir.METHODS})

        docs = [str(i) for i in range(101)]
        runs = beir.decode([row(list(range(101)))], docs, ["0"])
        self.assertEqual(runs["0"]["passage"], docs[1:])
        for rows in ([], ["{}"], [row([0, 0])], [row([True])], [row([-1])],
                     [row([101])], [row([0])] * 2):
            with self.assertRaises(ValueError):
                beir.decode(rows, docs, ["0"])

    def test_missing_document_still_contributes_to_denominators(self):
        labels = {"a": {"missing": 1}, "b": {"present": 1}}
        runs = {q: {m: ["present"] for m in beir.METHODS} for q in labels}
        scores = beir.summarize(runs, labels, 0)
        for method in scores["means"].values():
            self.assertTrue(all(x == 0.5 for x in method.values()))

    def test_published_rankings(self):
        docs = Path(__file__).resolve().parents[1] / "docs"
        report = json.loads((docs / "beir-results.json").read_text())
        self.assertEqual(report["bootstrap_draws"], beir.DRAWS)
        self.assertEqual(report["seed"], beir.SEED)
        self.assertEqual(set(report["collections"]), set(beir.DATA))
        with zipfile.ZipFile(docs / "assets/beir-ranks.zip") as archive:
            for name, (sha, size, n) in beir.DATA.items():
                r = report["collections"][name]
                raw = archive.read(f"{name}-test.jsonl")
                self.assertEqual(hashlib.sha256(raw).hexdigest(), r["rankings_sha256"])
                self.assertEqual((r["archive_sha256"], r["documents"], r["queries"]), (sha, size, n))
                self.assertEqual(r["split"], "test")
                self.assertEqual(len(raw.splitlines()), n)
                for diff in r["passage_minus_baseline_ndcg@10"].values():
                    self.assertEqual(diff["wins"] + diff["ties"] + diff["losses"], n)
                # Validate offsets without embedding any dataset text or IDs.
                beir.decode(raw.splitlines(), range(size), range(size, size + n))

    def test_cluster_and_empty_query(self):
        labels = {"a": {"x": 1}, "b": {"x": 1}, "c": {"z": 1}}
        runs = {q: {m: [] for m in beir.METHODS} for q in labels}
        runs["a"]["passage"] = ["x"]
        out = beir.summarize(runs, labels, 1000)
        self.assertEqual(out, beir.summarize(runs, labels, 1000))
        diff = out["passage_minus_baseline_ndcg@10"]["bm25"]
        self.assertEqual(diff["groups"], 2)
        self.assertEqual(diff["ties"], 2)
        self.assertAlmostEqual(diff["delta"], 1 / 3)
        self.assertEqual(diff["paired_95pct"], [0.0, 0.5])


if __name__ == "__main__":
    unittest.main()
