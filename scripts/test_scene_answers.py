"""Inspect reader inputs, span mapping and saved single-answer benchmark results."""
from copy import deepcopy
import json
from pathlib import Path
import unittest
from zipfile import ZipFile

import calendar_answers as reader
import scene_answers as study
import scene_positions as positions
import scene_score as score
import scene_word_score as words

DOCS = Path(__file__).resolve().parents[1] / "docs"


class ReaderTests(unittest.TestCase):
    def setUp(self):
        self.source = {"text": "I went to Montréal .", "speaker": "María de la Cruz"}
        self.question = "Where did María go?"
        self.case = {"sources": [self.source], "first": {"combined": 0, "local_idf": 0, "bm25": None},
                     "question": self.question, "id": "tst_0_0"}
        self.turn = {"speakers": [self.source["speaker"]], "utterance": self.source["text"]}
        self.qa = {"id": "id0", "question": self.question,
                   "answers": [{"utterance_id": 0, "answer_text": "Montréal"}]}
        block = {"utterances:": [self.turn], "qas": [self.qa]}
        self.data = {"data": [{"title": "s01_e01_c01", "paragraphs": [block]}]}

    def test_requests_contain_no_gold_positions_or_prompt_metadata(self):
        jobs = study.requests([{**self.case, "reference": "hidden"}])
        self.assertEqual(len(jobs), 1)
        payload, = jobs.values()
        self.assertEqual(payload["messages"][1]["content"],
                         "Speaker: María de la Cruz\nLine: I went to Montréal .\nQuestion: Where did María go?")
        self.assertFalse(study.requests([{**self.case, "first": {"none": None}}]))
        self.assertNotIn("hidden", json.dumps(payload))

    def check(self, reply, finish="stop"):
        p = positions.proposal(self.source, {"finish": finish, "reply": reply})
        return positions.independent(p)

    def test_original_byte_offsets_map_to_official_inclusive_positions(self):
        statement = self.check("TO Montréal.")
        self.assertEqual(score.project(self.turn, 4, statement),
                         ({"uid": 4, "inner_left": 4, "inner_right": 6}, "to Montréal ."))
        for reply in ("SPEAKER", "María de la Cruz"):
            self.assertEqual(score.project(self.turn, 0, self.check(reply)),
                             ({"uid": 0, "inner_left": 1, "inner_right": 1}, "María_de"))
        for reply in ("María", "Montr", "UNKNOWN", "", "I Montréal", "I went!"):
            self.assertEqual(score.project(self.turn, 1, self.check(reply)), (score.MISS, None))
        self.assertEqual(self.check("Montréal", "length"), {"kind": "unfinished"})

    def test_invalid_ranges_cannot_reach_the_export(self):
        good = self.check("Montréal")
        for field, v in (("start", True), ("start", -1), ("start", 0), ("end", 500),
                         ("start", good["span"]["start"] + 1), ("end", good["span"]["end"] - 1)):
            bad = deepcopy(good)
            bad["span"][field] = v
            with self.assertRaises(ValueError):
                score.project(self.turn, 4, bad)
        for kind in ("unmatched", "speaker", "unknown"):
            with self.assertRaises(ValueError):
                score.project(self.turn, 3, {**good, "kind": kind})

    def test_missing_sources_wrong_utterances_and_alternative_answers(self):
        key, = study.requests([self.case])
        receipt = {**self.check("Montréal"), "tokens": 10}
        rows, predictions = score.grade([self.case], self.data, {key: receipt})
        self.assertEqual(predictions["bm25"]["id0"], score.MISS)
        self.assertFalse(rows[0]["arms"]["bm25"]["hit"])
        self.assertTrue(rows[0]["arms"]["local_idf"]["same_source_exact"])
        self.qa["answers"][0]["utterance_id"] = 1
        rows, _ = score.grade([self.case], self.data, {key: receipt})
        self.assertFalse(rows[0]["arms"]["combined"]["exact"])
        self.qa["answers"].append({"utterance_id": 0, "answer_text": "I"})
        rows, _ = score.grade([self.case], self.data, {key: receipt})
        self.assertTrue(rows[0]["arms"]["combined"]["exact"])
        self.assertFalse(rows[0]["arms"]["combined"]["same_source_exact"])
        with self.assertRaises(ValueError):
            score.grade([self.case], self.data, {key: receipt, "extra": receipt})

    def test_metric_normalization_and_repeated_tokens(self):
        self.assertEqual(score.normalize("The ALPHA_beta, an example!"), "alpha beta example")
        self.assertEqual(score.normalize("the_moon"), "the moon")
        self.assertEqual(score.score_span("red red", [{"answer_text": "red blue"}]), (False, 0.5))
        self.assertEqual(score.score_span("A.", [{"answer_text": "the"}]), (True, 0.0))

    def test_numbers_cannot_repair_abstentions_or_cross_field_boundaries(self):
        def pick(value):
            return words.selection(self.source, {"finish": "stop", "reply": json.dumps(value)})
        for invalid in ([0, 2], [1, 0], [2, 1], [1, 6], [1, True], [-1, 2], "speaker", []):
            self.assertEqual(pick(invalid), ("invalid", None, None))
        self.assertEqual(pick([-1, -1])[0], "abstained")
        self.assertEqual(pick([0, 0])[1], self.check("SPEAKER")["span"])
        self.assertEqual(pick([4, 5])[1], self.check("Montréal .")["span"])
        with self.assertRaises(ValueError):
            words.apply_choices({"a": self.check("UNKNOWN")}, {"a": ("x", self.source)}, {})


class PublishedTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.summary = json.loads((DOCS / "scene-answer-results.json").read_bytes())
        with ZipFile(DOCS / "assets/scene-answers.zip") as z:
            cls.grades = json.loads(z.read("grades.json"))
            cls.official = json.loads(z.read("official.json"))
            cls.exports = {a: json.loads(z.read(a + ".json")) for a in study.ARMS}
            cls.checks = list(map(json.loads, z.read("positions.jsonl").splitlines()))

    def test_official_scores_and_all_paired_comparisons(self):
        cache = {v["request"]: v for v in self.checks}
        self.assertEqual(len(cache), len(self.checks))
        self.assertEqual(len(self.grades), 1201)
        self.assertEqual(score.report(self.grades, cache, self.exports), self.summary)
        for name, metrics in self.summary["metrics"].items():
            self.assertEqual(len(self.exports[name]), 1201)
            for k in ("exact_match", "f1"):
                self.assertEqual(round(self.official[name][k], 8), metrics[k])
        self.assertEqual(set(cache), {a["request"] for r in self.grades for a in r["arms"].values()
                                     if a["request"] is not None})

    def test_published_tables_use_the_correct_run(self):
        guide = (DOCS / "SCENE_ANSWERS.md").read_text()
        second = json.loads((DOCS / "scene-word-results.json").read_bytes())
        labels = {"bm25": "BM25", "balanced": "Balanced", "speaker": "Speaker",
                  "content": "Content", "combined": "Combined", "bm25_replies": "BM25 with Combined",
                  "local_idf": "LocalIdf", "bm25_local_idf": "BM25 with LocalIdf"}
        for name, label in labels.items():
            m = self.summary["metrics"][name]
            self.assertIn(f"| {label} | {m['hit']} | {m['exact']} | {m['exact_match']:.2f} | "
                          f"{m['f1']:.2f} | {m['same_source_exact']} |", guide)
            if name in ("combined", "local_idf", "bm25", "bm25_local_idf"):
                a = second["extra"][name]
                b = second["metrics"][name]
                self.assertIn(f"| {label} | {a['requests']} | {a['prompt_tokens']:,} | "
                              f"{a['selected']} | {a['unlisted']} | {m['exact']} / {b['exact']} | "
                              f"{b['f1']:.2f} |", guide)

    def test_frozen_selections_and_empty_deliveries(self):
        with ZipFile(DOCS / "assets/scene-retrieval.zip") as z:
            ranks = map(json.loads, z.read("grades/tst.jsonl").splitlines())
        for r, reference in zip(self.grades, ranks, strict=True):
            self.assertEqual(r["id"], reference["id"])
            issued = {}
            for a, item in r["arms"].items():
                order = reference["arms"][a]["selected"]
                self.assertEqual(item["first"], int(order[0]) if order else None)
                self.assertEqual(item["hit"], bool(order and order[0] in reference["evidence"]))
                self.assertEqual(issued.setdefault(item["first"], item["request"]), item["request"])
                self.assertFalse(item["exact"] and not item["hit"])
                if not order:
                    self.assertEqual(item["kind"], "empty")
                    self.assertIsNone(item["request"])
                if not item["hit"] or item["kind"] in score.NO_SPAN:
                    self.assertEqual((item["exact"], item["f1"]), (False, 0.0))

    def test_numbered_attempts_leave_every_other_answer_alone(self):
        summary = json.loads((DOCS / "scene-word-results.json").read_bytes())
        with ZipFile(DOCS / "assets/scene-words.zip") as z:
            rows = json.loads(z.read("grades.json"))
            official = json.loads(z.read("official.json"))
            predictions = {r["request"]: r for r in map(json.loads, z.read("retry.jsonl").splitlines())}
            self.assertEqual(reader.fingerprint(predictions), summary["retry_sha256"])
            self.assertEqual(len(predictions), 216)
            self.assertEqual(reader.fingerprint(rows), summary["grades_sha256"])
            for name, m in summary["metrics"].items():
                self.assertEqual(reader.fingerprint(json.loads(z.read(name + ".json"))),
                                 summary["predictions_sha256"][name])
                self.assertEqual(score.summarize(rows, name), m)
                for k in ("exact_match", "f1"):
                    self.assertEqual(round(official[name][k], 8), m[k])
                changed = 0
                for old, new in zip(self.grades, rows, strict=True):
                    a, b = old["arms"][name], new["arms"][name]
                    if a["kind"] not in ("unfinished", "unmatched"):
                        self.assertEqual(a, b)
                    else:
                        changed += 1
                        self.assertEqual(a["first"], b["first"])
                        self.assertGreater(b["tokens"], a["tokens"])
                self.assertEqual(changed, summary["extra"][name]["requests"])


if __name__ == "__main__":
    unittest.main()
