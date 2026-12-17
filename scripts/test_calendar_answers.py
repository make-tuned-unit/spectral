"""Offline contracts for the paired temporal evaluation. No model calls."""
import hashlib
import json
from decimal import Decimal, ROUND_HALF_UP
from pathlib import Path
import tempfile
import unittest
from zipfile import ZipFile

import calendar_answers as reader
import calendar_score as scoring


def reply(answer, source, stop="stop"):
    return {"finish": stop, "tokens": 90, "reply": json.dumps({"answer": answer, "source": source})}


class CalendarTests(unittest.TestCase):
    def test_equal_precision_only(self):
        variants = ["02 Sept. 2024", "September 2nd, 2024", "2024-09-02", "2 September 2024"]
        self.assertEqual(len({scoring.normalize(s) for s in variants}), 1)
        self.assertEqual(scoring.normalize(2024), "2024")
        for other in ("2024", "September 2024", "3 September 2024", "2 September",
                      "about 2 September 2024", "2 September 2024 or 2025"):
            self.assertNotEqual(scoring.normalize(other), scoring.normalize(variants[0]))

    def test_answer_and_source_are_independent(self):
        def grade(a, n):
            return scoring.grade(reply(a, n), 2020, {"b", "c"}, ["a", "b"])
        self.assertTrue(grade("2020", 2)["cited_exact"])
        self.assertTrue(grade("2018", 2)["citation"])
        self.assertFalse(grade("2018", 2)["exact"])
        for n in (0, 1, -1, 3):
            result = grade("2020", n)
            self.assertTrue(result["exact"])
            self.assertFalse(result["cited_exact"])
        self.assertFalse(grade("unknown", 2)["cited_exact"])
        self.assertTrue(grade("2020", True)["invalid"])

    def test_invalid_and_unfinished_replies_remain_misses(self):
        for pred in (reply("2020", 1, "length"), reply(2020, 1),
                     {"finish": "stop", "tokens": 50, "reply": "bad output"}):
            result = scoring.grade(pred, "2020", {"a"}, ["a"])
            self.assertTrue(result["invalid"])
            self.assertFalse(result["cited_exact"])

    def test_actor_boundary_and_pairing(self):
        pair = {"dated": "[1] 1 May 2024 | A: Yesterday", "calendar":
                "[1] 1 May 2024 | A: Yesterday [Calendar: yesterday = 30 April 2024]"}
        sample = {"id": "locomo_0_0", "ids": ["D1:1"], "question": "When?", "conversation": 0,
                  "sources": [{"date": "2024-05-01", "text": "A: Yesterday"}]}
        notes = scoring.annotations([sample], [pair])
        self.assertEqual(scoring.from_annotations([sample], notes), [pair])
        with self.assertRaises(ValueError):
            scoring.annotations([sample], [{**pair, "calendar": "different source"}])
        data = [{"qa": [{"answer": "30 April 2024", "evidence": ["D1:1"]}]}]
        req = reader.request("When?", pair["dated"])
        self.assertNotIn("30 April", json.dumps(req))
        self.assertNotIn("D1:1", json.dumps(req))
        predictions = {reader.fingerprint(req): reply("unknown", 0)}
        with self.assertRaises(ValueError):
            scoring.score([sample], [pair], data, predictions)
        other = reader.request("When?", pair["calendar"])
        predictions[reader.fingerprint(other)] = reply("April 30, 2024", 1)
        rows = scoring.score([sample], [pair], data, predictions)
        self.assertEqual(scoring.comparison(rows, "cited_exact")["wins"], 1)
        with self.assertRaises(ValueError):
            scoring.score([sample], [pair], data, {**predictions, "extra": reply("2024", 1)})

    def test_shared_prompt_and_non_independent_rows(self):
        rows = [{"conversation": conv, "dated": {"exact": a}, "calendar": {"exact": b}}
                for conv, a, b in [(0, 0, 1), (0, 0, 1), (1, 1, 0), (1, 0, 0)]]
        pair = scoring.comparison(rows, "exact", 1000)
        self.assertEqual((pair["wins"], pair["ties"], pair["losses"]), (2, 1, 1))
        self.assertEqual(pair["difference_pp"], 25)
        self.assertEqual(pair["conversation_bootstrap_95_pp"], [-50, 100])
        self.assertEqual(scoring.mcnemar(0, 0), 1)
        self.assertEqual(scoring.mcnemar(6, 0), 0.03125)
        self.assertEqual(scoring.mcnemar(0, 6), 0.03125)

    def test_no_mixed_model_or_duplicate_cache(self):
        with tempfile.TemporaryDirectory() as root:
            file = Path(root) / "predictions.jsonl"
            for digest, count in [("changed", 1), (reader.DIGEST, 2)]:
                line = json.dumps({"model": digest, "request": "hash"})
                file.write_text((line + "\n") * count)
                with self.assertRaises(ValueError):
                    reader.load_cache(file)

    def test_published_pairs_and_receipts(self):
        docs = Path(__file__).resolve().parents[1] / "docs"
        retrieval = json.loads((docs / "locomo-evidence.json").read_bytes())
        summary = json.loads((docs / "calendar-answer-results.json").read_bytes())
        self.assertEqual(reader.CORPUS, retrieval["source_sha256"])
        self.assertEqual(reader.ROWS, retrieval["rows_sha256"])
        with ZipFile(docs / "assets/calendar-answers.zip") as archive:
            raw = archive.read("locomo-rows.jsonl")
            self.assertEqual(hashlib.sha256(raw).hexdigest(), reader.ROWS)
            notes = json.loads(archive.read("annotations.json"))
            details = list(map(json.loads, archive.read("details.jsonl").splitlines()))
            replies = archive.read("predictions.jsonl")
            self.assertEqual(hashlib.sha256(replies).hexdigest(), summary.pop("predictions_sha256"))
        temporal = [r for r in map(json.loads, raw.splitlines()) if r["category"] == "temporal"]
        self.assertEqual(len(temporal), 320)
        self.assertEqual(set(notes), {r["id"] for r in temporal})
        records = list(map(json.loads, replies.splitlines()))
        by_key = {p["request"]: p for p in records}
        self.assertEqual(len(records), len(by_key))
        self.assertEqual(set(by_key), {r[a]["request"] for r in details for a in reader.ARMS})
        for case, row in zip(temporal, details, strict=True):
            self.assertEqual((case["id"], case["conversation"]), (row["id"], row["conversation"]))
            ids = case["arms"]["balanced"]["selected"][:6]
            self.assertEqual(len(ids), 6)
            self.assertEqual(len(notes[row["id"]]), len(ids))
            self.assertEqual(row["changed"], any(notes[row["id"]]))
            self.assertEqual(row["covered"], bool(set(ids).intersection(case["evidence"])))
            if not row["changed"]:
                self.assertEqual(row["dated"], row["calendar"])
            for arm in reader.ARMS:
                decision = row[arm]
                pred = by_key[decision["request"]]
                self.assertEqual(pred["model"], reader.DIGEST)
                # Recheck attribution offline. Full answer grading needs the pinned corpus.
                scored = scoring.grade(pred, "", case["evidence"], ids)
                for field in ("citation", "invalid", "unknown", "out_of_range", "source", "tokens"):
                    self.assertEqual(decision[field], scored[field])
                self.assertEqual(decision["cited_exact"], decision["exact"] and scored["citation"])
        self.assertEqual(scoring.report(details), summary)

    def test_guide_matches_all_three_measures(self):
        docs = Path(__file__).resolve().parents[1] / "docs"
        summary = json.loads((docs / "calendar-answer-results.json").read_bytes())
        table = [line for line in (docs / "CALENDAR_ANSWERS.md").read_text().splitlines()
                 if line.startswith("| ") and "%)" in line]
        for key, line in zip(("primary", "answer_only", "citation_only"), table, strict=True):
            measure = summary[key]
            expected = []
            for arm in reader.ARMS:
                rate = Decimal(100 * measure[arm]) / measure["n"]
                percent = rate.quantize(Decimal("0.01"), rounding=ROUND_HALF_UP)
                expected.append(f"{measure[arm]} ({percent}%)")
            expected.extend(str(measure[k]) for k in ("wins", "losses", "ties"))
            self.assertEqual([cell.strip(" *") for cell in line.split("|")[2:-1]], expected)


if __name__ == "__main__":
    unittest.main()
