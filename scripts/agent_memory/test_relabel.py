"""A correct final location does not excuse a missing or spurious witness."""

from copy import deepcopy
import unittest
from prepare import renumbered
from relabel import Oracle, signature


def events(*texts):
    return [["observation", "Observation: " + s] for s in texts]


def example():
    history = []
    for ep, last in [("same", "3"), ("other", "4")]:
        for i, (_, text) in enumerate(events("drawer 3", "wait", "open " + last)):
            history.append(dict(key=f"{ep}{i}", episode=ep, step=2*i, role="observation", text=text))
            history.append(dict(key=f"{ep}a{i}", episode=ep, step=2*i + 1,
                                role="action", text="Action: check"))
    oracle = Oracle(history)
    query = events("drawer 900001", "wait", "open 900001")
    query = {"events": query, "text": "\n".join(v for _, v in query)}
    label = dict(episode="same", steps=[0, 1, 2], origin="same2", skipped=0,
                 rotated=False, variant="consistent")
    answers = {"pattern_independent": [], "pattern_independent_path": [], "pattern_bound": ["same2"],
               "pattern_bound_path": ["same2"], "ordered_scan": []}
    first = ["same0", "same1", "same2", "samea2"]
    proof = {"pattern_bound": [first], "pattern_independent": [first, ["other0", "other1", "other2", "othera2"]]}
    return oracle, query, label, proof, answers


class RenumberingTests(unittest.TestCase):
    def test_replacement_preserves_relationships_within_the_changed_step(self):
        original = events("drawers 1, 1 and 3", "drawer 4", "drawer 1 and 1 near 3")
        before = deepcopy(original)
        pairs = dict(renumbered(original))
        self.assertEqual(before, original)
        self.assertEqual(pairs["consistent"][0][1], "Observation: drawers 900001, 900001 and 900002")
        self.assertEqual(pairs["changed"][2][1], "Observation: drawer 900000 and 900000 near 900002")
        lines = [v for _, v in pairs["consistent"]]
        different = [v for _, v in pairs["changed"]]
        for mode in ["shape", "step"]:
            self.assertEqual(signature(lines, mode), signature(different, mode))
        self.assertNotEqual(signature(lines, "window"), signature(different, "window"))
        self.assertEqual(len(list(renumbered(events("drawer 1 and 1", "drawer 2", "open")))), 1)
        with self.assertRaises(ValueError):
            list(renumbered(events("drawer 900000")))

    def test_independent_lookup_audits_each_path_and_certainty(self):
        oracle, query, label, proof, predictions = example()
        lines, change = oracle.validate_cues(query, label)
        self.assertTrue(change)
        verified = dict(predictions)
        self.assertEqual(len(oracle.verify(lines, verified, proof)), 1)
        self.assertEqual(verified["canonical_lookup"], ["same2"])
        self.assertEqual(verified["shape_lookup"], [])
        for bad in [[], [*proof["pattern_bound"]] * 2, [["same0", "same1", "same2", "othera2"]]]:
            with self.assertRaisesRegex(ValueError, "wrong structural paths"):
                oracle.verify(lines, dict(predictions), {**proof, "pattern_bound": bad})
        with self.assertRaisesRegex(ValueError, "endpoint"):
            oracle.verify(lines, {**predictions, "pattern_independent": ["same2"]}, proof)
        with self.assertRaisesRegex(ValueError, "path certainty"):
            oracle.verify(lines, {**predictions, "pattern_bound_path": []}, proof)

    def test_changed_number_can_have_a_real_alternative(self):
        oracle, query, label, _, _ = example()
        label["variant"] = "changed"
        with self.assertRaisesRegex(ValueError, "wrong relabeling"):
            oracle.validate_cues(query, label)
        query["events"][-1][1] = "Observation: open 900000"
        query["text"] = "\n".join(s for _, s in query["events"])
        lines, _ = oracle.validate_cues(query, label)
        self.assertEqual([p[2] for p in oracle.expected(lines, "window")], ["other2"])


if __name__ == "__main__":
    unittest.main()
