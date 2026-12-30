"""Source identity, abstention, fold boundaries and scoring of a proposed order."""
import json
from pathlib import Path
import tempfile
import unittest

from prepare import save, sha
from score import ActionHistory, WORKFLOWS
from workflow_alternatives import READERS
from workflow_choice import candidates, fit, reorder
from workflow_first import distribution, inspect, order, select


class FirstChoice(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.data = Path(folder.name)
        self.inputs = self.data / "inputs"
        self.inputs.mkdir()
        self.history = [dict(episode=str(i), key=str(i), step=0, role="action", text=name)
                        for i, name in enumerate(["open", "close", "check", "test"])]
        self.history_path = self.inputs / "history.jsonl"
        self.query = dict(key="q", events=[["observation", "request"]], text="request")
        self.files = [save(self.history_path, self.history),
                      save(self.inputs / "queries.jsonl", [self.query]),
                      save(self.inputs / "decisions.jsonl", [dict(key=r["key"], text="")
                                                            for r in self.history])]
        self.methods = {m: ["open", "close", "check"] for m in READERS}
        self.methods["logistic"] = ["test", "close"]
        self.proof = dict(episodes=4, unfinished=0, alternatives=4, count_only=False,
                          anchors=[dict(witness=str(i), votes=1, weight=.25, score=.3 - .05 * i,
                                        recorded_actions=0, shared_actions=0) for i in range(3)])
        self.predictions = self.data / "readers"
        save(self.predictions, [dict(key="q", methods=self.methods,
                                     support={m: self.proof for m in WORKFLOWS})])
        self.context = self.data / "context"
        self.scores = [["0", .01], ["1", .58], ["2", .11], ["3", .3]]
        save(self.context, [dict(key="q", entries=self.scores)])
        self.offers = self.data / "offers"
        self.offers.write_text(json.dumps([dict(key="q", witnesses=["0", "3", "1"])]))

    def test_fixed_order_preserves_exact_witness_set_without_labels(self):
        run = order(self.inputs, self.predictions, self.context, self.offers)
        self.assertEqual(run["selections"], [dict(key="q", witnesses=["1", "3", "0"])])
        self.assertEqual(run["history"], sha(self.history_path))
        self.assertNotIn("open", json.dumps(run))
        with self.assertRaisesRegex(ValueError, "episode in memory"):
            order(self.inputs, self.predictions, self.context, fold=0)
        self.assertEqual(select([], {}, {}, []), [])
        self.assertEqual(select(["z", "a"], {"z": .5, "a": .5}, {}, []), ["z", "a"])

    def test_rejects_missing_duplicate_nonfinite_unverified_or_wrong_state(self):
        bank = ActionHistory(self.history)
        for entries in (self.scores[1:], self.scores + self.scores[:1],
                        [["0", 0.], *self.scores[1:]], [["0", float("nan")], *self.scores[1:]],
                        [["missing", .01], *self.scores[1:]]):
            with self.assertRaises(ValueError):
                distribution(bank, self.query, entries)
        q = dict(events=[["action", "close"]])
        with self.assertRaisesRegex(ValueError, "invalid transition"):
            distribution(bank, q, self.scores)
        self.assertEqual(distribution(bank, q, []), {})
        save(self.context, [dict(key="other", entries=self.scores)])
        with self.assertRaisesRegex(ValueError, "input order"):
            order(self.inputs, self.predictions, self.context, self.offers)

    def test_learned_order_can_recover_a_missing_reader_nomination(self):
        args = self.inputs, self.predictions, self.context, self.context
        _, rows, _ = next(candidates(*args))
        sample = ([rows["open"], rows["test"], rows["close"]], 1)
        weights = fit([sample] * 4)
        self.assertEqual(weights, fit([sample] * 4))
        model = dict(weights=weights, history_sha256=sha(self.history_path), readers=READERS)
        ranked = reorder(*args, self.offers, model)
        self.assertEqual(ranked[0]["witnesses"][0], "3")
        self.assertEqual(set(ranked[0]["witnesses"]), {"0", "1", "3"})
        for bad in (dict(history_sha256="other"), dict(readers=READERS[::-1]),
                    dict(weights=[float("nan")])):
            with self.assertRaises(ValueError):
                reorder(*args, self.offers, {**model, **bad})

    def test_episode_success_requires_every_action(self):
        from workflow_choice import complete

        cases = [
            (1, "one", [], dict(selected=True, old=True), {}),
            (2, "one", [], dict(selected=False, old=True), {}),
            (3, "two", [], dict(selected=True, old=False), {}),
            (4, "three", [], dict(selected=True, old=False), {}),
        ]
        results = complete(cases)
        self.assertEqual(results["n"], 3)
        self.assertEqual(results["correct"], {"selected": 2, "old": 1})
        self.assertEqual(results["comparisons"]["old"]["wins"], 2)
        self.assertEqual(results["comparisons"]["old"]["losses"], 1)

    def test_learned_evaluation_requires_recorded_sources_and_exact_export(self):
        from workflow_choice import evaluate

        (self.data / "scoring").mkdir()
        labels = save(self.data / "scoring/labels.jsonl",
                      [dict(key="q", episode="e", depth=0, expected="test")])
        manifest = dict(dataset="abcd", split="dev", inputs=self.files, scoring=labels)
        (self.data / "manifest.json").write_text(json.dumps(manifest))
        args = self.inputs, self.predictions, self.context, self.context
        _, rows, _ = next(candidates(*args))
        w = fit([([rows["close"], rows["test"], rows["open"]], 1)] * 3)
        model = dict(weights=w, history_sha256=sha(self.history_path), readers=READERS)
        offered = reorder(*args, self.offers, model)
        path = self.data / "ranked"
        path.write_text(json.dumps(offered))
        audit = (self.data, *args[1:], self.offers, model, path)
        result = evaluate(*audit)
        self.assertEqual(result["results"]["all"]["recovered_first"], 1)
        self.assertEqual(result["episodes"]["correct"]["selected"], 1)
        offered[0]["witnesses"].reverse()
        path.write_text(json.dumps(offered))
        with self.assertRaisesRegex(ValueError, "export differs"):
            evaluate(*audit)

    def test_score_rechecks_output_and_rejects_reserved_split(self):
        (self.data / "scoring").mkdir()
        labels = save(self.data / "scoring/labels.jsonl",
                      [dict(key="q", episode="e", depth=0, expected="close")])
        manifest = self.data / "manifest.json"
        spec = dict(dataset="abcd", split="dev", inputs=self.files, scoring=labels)
        manifest.write_text(json.dumps(spec))
        export = self.data / "export"
        selection = order(self.inputs, self.predictions, self.context, self.offers)
        export.write_text(json.dumps(selection))
        args = self.data, self.predictions, self.context, self.offers, self.context, export
        _, _, _, hits, _ = next(inspect(*args))
        self.assertTrue(hits["selected"])
        self.assertFalse(hits["labeled"])
        selection["selections"][0]["witnesses"].reverse()
        export.write_text(json.dumps(selection))
        with self.assertRaisesRegex(ValueError, "exported order"):
            next(inspect(*args))
        manifest.write_text(json.dumps(dict(spec, split="test")))
        with self.assertRaisesRegex(ValueError, "development"):
            next(inspect(*args))


if __name__ == "__main__":
    unittest.main()
