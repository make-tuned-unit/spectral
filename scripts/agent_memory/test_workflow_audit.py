import json
from pathlib import Path
import tempfile
import unittest

from prepare import read_lines, save, sha
from score import ActionHistory
from workflow_confidence import (
    METHOD, Decision, evaluate, features, fit, review, shortlist_gap, tags,
)
from workflow_folds import build, decisions, partition
from workflow_speed import measure


class WorkflowAudit(unittest.TestCase):
    @staticmethod
    def history(episode):
        return [dict(key=episode + str(step), step=step, text=item, role=role, episode=episode)
                for step, (role, item) in enumerate([
                    ("observation", "Customer: order"),
                    ("action", "check"),
                    ("observation", "Customer: still missing"),
                    ("action", "check"),
                    ("action", "replace"),
                ])]

    def test_folds_exclude_entire_episode_and_hide_future(self):
        with tempfile.TemporaryDirectory() as t:
            data = Path(t)
            (data / "inputs").mkdir()
            history = [row for j in range(10) for row in self.history(str(j))]
            meta = save(data / "inputs/history.jsonl", history)
            spec = dict(dataset="abcd", split="dev", inputs=[meta])
            (data / "manifest.json").write_text(json.dumps(spec))
            build(data, data / "cv")
            seen = set()
            for i in range(5):
                root = data / "cv" / str(i)
                memory = list(read_lines(root / "inputs/history.jsonl"))
                gold = list(read_lines(root / "scoring/labels.jsonl"))
                held = {r["episode"] for r in gold}
                self.assertEqual(len(memory), 40)
                self.assertTrue(held.isdisjoint(r["episode"] for r in memory))
                self.assertTrue(seen.isdisjoint(held))
                seen.update(held)
                q = list(read_lines(root / "inputs/queries.jsonl"))
                self.assertEqual(q[0]["events"], [["observation", "Customer: order"]])
                self.assertNotIn("replace", str(q))
                self.assertEqual(q[2]["events"][-1], ["action", "check"])
                self.assertEqual([r["key"] for r in q], [r["key"] for r in gold])
            self.assertEqual(len(seen), 10)
            spec["split"] = "test"
            (data / "manifest.json").write_text(json.dumps(spec))
            with self.assertRaisesRegex(ValueError, "ABCD dev"):
                build(data, data / "reserved")

    def test_repeated_inputs_and_gaps_rejected(self):
        history = self.history("0")
        for bad in (history + history, history[1:], history[:2] + history[3:]):
            with self.assertRaises(ValueError):
                partition(bad)
        self.assertEqual([r["text"] for r in decisions([history], False)],
                         ["Customer: order"] + ["Customer: order\nCustomer: still missing"] * 2)

    def test_target_repeat_and_previous_repeat_are_different(self):
        self.assertEqual(tags(("a", "b"), False, "a", True), ["all", "repeat", "return"])
        self.assertEqual(tags(("a", "b"), True, "b", False),
                         ["all", "repeat", "same", "consecutive", "unseen_prefix"])
        self.assertEqual(tags(("a", "a"), False, "c", True), ["all", "new", "after_repeat"])

    def test_shortlist_gap_counts_only_the_first_matching_action_per_episode(self):
        q = {"events": [["action", "check"]]}
        bank = ActionHistory(self.history("0"))
        transitions = {(past[-1:], label) for past, label in bank.witness.values()}
        self.assertEqual(shortlist_gap(bank, transitions, q, "check"), "one_vote")
        self.assertEqual(shortlist_gap(bank, transitions, q, "replace"), "later_occurrence_only")
        self.assertEqual(shortlist_gap(bank, transitions, q, "stop"), "no_transition")
        self.assertEqual(shortlist_gap(bank, transitions, {"events": []}, "check"), "no_state")
        bank = ActionHistory(self.history("0") + self.history("1"))
        self.assertEqual(shortlist_gap(bank, transitions, q, "check"), "multiple_votes")

    def test_features_do_not_depend_on_action_spelling_or_witness_id(self):
        anchor = dict(votes=3, score=.5, weight=.4, shared_actions=1, recorded_actions=1)
        proof = dict(episodes=7, unfinished=1, count_only=False,
                     anchors=[anchor, dict(anchor, weight=.3, score=.2)])
        x = features(("a",), False, ["b", "a"], proof)
        anchor["witness"] = "another-record"
        self.assertEqual(x, features(("pay",), False, ["check", "pay"], proof))
        self.assertNotEqual(x, features(("pay",), False, ["check", "other"], proof))
        sample = Decision("episode", "a", ["b", "a"], x, .4, [], {})
        self.assertEqual(fit([sample]), fit([sample]))
        self.assertEqual(features((), False, [], None), [])

    def test_review_uses_only_the_observed_input_and_supported_leader(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            history = root / "history.jsonl"
            save(history, self.history("0"))
            query = dict(key="q", events=[["observation", "Customer: order"]])
            other = dict(key="other", events=[["action", "unknown"]])
            save(root / "queries.jsonl", [query, other])
            proof = dict(episodes=1, unfinished=0, count_only=False, alternatives=1,
                         anchors=[dict(votes=1, score=1., weight=1., witness="01",
                                       shared_actions=0, recorded_actions=0)])
            run = root / "predictions.jsonl"
            predictions = [dict(key="q", methods={METHOD: ["check"]}, support={METHOD: proof}),
                           dict(key="other", methods={METHOD: []})]
            save(run, predictions)
            model = {"history_sha256": sha(history), "weights": [0.] * 24}
            self.assertEqual(review(root, run, model), ["other", "q"])
            proof["anchors"][0]["witness"] = "03"
            save(run, predictions)
            with self.assertRaisesRegex(ValueError, "first matching"):
                review(root, run, model)
            history.write_text("")
            with self.assertRaisesRegex(ValueError, "wrong training source"):
                review(root, run, model)

    def test_matched_review_counts_and_cluster_bands(self):
        from unittest.mock import patch

        # The margin favors an error, the fitted order sends it for review.
        # The remaining leaders and case count are identical.
        rows = {str(i): Decision(str(i // 2), "a", ["b" if i == 0 else "a"],
                                 [[float(i)]], i / 20, ["all", "repeat"], {})
                for i in range(20)}
        manifest = {"inputs": [{"name": "history.jsonl", "sha256": "history"}]}
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            (root / "manifest.json").write_text("{}")
            with patch("workflow_confidence.read", return_value=(rows, manifest)):
                result = evaluate(root, root / "manifest.json",
                                  dict(weights=[1.], history_sha256="history"))
        self.assertEqual(result["episodes"], 10)
        for coverage, values in result["coverage"].items():
            self.assertEqual(values["accepted"], int(coverage) // 5)
            self.assertEqual(values["model_errors"], 0)
            self.assertEqual(values["original_errors"], 1)
            self.assertEqual(values["model_repeat_errors_flagged"], 1)
            self.assertEqual(values["avoided_per_decision"]["wins"], 1)
            self.assertAlmostEqual(values["avoided_per_decision"]["delta"], .05)

    def test_alternative_selection_requires_witnesses_and_preserves_the_leader(self):
        from score import WORKFLOWS
        from workflow_alternatives import READERS, offer, resolve

        with tempfile.TemporaryDirectory() as t:
            inputs = Path(t)
            history = inputs / "history.jsonl"
            save(history, [dict(episode=str(i), key=str(i), step=0, role="action", text=name)
                           for i, name in enumerate(["a", "b", "c", "d"])])
            save(inputs / "queries.jsonl", [dict(key="q", events=[["observation", "start"]])])
            run = inputs / "predictions.jsonl"
            methods = {reader: ["a", "b", "c"] for reader in READERS}
            methods["logistic"] = ["missing", "d"]
            proof = dict(episodes=4, unfinished=0, alternatives=4,
                         anchors=[dict(votes=1, witness=str(i), shared_actions=0, recorded_actions=0)
                                  for i in range(3)])
            row = dict(key="q", methods=methods, support={k: proof for k in WORKFLOWS})
            save(run, [row])
            model = dict(history_sha256=sha(history), readers=READERS,
                         weights=[0.] * (7 + 4 * len(READERS)))
            self.assertEqual(offer(inputs, run, model), [dict(key="q", witnesses=["0", "1", "2"])])
            # Give the control a decisive say. Its unsupported leader still has no vote.
            slot = 7 + 4 * READERS.index("logistic")
            model["weights"][slot:slot + 2] = [10., 1.]
            items = offer(inputs, run, model)
            self.assertEqual(items, [dict(key="q", witnesses=["0", "3", "1"])])
            offers = inputs / "offers.json"
            offers.write_text(json.dumps(items))
            self.assertEqual(resolve(inputs, offers, run), {"q": ["a", "d", "b"]})
            for invalid, error in [(["3", "0", "1"], "changed leader"),
                                   (["0", "3"], "changed shortlist budget"),
                                   (["0", "3", "1x"], "ineligible source"),
                                   (["0", "3", "3"], "invalid witness")]:
                offers.write_text(json.dumps([dict(key="q", witnesses=invalid)]))
                with self.assertRaisesRegex(ValueError, error):
                    resolve(inputs, offers, run)
            with self.assertRaisesRegex(ValueError, "wrong reader"):
                offer(inputs, run, dict(model, readers=READERS[::-1]))
            with self.assertRaisesRegex(ValueError, "invalid model"):
                offer(inputs, run, dict(model, weights=[float("nan")] * len(model["weights"])))
            proof["anchors"][0]["witness"] = "1"
            save(run, [row])
            with self.assertRaisesRegex(ValueError, "wrong cited"):
                offer(inputs, run, model)

    def test_speed_requires_identical_cues_and_complete_queries(self):
        meta = dict(queries=1, build_ns=123)
        found = dict(key="q", witness="a", ns=10, cases=95, proof="a" * 64)
        miss = dict(key="q", witness=None, ns=20)
        digest, _ = measure([meta, found, miss], None, 1)
        measure([meta, dict(found, ns=5), miss], digest, 1)
        with self.assertRaisesRegex(ValueError, "explanations changed"):
            measure([meta, dict(found, proof="b" * 64), miss], digest, 1)
        for bad in ([meta, found], [meta, found, found, miss], [meta, miss, found]):
            with self.assertRaises(ValueError):
                measure(bad, digest, 1)


if __name__ == "__main__":
    unittest.main()
