"""Leakage and accounting guards for blinded replay construction."""
import copy
from pathlib import Path
import tempfile
import unittest

import prepare as prep


def chat(text):
    return {"speaker": "customer", "text": text, "targets": ["unused"]}


def action(name):
    return {"speaker": "action", "text": "unseen resulting message",
            "targets": ["unknown workflow", "unknown class", name, "unknown arguments", 10]}


class BlindingTests(unittest.TestCase):
    def test_only_operation_and_required_field_names_reach_the_reader(self):
        schema = {"name": "getForecast", "description": "not given to reader",
                  "parameters": {"properties": {"city": {"default": "secret"},
                                                "day": {"example": "confidential"}},
                                 "required": ["zipCode", "city", "city"]}}
        expected = [("operation", "getForecast"), ("input", "city"), ("input", "zipCode")]
        self.assertEqual(prep.operation_events(schema), expected)
        schema["parameters"]["properties"].clear()
        schema["description"] = "different"
        self.assertEqual(prep.operation_events(schema), expected)
        schema["parameters"]["required"] = {"city": "do not serialize this"}
        with self.assertRaises(ValueError):
            prep.operation_events(schema)

    def test_future_mutation_and_scenario_do_not_change_live_input(self):
        record = {"scenario": "secret", "delexed": [
            chat("Here"), action("one"), chat("Then"), action("two"), chat("After")]}
        changed = copy.deepcopy(record)
        changed["scenario"] = "other"
        changed["delexed"][1:] = [action("three"), action("four"), chat("Later")]
        (q1, g1), (q2, g2) = prep.abcd_queries([record], "dev")
        (q_mut, g_mut), _ = prep.abcd_queries([changed], "dev")
        self.assertEqual(prep.pack(q1), prep.pack(q_mut))
        self.assertNotEqual(g1["expected"], g_mut["expected"])
        self.assertEqual(q1, {"key": g1["key"], "events": [("observation", "User: Here")],
                              "text": "User: Here"})
        self.assertEqual(q2["events"], q1["events"] + [("action", "one"), ("observation", "User: Then")])
        self.assertEqual(q2["text"], "User: Here\nUser: Then")
        self.assertEqual(g2["depth"], 1)
        self.assertEqual(g2["episode"], g1["episode"])
        self.assertNotIn("unknown", prep.pack(q2))
        self.assertNotIn("unseen", prep.pack(q2))

    def test_consecutive_actions_no_cross_episode_transfer(self):
        data = [{"delexed": [action("observed"), action("next")]},
                {"delexed": [action("other")]}]
        pairs = list(prep.abcd_queries(data, "dev"))
        self.assertEqual([q["events"] for q, _ in pairs], [[], [("action", "observed")], []])
        self.assertEqual([g["depth"] for _, g in pairs], [0, 1, 0])
        self.assertEqual(len({q["key"] for q, _ in pairs}), 3)
        self.assertEqual(len({g["episode"] for _, g in pairs}), 2)
        with self.assertRaises(ValueError):
            prep.abcd_event(action(" "))

    def test_split_excludes_normalized_duplicate_source_and_episode(self):
        def question(text, *sources):
            return {"query": text, "source_conversation_ids": sources}
        reserved = [question("CAT  name?", "abc", "absent")]
        clean = question("substantively different", "elsewhere")
        rows = [question("Ｃat\nName?", "unrelated"), question("Near", "def"),
                question("Also", "xyz", "abc"), question("Even missing", "absent"), clean]
        groups = {"abc": 1, "def": 1, "elsewhere": 2}
        self.assertEqual(list(prep.development(rows, reserved, groups)), [clean])

    def test_exact_excerpt_missing_and_duplicate_chain_elements_are_preserved(self):
        q = {"query": "Which?", "source_conversation_ids": ["s", "s", "missing", "s"],
             "evolution_chain": [
                 {"source_id": s, "source_text": excerpt}
                 for s, excerpt in [("s", "A"), ("s", "a"), ("missing", "B"), ("s", "")]]}
        refs = prep.mem2act_labels(q, "q", {"s": [("x", "ABC"), ("y", "A")]}, {"s": "one"})["references"]
        self.assertEqual([r["verbatim"] for r in refs], [["x", "y"], [], [], []])
        self.assertEqual(refs[1]["turns"], ["x", "y"])
        self.assertEqual(refs[2]["turns"], [])
        self.assertIsNone(refs[2]["episode"])
        q["source_conversation_ids"].pop()
        with self.assertRaises(ValueError):
            prep.mem2act_labels(q, "q", {}, {})

    def test_tool_calls_preserve_arguments_without_call_or_source_keys(self):
        turn = {"role": "assistant", "content": "", "source_id": "answer-source",
                "tool_calls": [{"id": "opaque-call", "function": {"name": "show", "arguments": {"n": 2}}}]}
        self.assertEqual(prep.transcript_text(turn),
                         'Assistant: {"tool_calls":[{"arguments":{"n":2},"name":"show"}]}')

    def test_bad_input_does_not_replace_valid_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "q.jsonl"
            row = {"key": "x", "text": "🧠"}
            saved = prep.save(path, [row])
            with self.assertRaises(ValueError):
                prep.save(path, [row, row])
            self.assertEqual(prep.sha(path), saved["sha256"])
            self.assertEqual(list(prep.read_lines(path)), [row])
            self.assertEqual(list(path.parent.iterdir()), [path])


if __name__ == "__main__":
    unittest.main()
