"""Accounting must fail closed on partial, unsupported or over-budget output."""
import copy
import gzip
import json
from pathlib import Path
import tempfile
import unittest

import prepare as prep
import score


def ref(source, ep, keys, exact):
    return {"episode": ep, "source": source, "turns": keys, "verbatim": exact}


class ScoreTests(unittest.TestCase):
    def setUp(self):
        self.store = score.messages([
            {"key": "x", "text": "User: yes", "role": "user"},
            {"key": "y", "text": "User: yes", "role": "user"},
            {"key": "z", "text": "Assistant: ok", "role": "assistant"},
            {"key": "huge", "text": "€" * 2000, "role": "user"},
        ])
        self.label = {"references": [ref("a", 0, ["x", "z"], ["x"]), ref("b", 1, ["y"], ["y"])]}

    def test_complete_and_partial_links_are_not_interchangeable(self):
        v = score.source_metrics("s", ["z", "y"], self.label, self.store)
        self.assertEqual(v["primary"], 0.5)
        self.assertEqual(v["segment_recall"], 1)
        self.assertEqual(v["hit6"], 1)
        self.assertEqual(v["hit1"], 0)
        self.assertEqual(v["complete"], 0)
        self.assertEqual(v["reciprocal_rank"], 0.5)
        self.assertEqual(v["bytes"], 24)
        self.assertEqual(score.source_metrics("s", ["x", "y"], self.label, self.store)["complete"], 1)
        self.label["references"].append(ref("c", None, [], []))
        self.assertEqual(score.source_metrics("s", ["x", "y"], self.label, self.store)["primary"], 2 / 3)
        empty = score.source_metrics("s", [], {"references": []}, self.store)
        self.assertEqual(empty["primary"], 0)
        self.assertEqual(empty["complete"], 0)

    def test_role_copies_utf8_and_cost(self):
        for name, keys in [("s_distinct", ["x", "y"]), ("s_user", ["z"]),
                           ("s_user_distinct", ["x", "z"]), ("unfiltered", ["huge"])]:
            with self.assertRaises(ValueError):
                score.source_metrics(name, keys, self.label, self.store)

    def test_cluster_links_are_transitive_and_missing_episode_is_not_a_shared_episode(self):
        data = {}
        for i, (query, source, episode) in enumerate([
            ("a", "s1", "ep"), ("b", "s2", "ep"), ("c", "s2", None),
            ("c", "s3", None), ("d", "s4", None), ("e", "s5", None)
        ]):
            data[i] = {"duplicate": query, "references": [ref(source, episode, [], [])]}
        self.assertEqual(score.clusters("mem2act", data), [0, 0, 0, 0, 1, 2])

    def test_paired_cluster_draws_weight_each_question_and_count_losses(self):
        scores = {"a": [1, 0.5, 0, 1, 1], "b": [0, 0, 1, 1, 1], "same": [1, 0.5, 0, 1, 1]}
        groups = [0, 0, 1, 1, 1]
        report = score.paired("a", scores, groups, 500, 3)
        self.assertEqual(report, score.paired("a", scores, groups, 500, 3))
        delta = report["b"]
        self.assertEqual(delta["delta"], 0.1)
        self.assertEqual(delta["paired_95"], [-1 / 3, 0.75])
        self.assertEqual((delta["wins"], delta["losses"], delta["ties"]), (2, 1, 2))
        self.assertEqual(report["same"]["paired_95"], [0, 0])
        self.assertEqual(report["same"]["ties"], 5)

    def test_witness_must_match_exact_prefix_branch_and_vote_count(self):
        data = []
        for e, actions in enumerate([["a", "x"], ["b", "x"], ["a", "y"], ["a"]]):
            for i, action in enumerate(actions):
                data.append({"key": f"{e}{i}", "text": action, "role": "action", "step": i})
        history = score.ActionHistory(data)
        anchor = dict(witness="01", votes=1, shared_actions=1, recorded_actions=1)
        support = {"episodes": 3, "unfinished": 1, "alternatives": 2, "anchors": [anchor]}
        query = {"events": [("action", "a")]}
        history.verify(query, ["x"], support)
        for wrong in [dict(votes=2), dict(witness="11"), dict(witness="21"), dict(shared_actions=0)]:
            with self.assertRaises(ValueError):
                history.verify(query, ["x"], {**support, "anchors": [{**anchor, **wrong}]})
        for change in [dict(anchors=[]), dict(unfinished=0), dict(episodes=2), dict(alternatives=1)]:
            with self.assertRaises(ValueError):
                history.verify(query, ["x"], {**support, **change})
        history.verify({"events": [("action", "unknown")]}, [], None)
        with self.assertRaises(ValueError):
            history.verify(query, ["x", "b"], support)
        self.assertEqual(score.action_metrics([], {"expected": "x"}, history)["primary"], 0)
        v = score.action_metrics(["y", "x"], {"expected": "x"}, history)
        self.assertEqual(v, dict(primary=0, hit3=1, attempted=1, reciprocal_rank=0.5))

    def test_explicit_shorter_context_audits_loops_and_every_witness(self):
        data = []
        for e, actions in enumerate([["a", "x", "a", "y"], ["b", "a", "y"], ["b", "a"]]):
            for i, action in enumerate(actions):
                data.append({"key": f"{e}{i}", "text": action, "role": "action", "step": i})
        h = score.ActionHistory(data)
        query = {"events": [("action", "b"), ("action", "a")]}
        x = dict(witness="01", votes=1, shared_actions=1, recorded_actions=1)
        y = dict(witness="12", votes=1, shared_actions=2, recorded_actions=2)
        s = dict(episodes=3, unfinished=1, alternatives=2, anchors=[x, y])
        h.verify(query, ["x", "y"], s, latest=True)
        h.verify_majority(query, [], latest=True)
        with self.assertRaises(ValueError):
            h.verify_majority(query, ["x"], latest=True)
        with self.assertRaises(ValueError):
            h.verify(query, ["x", "y"], s)
        for bad in [dict(witness="03", recorded_actions=3, shared_actions=1), dict(recorded_actions=1)]:
            with self.assertRaises(ValueError):
                h.verify(query, ["x", "y"], {**s, "anchors": [x, {**y, **bad}]}, latest=True)

    def test_complete_run_recomputes_without_a_model_and_checks_files(self):
        with tempfile.TemporaryDirectory() as d:
            base = Path(d)
            inputs = base / "inputs"
            inputs.mkdir()
            labels = base / "scoring"
            labels.mkdir()
            history = [{"key": "x", "text": "User: secret", "role": "user"},
                       {"key": "y", "text": "Assistant: secret", "role": "assistant"}]
            queries = [{"key": str(i), "text": "hidden"} for i in range(3)]
            gold = [{"key": str(i), "duplicate": i, "references": [ref(str(i), i, ["x"], ["x"])]}
                    for i in range(3)]
            manifest = {"dataset": "mem2act", "split": "dev",
                        "inputs": [prep.save(inputs / "queries.jsonl", queries),
                                   prep.save(inputs / "history.jsonl", history)],
                        "scoring": prep.save(labels / "labels.jsonl", gold)}
            (base / "manifest.json").write_text(json.dumps(manifest))
            pred = base / "predictions.jsonl"
            rows = [{"key": q["key"], "methods": {"a": ["x"], "b": ["y"]}} for q in reversed(queries)]
            prep.save(pred, rows)
            run = lambda: score.report(base, [pred], "a", "b", 100, 42)
            result = run()
            self.assertEqual(result[0]["methods"]["a"]["primary"], 1)
            self.assertEqual(result[0]["methods"]["b"]["primary"], 0)
            out = base / "results"
            score.save_results(out, *result)
            digest = prep.sha(out / "cases.csv.gz")
            score.save_results(out, *run())
            self.assertEqual(digest, prep.sha(out / "cases.csv.gz"))
            with gzip.open(out / "cases.csv.gz", "rt") as src:
                table = src.read()
            self.assertNotIn("secret", table)
            self.assertNotIn("hidden", table)
            self.assertEqual(len(table.splitlines()), 7)
            for name, answers in [("duplicate", ["x", "x"]), ("omitted", ["x"])]:
                bad = copy.deepcopy(rows)
                if name == "duplicate":
                    bad[1]["methods"]["a"] = answers
                else:
                    bad[2]["methods"].pop("a")
                prep.save(pred, bad)
                with self.assertRaises(ValueError):
                    run()
            prep.save(pred, rows[:-1])
            with self.assertRaises(ValueError):
                run()
            prep.save(pred, rows)
            prep.save(inputs / "history.jsonl", history[::-1])
            with self.assertRaises(ValueError):
                run()


if __name__ == "__main__":
    unittest.main()
