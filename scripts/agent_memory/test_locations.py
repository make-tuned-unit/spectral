"""The cost experiment must reject shortcuts and irregular timing rounds."""
import copy
import unittest

from locations import METHODS, expected, paired_speed, summarize, validate


def trace(ep, text):
    for i, char in enumerate(text):
        for j, (tag, role) in enumerate([("Observation: ", "observation"), ("Action: ", "action")]):
            yield dict(key=f"{ep}-{2*i+j}", episode=ep, text=tag+char,
                       role=role, step=2*i+j)


def query(text):
    events = [("observation", "Observation: " + c) for c in text]
    return {"text": "\n".join(s for _, s in events), "events": events}


class LocationTests(unittest.TestCase):
    def test_independent_oracle_separates_path_and_location_counts(self):
        history = list(trace("c", "XXXZ")) + list(trace("a", "AAAB")) + list(trace("b", "AAB"))
        self.assertEqual(
            expected(history, [query(s) for s in ["AAB", "XXZ", "XZX", "AXZ"]]),
            [["a-6", "b-4"], ["c-6", None], [None, None], [None, None]],
        )

    def test_bad_reports_are_never_timed_as_successes(self):
        witnesses = [["X", None], [None, None]]
        report = {
            "timings": {k: dict(passes=2, wall_ns=124, warm_ns=90) for k in METHODS},
            "setup_ns": {k: 1 for k in ["fixture", "eligible_sql_snapshot", "windows",
                                          "last_additional", "postings_additional", "table_additional"]},
            "order": [METHODS[i] for i in (0, 1, 5, 2, 4, 3)],
            "iteration": 0, "witnesses": witnesses,
        }
        validate(report, 0, witnesses)
        for key, value in [("order", sorted(METHODS)), ("iteration", 1),
                           ("witnesses", [["X", "Y"], [None, None]]), ("timings", {})]:
            with self.assertRaises(ValueError):
                validate(dict(report, **{key: value}), 0, witnesses)
        changed = copy.deepcopy(report)
        changed["timings"][METHODS[0]]["passes"] = 0
        with self.assertRaises(ValueError):
            validate(changed, 0, witnesses)
        with self.assertRaises(ValueError):
            summarize([report]*5, 2)
        stats = summarize([report]*12, 2)
        self.assertEqual(stats["methods"]["rarest_window"]["median_ns_per_query"], 31)
        self.assertEqual(stats["methods"]["ordered_scan"]["paired_95"], [1., 1.])

    def test_paired_ratios_use_whole_process_repetitions(self):
        stats = paired_speed([2, 4, 6, 8, 10, 12] * 2, [1, 2, 3, 4, 5, 6] * 2)
        self.assertEqual(stats["geomean_ratio_to_location"], 2)
        self.assertEqual(stats["paired_95"], [2., 2.])
        self.assertEqual(stats["location_faster"], 12)
