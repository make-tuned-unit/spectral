"""Offline checks of the copied-day experiment and its published paired results."""
import hashlib
import json
from pathlib import Path
import unittest
from zipfile import ZipFile

import calendar_answers as reader
import calendar_score as scoring
import period_answers as study
import period_score as audit


def prediction(answer="March 1st, 2024", number=2, finish="stop"):
    return {"request": "sample", "reply": json.dumps({"answer": answer, "source": number}),
            "finish": finish, "tokens": 77}


class PeriodTests(unittest.TestCase):
    def setUp(self):
        self.case = {"id": "locomo_0_0", "conversation": 0, "question": "When did it sail?",
                     "ids": ["hidden-id", "another-id"],
                     "sources": [{"date": "2023-01-01", "text": "Other message"},
                                 {"date": "2024-03-01", "text": "We sailed last week."}]}
        self.job = audit.proposal(self.case, prediction())
        self.reading = {"recorded_on": "2024-03-01", "phrase": "last week",
                        "suggestion": "the week before 1 March 2024"}

    def test_only_cited_source_and_no_labels(self):
        self.assertEqual(self.job, {"question": self.case["question"], "date": "2024-03-01",
                                    "text": "We sailed last week.", "proposed": "2024-03-01"})
        for pred in (prediction(number=0), prediction(number=True), prediction(number=3),
                     prediction(finish="length"), prediction("unknown"), prediction("March 2024"),
                     prediction("31 February 2024"), prediction("about 1 March 2024"),
                     {**prediction(), "reply": "bad json"}):
            self.assertIsNone(audit.proposal(self.case, pred))

    def test_independent_period_and_anchor_checks(self):
        jobs = {"job": self.job}
        audit.validate(jobs, {"job": self.reading})
        audit.validate(jobs, {"job": None})
        for wrong in ({}, {"job": self.reading, "extra": None},
                      {"job": {**self.reading, "phrase": "next week"}},
                      {"job": {**self.reading, "suggestion": "23 February 2024"}},
                      {"job": {**self.reading, "recorded_on": "2023-02-02"}}):
            with self.assertRaises(ValueError):
                audit.validate(jobs, wrong)
        with self.assertRaises(ValueError):
            audit.validate({"job": {**self.job, "proposed": "2024-02-27"}}, {"job": self.reading})

    def test_a_valid_review_can_gain_lose_or_leave_a_miss(self):
        group = [(self.case, prediction(), "job")]
        for gold, evidence, outcomes in [
            (self.reading["suggestion"], ["another-id"], (False, True)),
            ("2024-03-01", ["another-id"], (True, False)),
            (self.reading["suggestion"], ["hidden-id"], (False, False))
        ]:
            data = [{"qa": [{"answer": gold, "evidence": evidence}]}]
            row = audit.grade(group, {"job": self.reading}, data)[0]
            self.assertEqual(tuple(row[a]["cited_exact"] for a in audit.PAIR), outcomes)
            self.assertEqual([row[a]["source"] for a in audit.PAIR], [2, 2])
            self.assertEqual(row["original"]["citation"], row["checked"]["citation"])

    def test_new_reader_keeps_instructions_and_options(self):
        ctx = {"calendar": "original dated messages"}
        old = reader.request(self.case["question"], ctx["calendar"])
        new = study.request(self.case, ctx)
        self.assertEqual(new.pop("model"), study.MODEL)
        self.assertEqual(new.pop("keep_alive"), "1m")
        self.assertEqual(old.pop("model"), reader.MODEL)
        self.assertEqual(old, new)


