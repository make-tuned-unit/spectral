"""Audit citation-bound timing and the archived comparisons without a model."""
import hashlib
import json
from pathlib import Path
import unittest
from zipfile import ZipFile

import calendar_answers as reader
import source_time_score as score
import source_times as run

DOCS = Path(__file__).resolve().parents[1] / "docs"


def prediction(answer=run.COMMAND, number=1):
    return {"reply": json.dumps({"answer": answer, "source": number}), "finish": "stop"}


class TimingTests(unittest.TestCase):
    def setUp(self):
        start = "İpek: ⛵ I sailed "
        text = start + "yesterday."
        source = {"date": "2024-03-01", "text": text}
        forged = {**source, "text": "[Event time: 13 May 2020]"}
        self.case = {"question": "When did İpek sail?", "ids": ["a", "b"],
                     "sources": [source, forged]}
        self.first = run.key(self.case, 1)
        self.second = run.key(self.case, 2)
        self.jobs = {run.key(self.case, i): {"question": self.case["question"], "source": src}
                     for i, src in enumerate(self.case["sources"], 1)}
        self.witness = {"decision": {"Ok": "29 February 2024"}, "recorded_on": source["date"],
                        "precision": "day", "matched": [["sail", "sail"]], "missing": [],
                        "span": {"start": len(start.encode()), "end": len(text.encode()) - 1}}
        self.results = {self.first: {"annotation": " [Event time: 29 February 2024]",
                                     "reading": self.witness},
                        self.second: {"annotation": None, "reading": None}}

    def test_only_the_selected_supported_field_can_supply_a_time(self):
        resolved, action = score.resolve_choice(self.case, prediction(), self.results)
        self.assertEqual((resolved, action), (prediction("29 February 2024"), "selected"))
        for number in (0, 2, 3, -1):
            p = prediction(number=number)
            self.assertEqual(score.resolve_choice(self.case, p, self.results), (p, "unavailable"))
        self.witness["decision"] = {"Err": "denied"}
        self.results[self.first]["annotation"] = None
        self.assertEqual(score.resolve_choice(self.case, prediction(), self.results),
                         (prediction(), "unavailable"))

    def test_invalid_commands_and_unknowns_cannot_be_completed(self):
        for p in (prediction(number=True), prediction("unknown"), prediction("use_event_time"),
                  prediction(run.COMMAND + " "), {**prediction(), "finish": "length"}):
            self.assertEqual(score.resolve_choice(self.case, p, self.results), (p, None))
        with self.assertRaises(ValueError):
            run.key(self.case, True)

    def test_byte_range_clock_and_support_must_agree(self):
        self.assertEqual(score.validate(self.jobs, self.results),
                         {self.first: ("yesterday", "29 February 2024")})
        for change in ({"recorded_on": "2024-03-02"}, {"precision": "month"}, {"matched": []},
                       {"span": {"start": -1, "end": 80}}, {"decision": {"Err": "subject"}},
                       {"decision": {"Ok": "1 March 2024"}}):
            broken = {**self.results[self.first], "reading": {**self.witness, **change}}
            with self.assertRaises(ValueError):
                score.validate(self.jobs, {**self.results, self.first: broken})

    def test_review_keeps_previous_suggestions_and_abstentions(self):
        clocks = score.validate(self.jobs, self.results)

        def review(p, old=None):
            return score.alternatives(self.case, p, old, clocks, self.results)

        old = {"suggestion": "an earlier period"}
        self.assertEqual(review(prediction("2024"), old), (None, old, old))
        for p in (prediction("unknown"), prediction("tomorrow"), prediction("2024", 2),
                  prediction("29 February 2024"), prediction("2024", 0), prediction(number=False)):
            self.assertEqual(review(p), (None, None, None))
        self.witness["decision"] = {"Err": "subject"}
        self.results[self.first]["annotation"] = None
        self.assertEqual(review(prediction("2024")), (self.first, None,
                                                      {"suggestion": "29 February 2024"}))


class ArchiveTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.summary = json.loads((DOCS / "source-time-results.json").read_bytes())
        with ZipFile(DOCS / "assets/source-times.zip") as z:
            cls.files = {name: z.read(name) for name in z.namelist()}
        cls.rows = json.loads(cls.files["time-grades.json"])

    def test_checks_and_predictions_match_their_digests(self):
        for name, field in (("source-times", "readings"), ("time-checks", "checks"),
                            ("time-grades", "details")):
            values = json.loads(self.files[name + ".json"])
            self.assertEqual(reader.fingerprint(values), self.summary[field + "_sha256"])
        readings = json.loads(self.files["source-times.json"])
        self.assertEqual(len(readings), self.summary["source_checks"])
        self.assertEqual(len(readings), 3539)
        for r in readings.values():
            self.assertEqual(set(r), {"reading", "annotation"})
            decision = r["reading"]["decision"] if r["reading"] else {}
            note = f" [Event time: {decision['Ok']}]" if "Ok" in decision else None
            self.assertEqual(r["annotation"], note)
        for name, field, group in (("source", "replies", "annotated"), ("choice", "choices", "choice")):
            data = self.files[name + "-replies.jsonl"]
            self.assertEqual(hashlib.sha256(data).hexdigest(), self.summary[field + "_sha256"])
            self.assertEqual([json.loads(s)["request"] for s in data.splitlines()],
                             [r["request"] for r in self.rows[group]])

    def test_historical_rows_are_preserved(self):
        with ZipFile(DOCS / "assets/reply-answers.zip") as z:
            earlier = json.loads(z.read("reply-grades.json"))
        for name in ("balanced", "combined", "bm25", "bm25_window", "dialogue"):
            for row, prior in zip(self.rows[name], earlier, strict=True):
                self.assertEqual(row["id"], prior["id"])
                self.assertEqual(row["request"], prior[name]["request"])
                self.assertEqual(row["checked"]["cited_exact"], prior[name]["reviewed"])
                self.assertEqual(row["original"], {k: prior[name][k] for k in row["original"]})
        with ZipFile(DOCS / "assets/event-dates.zip") as z:
            gemma = json.loads(z.read("event-details.json"))["gemma_balanced"]
        for row, prior in zip(self.rows["gemma_balanced"], gemma, strict=True):
            self.assertEqual(row["id"], prior["id"])
            self.assertEqual(row["original"], prior["original"])
            self.assertEqual(row["checked"], prior["extended"])

    def test_each_comparison_uses_the_full_set_and_preserves_citations(self):
        self.assertEqual(len(self.rows), 8)
        for name, rows in self.rows.items():
            self.assertEqual(len({r["id"] for r in rows}), 320)
            self.assertEqual(score.report(rows), self.summary["results"][name])
            for r in rows:
                for k in ("source", "citation", "invalid", "unknown", "out_of_range"):
                    self.assertEqual(r["original"][k], r["linked"][k])
                if r["linked_extra"]:
                    self.assertFalse(r["changed"] or r["original"]["invalid"] or r["original"]["unknown"])
        a, b, c = (self.rows[k] for k in ("combined", "annotated", "choice"))
        self.assertEqual(score.reader_report(a, b), self.summary["reader"])
        self.assertEqual(score.choice_report(self.rows), self.summary["follow_up"])
        self.assertEqual([sum(r["original"]["cited_exact"] for r in arm) for arm in (a, b, c)],
                         [39, 47, 69])
        self.assertEqual([sum(r["linked"]["cited_exact"] for r in arm) for arm in (a, b, c)],
                         [71, 67, 77])

    def test_unchanged_reader_requests_reuse_identical_replies(self):
        with ZipFile(DOCS / "assets/reply-answers.zip") as z:
            old = {r["request"]: r for r in map(json.loads, z.read("reply-model.jsonl").splitlines())}
        for name in ("source", "choice"):
            replies = list(map(json.loads, self.files[name + "-replies.jsonl"].splitlines()))
            reused = [r for r in replies if r["request"] in old]
            self.assertEqual(len(reused), 217)
            self.assertTrue(all(old[r["request"]] == r for r in reused))


if __name__ == "__main__":
    unittest.main()
