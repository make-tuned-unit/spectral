"""Check the event review, baseline, archived grades and source positions offline."""
import json
from pathlib import Path
import unittest
from zipfile import ZipFile

import calendar_answers as reader
import check_event_slots as slots
import event_score as audit


class EventTests(unittest.TestCase):
    def setUp(self):
        self.job = {"text": "I flew yesterday.", "question": "When did you fly?",
                    "date": "2024-03-01", "proposed": "2024-03-01"}
        self.event = {"basis": "relative_day", "recorded_on": self.job["date"],
                      "phrase": "yesterday", "decision": {"Ok": "29 February 2024"},
                      "matched": [["fly", "flew"]], "missing": []}

    def test_review_cannot_invent_a_time_or_a_witness(self):
        for change in [{"recorded_on": "2024-02-28"}, {"basis": "copied_period"},
                       {"phrase": "tomorrow"}, {"decision": {"Ok": "28 February 2024"}},
                       {"matched": []}, {"decision": {"Err": "unrecognized"}},
                       {"missing": ["home", "return"]}]:
            with self.assertRaises(ValueError):
                audit.clock_reading(self.job, None, {**self.event, **change})
        with self.assertRaises(ValueError):
            audit.policies({0: self.job}, {0: None}, {})

    def test_diagnostic_cannot_leak_a_withheld_alternative(self):
        declined = {**self.event, "decision": {"Err": "subject"}}
        checks = audit.policies({0: self.job}, {0: None}, {0: declined})
        for arm in ("prior", "linked", "extended"):
            self.assertIsNone(checks[arm][0])
        self.assertEqual(checks["clock_only"][0]["suggestion"], "29 February 2024")
        accepted = audit.policies({0: self.job}, {0: None}, {0: self.event})
        self.assertIsNone(accepted["linked"][0])
        self.assertEqual(accepted["extended"], accepted["clock_only"])

    def test_each_copied_period_requires_the_same_baseline(self):
        job = {**self.job, "text": "I flew last month."}
        event = {**self.event, "phrase": "last month", "basis": "copied_period",
                 "decision": {"Ok": "February 2024"}}
        previous = {"phrase": "last month", "recorded_on": job["date"],
                    "suggestion": "February 2024"}
        checks = audit.policies({0: job}, {0: previous}, {0: event})
        self.assertTrue(all(v == {0: previous} for v in checks.values()))
        with self.assertRaises(ValueError):
            audit.policies({0: job}, {0: previous}, {0: None})
        with self.assertRaises(ValueError):
            audit.policies({0: job}, {0: previous}, {0: {**event, "phrase": "next month"}})


class PublishedTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.docs = Path(__file__).resolve().parents[1] / "docs"
        cls.summary = json.loads((cls.docs / "event-date-results.json").read_bytes())
        with ZipFile(cls.docs / "assets/event-dates.zip") as z:
            cls.events = json.loads(z.read("events.json"))
            cls.grades = json.loads(z.read("event-details.json"))
            cls.slots = json.loads(z.read("slots.json"))

    def test_original_and_prior_unchanged_and_every_question_accounted_for(self):
        with ZipFile(self.docs / "assets/period-answers.zip") as z:
            old = json.loads(z.read("details.json"))
            prior = json.loads(z.read("checks.json"))
        self.assertEqual(set(self.events), set(prior))
        self.assertEqual(set(self.grades), set(old))
        self.assertEqual(self.summary["distinct_checks"], len(prior))
        self.assertEqual(self.summary["events_sha256"], reader.fingerprint(self.events))
        self.assertEqual(self.summary["details_sha256"], reader.fingerprint(self.grades))
        for name, rows in self.grades.items():
            self.assertEqual(len(rows), 320)
            for row, previous in zip(rows, old[name], strict=True):
                for key in ("id", "conversation", "request", "check", "original"):
                    self.assertEqual(row[key], previous[key])
                self.assertEqual(row["prior"], previous["checked"])
                event = self.events.get(row["check"])
                accepted = event and "Ok" in event["decision"]
                if previous["changed"]:
                    self.assertEqual(event["basis"], "copied_period")
                    self.assertEqual(row["clock_only"], row["prior"])
                expected = row["prior"] if accepted else row["original"]
                self.assertEqual(row["linked"], expected)
                self.assertEqual(row["extended"], row["clock_only"] if accepted else row["original"])
                if not event:
                    self.assertEqual(row["clock_only"], row["original"])
                for arm in audit.POLICIES:
                    for key in ("source", "citation", "unknown", "out_of_range", "invalid", "tokens"):
                        self.assertEqual(row[arm][key], row["original"][key])
                    self.assertEqual(row[arm]["cited_exact"], row[arm]["exact"] and row[arm]["citation"])
            self.assertEqual(self.summary["results"][name], audit.report(rows, self.events))

    def test_stress_checks_respect_frozen_positions(self):
        with ZipFile(self.docs / "assets/calendar-answers.zip") as z:
            cases = {c["id"]: c for c in map(json.loads, z.read("locomo-rows.jsonl").splitlines())
                     if c["category"] == "temporal"}
        self.assertEqual(set(self.slots), {"balanced", "dialogue"})
        for name, group in self.slots.items():
            self.assertEqual(group["positions"], len(cases) * 6)
            rows = group["candidates"]
            self.assertEqual(len({(r["id"], r["number"]) for r in rows}), len(rows))
            for row in rows:
                case = cases[row["id"]]
                self.assertTrue(1 <= row["number"] <= 6)
                self.assertEqual(row["source"], case["arms"][name]["selected"][row["number"] - 1])
                self.assertEqual(row["annotated"], row["source"] in case["evidence"])
            self.assertEqual(group["results"], slots.counts(rows))

    def test_report_table_matches_replay(self):
        lines = (self.docs / "EVENT_DATES.md").read_text().splitlines()
        table = [line.split("|")[2:-1] for line in lines if line.startswith(("| Gemma", "| MiniCPM"))]
        names = [audit.period.PRIMARY, "minicpm_balanced", "minicpm_dialogue",
                 "minicpm_bm25", "minicpm_bm25_window"]
        for name, cells in zip(names, table, strict=True):
            stats = self.summary["results"][name]
            change = stats["extended_vs_prior"]
            expected = [stats["prior"]["vs_original"]["original"],
                        *[stats[p]["vs_original"][p] for p in ("prior", "linked", "extended")],
                        change["wins"], change["losses"]]
            self.assertEqual(list(map(int, cells)), expected)


if __name__ == "__main__":
    unittest.main()
