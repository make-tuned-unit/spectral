import unittest

from failure_report import WORKFLOW, action_errors, exchange_order, explicit_counts, literal


class FailureReportTests(unittest.TestCase):
    def test_no_fragments_defaults_or_uncited_duplicates(self):
        for value, text in [(5, "50"), (12, "12.50"), (50, "12.50"), (7, "-7"),
                            ("AB", "ABC"), (True, "True"), (None, "None")]:
            self.assertFalse(literal(value, text))
        self.assertTrue(literal(-7, "Offset -7."))
        self.assertTrue(literal("AB", "Choose AB."))
        call = {"arguments": {"key": "AB", "n": 7, "other": False, "skip": 3},
                "grounding_info": {field: {"type": "default" if field == "skip" else "explicit"}
                                   for field in ["key", "n", "other", "skip", "absent"]}}
        counts = explicit_counts(call, "Choose 7", {"a": "AB", "b": "AB"},
                                 {"returned_both": ["a", "b"], "unlabeled": ["c"]})
        self.assertEqual(counts["explicit"], 4)
        self.assertEqual(counts["in_query"], 1)
        self.assertEqual(counts["unsupported_or_missing"], 2)
        self.assertEqual(counts["copyable"], 1)
        self.assertEqual(counts["returned_both"], 1)
        self.assertEqual(counts["unlabeled"], 0)

    def test_order_probe_never_admits_an_extra_candidate(self):
        stage = {"packed": ["b", "c", "d"], "exchange": [["other"], ["d"], ["b"]]}
        self.assertEqual(exchange_order(stage), ["d", "b", "c"])
        self.assertEqual(stage["packed"], ["b", "c", "d"])
        stage["exchange"] = [["other"]]
        self.assertEqual(exchange_order(stage), stage["packed"])

    def test_repeat_needs_a_past_action_and_top_three_is_separate(self):
        queries = {"a": {"events": [["action", "pay"], ["action", "check"]]},
                   "b": {"events": [["observation", "pay"]]}}
        answers = {"a": {WORKFLOW: ["check", "pay"], "logistic": ["pay"]},
                   "b": {WORKFLOW: [], "logistic": []}}
        report = action_errors(queries, {k: {"expected": "pay"} for k in queries}, answers)
        d = report["decisions"]
        self.assertEqual((d["repeat"], d["new"], d["missed"]), (1, 1, 2))
        self.assertEqual((d["available_at_2_or_3"], d["also_missed_by_logistic"]), (1, 1))


if __name__ == "__main__":
    unittest.main()