class PublishedPeriodTests(unittest.TestCase):
    def test_guide_matches_the_fixed_primary_and_all_controls(self):
        docs = Path(__file__).resolve().parents[1] / "docs"
        report = json.loads((docs / "period-answer-results.json").read_bytes())
        guide = (docs / "PERIOD_ANSWERS.md").read_text()
        rows = [line.split("|")[1:-1] for line in guide.splitlines()
                if line.startswith(("| Gemma", "| MiniCPM"))]
        names = [audit.PRIMARY, "minicpm_balanced", "minicpm_dialogue",
                 "minicpm_bm25", "minicpm_bm25_window"]
        for key, cells in zip(names, rows, strict=True):
            result = report["results"][key]
            m = result["primary"]
            self.assertEqual(m["n"], 320)
            bounds = " to ".join(f"{x:+.2f}" if x else "0.00"
                                 for x in m["conversation_bootstrap_95_pp"])
            values = [m["original"], m["checked"], result["changed"],
                      m["wins"], m["ties"], m["losses"]]
            self.assertEqual([v.strip() for v in cells[1:]], [*map(str, values), bounds])
        with ZipFile(docs / "assets/period-answers.zip") as archive:
            details = json.loads(archive.read("details.json"))
        gained = {r["id"] for group in details.values() for r in group
                  if r["checked"]["cited_exact"] and not r["original"]["cited_exact"]}
        self.assertIn(f"**{len(gained)} distinct questions**", guide)

    def test_published_results_and_baselines(self):
        docs = Path(__file__).resolve().parents[1] / "docs"
        report = json.loads((docs / "period-answer-results.json").read_bytes())
        with ZipFile(docs / "assets/period-answers.zip") as archive:
            raw = archive.read("gemma.jsonl")
            details = json.loads(archive.read("details.json"))
            checks = json.loads(archive.read("checks.json"))
        self.assertEqual(hashlib.sha256(raw).hexdigest(), report["predictions_sha256"])
        self.assertEqual(reader.fingerprint(checks), report["checks_sha256"])
        with ZipFile(docs / "assets/retrieval-answers.zip") as archive:
            previous = archive.read("predictions.jsonl")
            baseline = list(map(json.loads, archive.read("details.jsonl").splitlines()))
        self.assertEqual(hashlib.sha256(previous).hexdigest(), audit.PREVIOUS)
        with ZipFile(docs / "assets/calendar-answers.zip") as archive:
            frozen = archive.read("locomo-rows.jsonl")
            self.assertEqual(hashlib.sha256(frozen).hexdigest(), reader.ROWS)
            cases = [r for r in map(json.loads, frozen.splitlines()) if r["category"] == "temporal"]
        self.assertEqual(len(cases), 320)
        self.assertEqual(report["primary"], audit.PRIMARY)
        expected = {audit.PRIMARY} | {"minicpm_" + name for name in audit.RANKINGS}
        self.assertEqual(set(details), expected)
        self.assertEqual(set(report["results"]), expected)
        preds = {}
        for source, digest in [(raw, study.DIGEST), (previous, reader.DIGEST)]:
            for pred in map(json.loads, source.splitlines()):
                self.assertEqual(pred["model"], digest)
                self.assertNotIn(pred["request"], preds)
                preds[pred["request"]] = pred
        used, checked = set(), set()
        for name, rows in details.items():
            ranking = name.split("_", 1)[1]
            for row, case, earlier in zip(rows, cases, baseline, strict=True):
                self.assertEqual(row["id"], case["id"])
                self.assertEqual(row["conversation"], case["conversation"])
                used.add(row["request"])
                pred = preds[row["request"]]
                if name == audit.PRIMARY:
                    self.assertEqual(pred["model"], study.DIGEST)
                else:
                    self.assertEqual(row["request"], earlier[ranking]["request"])
                    for k, value in row["original"].items():
                        self.assertEqual(earlier[ranking][k], value)
                ids = case["arms"][ranking]["selected"][:6]
                attribution = scoring.grade(pred, "", case["evidence"], ids)
                for k in ("source", "citation", "out_of_range", "invalid", "unknown", "tokens"):
                    self.assertEqual(row["original"][k], attribution[k])
                    self.assertEqual(row["checked"][k], attribution[k])
                for arm in audit.PAIR:
                    self.assertEqual(row[arm]["cited_exact"], row[arm]["exact"] and attribution["citation"])
                if row["check"] is not None:
                    checked.add(row["check"])
                    self.assertIn(row["check"], checks)
                self.assertEqual(row["changed"], checks.get(row["check"]) is not None)
                if not row["changed"]:
                    self.assertEqual(row["original"], row["checked"])
            self.assertEqual(report["results"][name], audit.report(rows))
        self.assertEqual(used, set(preds))
        self.assertEqual(checked, set(checks))


if __name__ == "__main__":
    unittest.main()
