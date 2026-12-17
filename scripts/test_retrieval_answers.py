"""Offline checks for six-message ranking and citation attribution."""
import hashlib
import json
from decimal import Decimal, ROUND_HALF_UP
from pathlib import Path
from unittest import TestCase, main, mock
from zipfile import ZipFile

import calendar_answers as reader
import calendar_score as scoring
import retrieval_answers as replay
import retrieval_score as study


class RetrievalTests(TestCase):
    def setUp(self):
        case = {"id": "locomo_0_0", "conversation": 0, "question": "When?"}
        self.samples = {name: [{**case, "ids": ["a", "b"]}] for name in replay.RANKINGS}
        self.contexts = {name: [{"calendar": "two identical messages"}]
                         for name in replay.RANKINGS}
        self.data = [{"qa": [{"question": "When?", "answer": 2024, "evidence": ["a"]}]}]
        self.key = reader.fingerprint(reader.request("When?", "two identical messages"))
        self.pred = {"finish": "stop", "tokens": 13, "reply": '{"answer":"2024","source":1}'}

    def test_same_request_can_have_different_citation_targets(self):
        self.samples["bm25_window"][0]["ids"].reverse()
        rows = study.score(self.samples, self.contexts, self.data, {self.key: self.pred})
        self.assertTrue(rows[0]["dialogue"]["cited_exact"])
        self.assertTrue(rows[0]["bm25_window"]["exact"])
        self.assertFalse(rows[0]["bm25_window"]["citation"])
        with mock.patch.object(scoring, "DRAWS", 100):
            result = study.report(rows)
        self.assertEqual(result["unique_prompts"], 1)
        self.assertEqual(result["primary"]["cited_exact"]["wins"], 1)
        self.assertEqual(result["primary"]["post_hoc_by_coverage"]["both"]["wins"], 1)
        self.assertEqual(result["rankings"]["bm25_window"]["exact_without_citation"], 1)

    def test_form_diagnostics_do_not_reinterpret_relative_answers(self):
        self.assertEqual(study.reference_form("March 1st, 2024"), "day")
        self.assertEqual(study.reference_form("Sept. 2023"), "month")
        self.assertEqual(study.reference_form(2023), "year")
        for reference in ("in 2023", "the week before 1 March 2024", "2024-02-31", "two weeks"):
            self.assertEqual(study.reference_form(reference), "other")

    def test_reject_partial_extra_or_misaligned_results(self):
        for predictions in ({}, {self.key: self.pred, "extra": self.pred}):
            with self.assertRaises(ValueError):
                study.score(self.samples, self.contexts, self.data, predictions)
        self.samples["dialogue"][0]["id"] = "locomo_0_1"
        with self.assertRaises(ValueError):
            list(replay.requests(self.samples, self.contexts))
        with self.assertRaises(ValueError):
            study.score(self.samples, self.contexts, self.data, {self.key: self.pred})

    def test_rotate_ranking_order_without_sending_metadata(self):
        samples = {name: [dict(cases[0], id=f"locomo_0_{i}") for i in range(4)]
                   for name, cases in self.samples.items()}
        contexts = {name: [{"calendar": name}] * 4 for name in replay.RANKINGS}
        jobs = list(replay.requests(samples, contexts))
        first = [p["messages"][1]["content"].splitlines()[0] for p in jobs[::4]]
        self.assertEqual(tuple(first), replay.RANKINGS)
        for job in jobs:
            self.assertNotIn("locomo", json.dumps(job))
            self.assertNotIn("2024", json.dumps(job))

    def test_recover_existing_pairs(self):
        rows = [{"conversation": i // 2, "a": {"hit": a}, "b": {"hit": b}}
                for i, (a, b) in enumerate([(1, 0), (0, 0), (0, 1), (0, 1)])]
        result = scoring.comparison(rows, "hit", 1000, ("a", "b"))
        self.assertEqual((result["a"], result["b"], result["wins"], result["losses"]),
                         (1, 2, 2, 1))
        self.assertEqual(result["conversation_bootstrap_95_pp"], [-50, 100])


class PublishedRetrievalTests(TestCase):
    def test_guide_matches_counts_and_paired_results(self):
        docs = Path(__file__).resolve().parents[1] / "docs"
        summary = json.loads((docs / "retrieval-answer-results.json").read_bytes())
        table = [line.split("|")[2:-1] for line in (docs / "RETRIEVAL_ANSWERS.md")
                 .read_text().splitlines() if line.startswith("| ") and line.split("|")[2].strip().isdigit()]
        self.assertEqual(len(table), 8)
        for name, row in zip(("bm25", "bm25_window", "balanced", "dialogue"), table[:4], strict=True):
            values = summary["rankings"][name]
            counts = [str(values[k]) for k in ("covered", "citation", "exact",
                                               "exact_without_citation", "cited_exact")]
            self.assertEqual([cell.strip() for cell in row], counts + [f"{values['mean_tokens']:.2f}"])
        for pair, row in zip([summary["primary"], *summary["secondary"]], table[4:], strict=True):
            measure = pair["cited_exact"]
            counts = [str(measure[k]) for k in ("wins", "ties", "losses")]
            delta = Decimal(str(measure["difference_pp"])).quantize(Decimal("0.001"),
                                                                     rounding=ROUND_HALF_UP)
            bounds = " to ".join(f"{x:+.2f}" for x in measure["conversation_bootstrap_95_pp"])
            self.assertEqual([cell.strip().replace("−", "-") for cell in row],
                             counts + [f"{delta:+}", bounds])

    def test_published_replies_against_rankings(self):
        docs = Path(__file__).resolve().parents[1] / "docs"
        summary = json.loads((docs / "retrieval-answer-results.json").read_bytes())
        with ZipFile(docs / "assets/calendar-answers.zip") as previous:
            raw = previous.read("locomo-rows.jsonl")
            self.assertEqual(hashlib.sha256(raw).hexdigest(), reader.ROWS)
            frozen = [json.loads(line) for line in raw.splitlines()]
            frozen = [r for r in frozen if r["category"] == "temporal"]
            self.assertEqual(len(frozen), 320)
            seed = previous.read("predictions.jsonl")
            self.assertEqual(hashlib.sha256(seed).hexdigest(), replay.SEED_CACHE)
            old = {r["request"]: r for r in map(json.loads, seed.splitlines())}
            baseline = list(map(json.loads, previous.read("details.jsonl").splitlines()))
        with ZipFile(docs / "assets/retrieval-answers.zip") as archive:
            predictions = archive.read("predictions.jsonl")
            rows = list(map(json.loads, archive.read("details.jsonl").splitlines()))
            notes = json.loads(archive.read("annotations.json"))
        self.assertEqual(hashlib.sha256(predictions).hexdigest(), summary.pop("predictions_sha256"))
        by_key = {r["request"]: r for r in map(json.loads, predictions.splitlines())}
        self.assertEqual(len(by_key), len(predictions.splitlines()))
        self.assertEqual(set(by_key), {r[a]["request"] for r in rows for a in replay.RANKINGS})
        for case, row, prior in zip(frozen, rows, baseline, strict=True):
            self.assertEqual((row["id"], row["conversation"]), (case["id"], case["conversation"]))
            self.assertEqual(row["id"], prior["id"])
            self.assertEqual(row["balanced"]["request"], prior["calendar"]["request"])
            self.assertEqual(row["balanced"]["cited_exact"], prior["calendar"]["cited_exact"])
            for name in replay.RANKINGS:
                ids = case["arms"][name]["selected"][:6]
                self.assertEqual(len(set(ids)), 6)
                self.assertEqual(len(notes[name][row["id"]]), 6)
                grade = row[name]
                prediction = by_key[grade["request"]]
                self.assertEqual(prediction["model"], reader.DIGEST)
                if grade["request"] in old:
                    self.assertEqual(old[grade["request"]], prediction)
                self.assertEqual(grade["covered"], bool(set(ids).intersection(case["evidence"])))
                # Full answer grading requires the pinned corpus.
                checked = scoring.grade(prediction, "", case["evidence"], ids)
                for k in ("citation", "invalid", "unknown", "out_of_range", "source", "tokens"):
                    self.assertEqual(grade[k], checked[k])
                self.assertEqual(grade["cited_exact"], grade["exact"] and checked["citation"])
        self.assertEqual(study.report(rows), summary)


if __name__ == "__main__":
    main()
