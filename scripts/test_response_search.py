"""Verify archived BEIR response retrieval, without access to any document text."""
import hashlib
import json
from pathlib import Path
import unittest
from zipfile import ZipFile

import response_search as reader


DOCS = Path(__file__).resolve().parents[1] / "docs"


class ResponseSearchChecks(unittest.TestCase):
    def test_ranker_sees_no_topic_ids_or_labels(self):
        docs = {"opaque": {"title": "a", "text": "b"}, "private-key": {"text": "c"}}
        queries = {"q": {"text": "first. second."}}
        for shuffled in [True, False]:
            _, a = reader.reader_input(docs, queries, {"q": {"opaque": 1}}, shuffled)
            _, b = reader.reader_input(docs, queries, {"q": {"private-key": 1}}, shuffled)
            self.assertEqual(a, b)
            self.assertEqual(set(json.loads(a)), {"documents", "queries"})
            self.assertEqual(json.loads(a)["queries"], ["first. second."])
            self.assertCountEqual(json.loads(a)["documents"], [["a","b"], ["","c"]])

    def test_reorder_only_the_prefix_then_remove_self(self):
        base = list(range(101))
        reversed_top = base[:32][::-1]
        row = [[base] * 3, [reversed_top] * 5]
        observed = reader.decode(row, 101)
        self.assertEqual(observed["response"], reversed_top + base[32:])
        record = ["query-a", [[17, 1]], 31, row, None, reversed_top[:11]]
        _, runs = reader.rank_rows([record], 101)
        self.assertEqual(runs["query-a"]["response"], reversed_top[1:] + base[32:])
        record[-1] = base[:11]
        with self.assertRaisesRegex(ValueError, "live receipt"):
            reader.rank_rows([record], 101)
        for broken in [base[:30], base[:31]+[31.0], base[:31]+[30], base[:31]+[32]]:
            with self.assertRaises(ValueError):
                reader.decode([[base]*3, [broken]*5], 101)

    def test_topic_partition_and_unmodified_short_query(self):
        self.assertEqual(reader.development("topic-1"), reader.development("topic-2"))
        actual = reader.decode([[[0], [1,0], [2,1]], []], 3)
        for method in ("routed", *reader.CONTROLS):
            self.assertEqual(actual[method], [2,1])

    def test_archive_and_report(self):
        path = DOCS / "assets/response-search.zip"
        self.assertEqual(hashlib.sha256(path.read_bytes()).hexdigest(),
                         "fe7238c317bd01bdd9b45df1171bd2d620f8a8b60e12b13bebf9e3a5c3037039")
        with ZipFile(path) as archive:
            report = reader.report(archive)
        self.assertEqual(report, json.loads((DOCS / "response-search.json").read_bytes()))
        article = (DOCS / "RESPONSE_SEARCH.md").read_text()
        for name, table in report["tables"].items():
            self.assertEqual(table["means"]["routed"]["recall@100"],
                             table["means"]["response"]["recall@100"])
            cells = [f"{table['means'][k]['ndcg@10']:.4f}" for k in
                     ("bm25","tfidf","passage","routed","length","literal","response")]
            self.assertIn(f"| {name} | {table['queries']:,} | " + " | ".join(cells) + " |", article)
        self.assertEqual(report["tables"]["remaining"]["response_minus"]["routed"]["groups"], 136)
        self.assertEqual(report["tables"]["development"]["response_minus"]["routed"]["groups"], 53)
        # Require the initial three readers to reproduce the original study.
        first = json.loads((DOCS / "beir-results.json").read_bytes())
        for name in reader.DATA:
            for k in reader.METHODS:
                self.assertEqual(report["tables"][name]["means"][k],
                                 first["collections"][name]["means"][k])


if __name__ == "__main__":
    unittest.main()
