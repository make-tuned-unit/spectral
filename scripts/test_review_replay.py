"""Integrity tests independent of the Rust reader and BEIR downloads."""
import copy
import unittest

from review_audit import overlap, summarize
from review_replay import evaluate, METHODS, normalized, reader_input, read_trace


class ReviewReplayTests(unittest.TestCase):
    def setUp(self):
        self.docs = {"z": {"text": "zinc"}, "a": {"text": "apple"}}
        self.queries = {"train": {"text": "Apple!"}, "test": {"text": "apple pie"}}
        self.train = {"train": {"a": 1, "z": 0}}
        self.data = reader_input(self.docs, self.queries, self.train, ["test"], False)
        self.row = {"passage": [1, 0], "nearest": [0, 1],
                    "trace": [[0, 2, 2, 4, [[0, 1.0]]], [1, 1, 3, 3, []]]}

    def read(self):
        return read_trace(self.row, self.data, "test", sorted(self.docs))

    def test_reader_only_sees_training_positives(self):
        self.assertEqual(self.data, {"documents": [["", "apple"], ["", "zinc"]],
                                     "queries": ["apple pie"], "reviews": [["Apple!", [0]]]})
        self.assertEqual(self.read()[0]["reviewed"], ["a", "z"])
        self.assertEqual(self.read()[1], 1)
        with self.assertRaisesRegex(ValueError, "overlap"):
            reader_input(self.docs, self.queries, self.train, ["train"], False)

    def test_omitted_judgment_cannot_support_a_hit(self):
        self.data["reviews"][0][1].clear()
        with self.assertRaisesRegex(ValueError, "unsupported"):
            self.read()

    def test_repeated_question_cannot_vote_twice(self):
        self.data["reviews"].append([" APPLE ", [0]])
        self.row["trace"][0][-1].append([1, 1])
        with self.assertRaisesRegex(ValueError, "repeated"):
            self.read()

    def test_catch_changed_score_rank_reference_and_order(self):
        for position, change in [(0, -1), (1, 1), (2, 1.5), (3, 5), (4, [[1, 1.0]]),
                                 (4, [[0, 0.24]])]:
            row = copy.deepcopy(self.row)
            row["trace"][0][position] = change
            with self.subTest(position=position, change=change), self.assertRaises(ValueError):
                read_trace(row, self.data, "test", sorted(self.docs))
        self.row["trace"].reverse()
        with self.assertRaisesRegex(ValueError, "unsorted"):
            self.read()

    def test_shuffle_preserves_source_inventory_and_evaluation_questions(self):
        train = {f"q{i}": {"a" if i % 2 else "z": 1} for i in range(10)}
        self.queries.update({q: {"text": q} for q in train})
        a, b = [reader_input(self.docs, self.queries, train, ["test"], s) for s in (False, True)]
        self.assertEqual(a["queries"], b["queries"])
        self.assertEqual([r[1] for r in a["reviews"]], [r[1] for r in b["reviews"]])
        self.assertNotEqual(a["reviews"], b["reviews"])

    def test_missing_answers_stay_in_denominator(self):
        runs = {"a": {m: ["d"] for m in METHODS}, "b": {m: [] for m in METHODS}}
        labels = {"a": {"d": 1}, "b": {"d": 1}}
        result = evaluate(runs, labels, {"a"}, draws=0)
        self.assertEqual(result["means"]["reviewed"]["ndcg@10"], 0.5)
        self.assertEqual(result["nonrepeat_ndcg@10"]["reviewed"], 0.0)
        self.assertEqual(result["reviewed_minus_control_ndcg@10"]["passage"]["groups"], 1)
        with self.assertRaisesRegex(ValueError, "missing"):
            evaluate({}, labels, set(), draws=0)

    def test_empty_slice_is_distinct_from_zero_gain(self):
        self.assertIsNone(summarize([])["reviewed"])
        self.assertEqual(normalized("Copper   &  ZINC?"), "copper zinc")
        self.assertEqual(overlap({"a", "b"}, [{"c"}, {"a"}]), 0.5)


if __name__ == "__main__":
    unittest.main()
