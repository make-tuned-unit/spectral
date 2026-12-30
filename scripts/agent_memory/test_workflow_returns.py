"""Check independent counts, missing evidence and the one-record review budget."""
from collections import Counter, defaultdict
import unittest

from workflow_returns import audit, nominate, offers, paths, priority, reference, score


class ReturnTests(unittest.TestCase):
    def test_first_matching_path_controls_even_when_the_loop_returns_later(self):
        runs = ["ABXABA", "BAB", "BABAB", "XBC"]
        records = (dict(episode=str(i), role="action", text=a) for i, run in enumerate(runs)
                   for a in run)
        path = ("A", "B")
        table = reference(records, {2: {path}})
        self.assertEqual(table[path], Counter({"A": 1, "X": 1, None: 1}))
        self.assertEqual(priority(table[path], "A"), (1 / 3, 1))
        self.assertEqual(list(paths(tuple("ABABB"))), [tuple("ABB")])

    def test_audit_rejects_missing_invented_or_repeated_evidence(self):
        prefix = tuple("AB")
        table = {prefix: Counter({"A": 1, None: 1})}
        item = dict(span=2, episodes=2, returning=1, unfinished=1, ns=3, materialized_ns=4, control_ns=1)
        row = dict(valid=True, checks=[item])
        self.assertEqual(audit(row, prefix, True, table, defaultdict(list)), {"A": (.5, 1)})
        for bad in [[], [item, item], [dict(item, unfinished=0)], [dict(item, returning=True)],
                    [dict(item, span=1)], [dict(item, episodes=1)], [dict(item, ns=-1)], [dict(item, ns=5)]]:
            with self.assertRaises(ValueError):
                audit(dict(row, checks=bad), prefix, True, table, defaultdict(list))

    def test_review_uses_observed_actions_and_never_displaces_a_shortlist_entry(self):
        exact = {"B": (.5, 1), "A": (.5, 2)}
        self.assertEqual(offers(exact), "A")
        self.assertEqual(offers(dict(exact, B=(.5, 2))), "B")
        self.assertIsNone(offers({"B": (0, 0)}))
        c = Counter()
        latest = Counter({"A": 1, "B": 2})
        score(c, tuple("ABC"), "A", [], exact, latest)
        self.assertEqual(c["shared_path_only"], 1)
        score(c, tuple("ABC"), "A", ["A"], exact, latest)
        self.assertEqual(c["path_recovered"], 1)
        score(c, tuple("ABC"), "C", ["A", "B"], exact, latest)
        self.assertEqual(c["immediate_repeats"], 1)
        self.assertEqual(c["returns"], 2)
        self.assertEqual(c["path_inspections"], 2)
        self.assertEqual(c["returns_outside_three"], 1)

    def test_context_alone_cannot_establish_a_witnessed_return(self):
        choices = nominate({"B": (0., 0), "A": (.1, 2), "X": (.9, 3)},
                           Counter({"A": 1, "B": 10}), {"B": .6, "X": .35, "A": .05}, ["X"])
        self.assertEqual(choices["context"][1], "B")
        self.assertEqual(choices["witnessed"][1], "A")
        self.assertEqual(choices["product"][1], "A")
        self.assertEqual(choices["latest"][1], "B")
        self.assertEqual(choices["path"][1], "A")
