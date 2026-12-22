"""A history, its relevance flags and retrieval results stay in separate scopes."""

import unittest

from score_transfer import measure, scopes
from transfer import turns


def question(index, abstain=False):
    return {
        "question": "literal query",
        "question_id": f"source_{index}" + ("_abs" if abstain else ""),
        "haystack_session_ids": ["answer_5", "answer_5"],
        "answer": "private answer",
        "haystack_sessions": [
            [{"role": "user", "content": "one", "has_answer": True, "name": "answer_5"},
             {"role": "assistant", "content": "two", "has_answer": index == 0}],
            [{"role": "user", "content": "one"}],
        ],
    }


class TransferTests(unittest.TestCase):
    def setUp(self):
        rows = [question(0), question(1, True)]
        self.queries, self.parts, gold = [], [], []
        self.history = list(turns(rows, self.queries, self.parts, gold))
        self.gold = {row["key"]: row for row in gold}

    def test_only_content_role_and_order_are_visible(self):
        self.assertEqual(self.history[0]["text"], "User: one")
        self.assertEqual(self.queries[0]["text"], "literal query")
        self.assertEqual(len({row["episode"] for row in self.history}), 4)
        self.assertEqual(len({row["key"] for row in self.history}), 6)
        public = str([self.queries, self.history, self.parts])
        for token in ["answer_5", "private answer", "source_", "has_answer", "_abs", "name"]:
            self.assertNotIn(token, public)

    def test_population_and_budget_are_checked_separately(self):
        (a, store), (b, other) = list(scopes(self.gold, self.parts, self.history))
        row = measure("test_user", [next(iter(store))], self.gold[a], store)
        self.assertEqual(row["user_primary"], 1)
        self.assertEqual(row["all_primary"], 0.5)
        abstain = measure("test_user", [next(iter(other))], self.gold[b], other)
        self.assertEqual(abstain["abstain"], 1)
        self.assertEqual(abstain["attempted"], 1)
        self.assertEqual(abstain["user_primary"], "")
        self.assertEqual(abstain["all_primary"], "")
        with self.assertRaisesRegex(ValueError, "cross-history"):
            measure("test_user", [next(iter(other))], self.gold[a], store)
        with self.assertRaisesRegex(ValueError, "repeated content"):
            measure("test_user_distinct", [self.history[i]["key"] for i in (0, 2)], self.gold[a], store)
        with self.assertRaisesRegex(ValueError, "non-user"):
            measure("test_user", [self.history[1]["key"]], self.gold[a], store)

    def test_score_refuses_bad_scopes(self):
        for a, b in [(1, 5), (0, 6), (4, 2), (3, 2), (3, 4)]:
            self.parts[0]["rows"], self.parts[1]["rows"] = a, b
            with self.assertRaises(ValueError):
                list(scopes(self.gold, self.parts, self.history))
        self.parts[0]["rows"] = self.parts[1]["rows"] = 3
        self.history[-1]["key"] = self.history[0]["key"]
        with self.assertRaisesRegex(ValueError, "repeated key"):
            list(scopes(self.gold, self.parts, self.history))
