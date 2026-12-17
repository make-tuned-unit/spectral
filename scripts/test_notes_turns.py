import hashlib
import io
import json
import tempfile
import unittest
import zipfile
from pathlib import Path

import notes_turns as notes


def archive(folder, name, qrels):
    path = Path(folder) / f"{name}.zip"
    with zipfile.ZipFile(path, "w") as z:
        z.writestr(f"{name}/corpus.jsonl", "\n".join(json.dumps(d) for d in [
            {"_id": "b", "title": "Bee", "text": "honey"},
            {"_id": "a", "title": "", "text": "ant"},
        ]))
        z.writestr(f"{name}/queries.jsonl", "\n".join(json.dumps(q) for q in [
            {"_id": "q2", "text": "who makes honey"},
            {"_id": "q1", "text": "small insect"},
        ]))
        z.writestr(f"{name}/qrels/dev.tsv", qrels)
    return path


class NotesTurnsTests(unittest.TestCase):
    def test_a_note_that_does_not_fit_is_skipped(self):
        costs = {"a": 4000, "b": 3000, "c": 1500, "d": 600}
        self.assertEqual(notes.fit(["a", "b", "c", "d"], costs), ["a", "c"])
        self.assertEqual(notes.fit(["b", "d", "c"], costs, limit=2), ["b", "d"])
        self.assertEqual(notes.fit(["a"], {"a": 6001}), [])

    def test_cost_counts_the_saved_note(self):
        collection = {"documents": [["a", "", "ant"], ["e", "Été", "x"]]}
        self.assertEqual(notes.cost(collection), {"a": 6, "e": 9})

    def test_reading_checks_and_hides_nothing_but_judgments(self):
        with tempfile.TemporaryDirectory() as folder:
            path = archive(folder, "toy", "query-id\tcorpus-id\tscore\nq1\ta\t1\nq2\tb\t2\n")
            digest = hashlib.sha256(path.read_bytes()).hexdigest()
            data = {"toy": (digest, 2, {"development": ("dev", 2)})}
            collection, qrels = notes.read(path, "toy", "development", data)
            self.assertEqual(collection["documents"], [["a", "", "ant"], ["b", "Bee", "honey"]])
            self.assertEqual(collection["queries"], [["q1", "small insect"], ["q2", "who makes honey"]])
            self.assertEqual(qrels, {"q1": {"a": 1}, "q2": {"b": 2}})
            with self.assertRaises(ValueError):
                notes.read(path, "toy", "development", {"toy": ("0" * 64, 2, {"development": ("dev", 2)})})
            bad = archive(folder, "bad", "query-id\tcorpus-id\tscore\nq1\tmissing\t1\n")
            digest = hashlib.sha256(bad.read_bytes()).hexdigest()
            with self.assertRaises(ValueError):
                notes.read(bad, "bad", "development", {"bad": (digest, 2, {"development": ("dev", 1)})})

    def test_score_pairs_each_query(self):
        collection = {
            "documents": [["a", "", "x" * 3000], ["b", "", "x" * 3000], ["c", "", "x" * 10]],
            "queries": [["q1", "?"], ["q2", "?"]],
        }
        qrels = {"q1": {"b": 1, "c": 1}, "q2": {"a": 1, "z": 0}}
        rows = [
            {"q": "q1", "v1": ["a", "b", "c"], "v2": ["c", "b"], "ms": [1.0, 2.0]},
            {"q": "q2", "v1": ["a"], "v2": ["b"], "ms": [3.0, 4.0]},
        ]
        result = notes.score(collection, qrels, rows)
        # v1 fits "a" and "c" for q1 (half its evidence), and finds q2's.
        self.assertEqual((result["v1"], result["v2"]), (75.0, 50.0))
        self.assertEqual((result["wins"], result["losses"], result["ties"]), (1, 1, 0))
        self.assertEqual(result["described"]["v1"]["every_hit"], 100.0)
        low, high = result["interval"]
        self.assertTrue(-100 <= low <= result["difference"] <= high <= 100)
        self.assertEqual(result, notes.score(collection, qrels, rows))
        with self.assertRaises(ValueError):
            notes.score(collection, qrels, rows[::-1])

    def test_same_budget_pairs_every_delivered_hit(self):
        collection = {
            "documents": [["a", "", "x" * 3000], ["b", "", "x" * 3000], ["c", "", "x" * 10]],
            "queries": [["q1", "?"], ["q2", "?"]],
        }
        qrels = {"q1": {"b": 1, "c": 1}, "q2": {"a": 1, "z": 0}}
        rows = [
            {"q": "q1", "v1": ["a", "b"], "v2": ["c"], "v2_40": ["c", "a", "b"], "ms": [1.0, 2.0, 3.0]},
            {"q": "q2", "v1": ["a"], "v2": ["b"], "v2_40": ["b"], "ms": [3.0, 4.0, 5.0]},
        ]
        result = notes.same_budget(collection, qrels, rows)
        # Without a byte limit v2_40 finds all of q1 and none of q2.
        self.assertEqual((result["v1"], result["v2_40"]), (75.0, 50.0))
        self.assertEqual((result["wins"], result["losses"], result["ties"]), (1, 1, 0))
        # Within 6,000 bytes v2_40 keeps "c" and "a" but not "b".
        self.assertEqual(result["described"]["v2_40"]["within_budget"], 25.0)
        self.assertEqual(result["described"]["v2_40"]["median_ms"], 4.0)
        self.assertEqual(result, notes.same_budget(collection, qrels, rows))
        rows[0]["v2_40"] = ["c"] * 41
        with self.assertRaises(ValueError):
            notes.same_budget(collection, qrels, rows)


if __name__ == "__main__":
    unittest.main()
