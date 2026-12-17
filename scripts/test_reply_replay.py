"""Validate short contexts, source provenance, reader grades and the published summaries."""
import hashlib
import json
from pathlib import Path
import unittest
from zipfile import ZipFile

import calendar_answers as reader
import calendar_score as scoring
import reply_replay as replay
import reply_score as answers
import reply_timing

DOCS = Path(__file__).resolve().parents[1] / "docs"


class SelectionTests(unittest.TestCase):
    def test_pool_preserves_first_link_and_episode_boundary(self):
        texts = ["a", "b", "c", "d", "last"]
        result = list(replay.pool([1, 3, 0], [0, 0, 1, 1, 1], texts))
        self.assertEqual(result, [(1, "b", None), (3, "d", None), (0, "a", 1),
                                  (2, "c", 3), (4, "last", 3)])
        self.assertEqual(list(replay.pool([0], [0, 0], ["é" * 3000, "b"])), [(1, "b", 0)])
        self.assertEqual(replay.fit(["a", "b", "c"], {"a": 4, "b": 2, "c": 1}, 3), ["b", "c"])

    def test_rejects_positions_outside_snapshot_and_changed_delivery(self):
        row = {k: [0, 1] for k in ("balanced", "bm25", "dialogue", *replay.PREFERENCES)}
        replay.check_orders(row, [0, 1])
        for order in ([0, 0], [0, -1], [True, 0], [0, 2], [1]):
            with self.assertRaises(ValueError):
                replay.check_orders({**row, "speaker": order}, [0, 1])
        with self.assertRaises(ValueError):
            replay.check_orders(row, [1, 0])

    def test_first_and_reciprocal_rank_count_misses(self):
        rows = []
        for order in (["a", "b"], ["b", "a"], ["b"]):
            arm = replay.selected(order, {"a"}, [], {"a": 2, "b": 1})
            rows.append({"evidence": ["a"], "spans": 0, "arms": {"trial": arm}})
        stats = replay.summary(rows, "trial")
        self.assertEqual((stats["first"], stats["supported"], stats["mrr"]), (1, 2, 0.5))


class PublishedTests(unittest.TestCase):
    def test_headline_tables_match_machine_readable_results(self):
        rank = json.loads((DOCS / "reply-ranking-results.json").read_bytes())
        answer = json.loads((DOCS / "reply-answer-results.json").read_bytes())
        guide = (DOCS / "REPLY_RANKING.md").read_text()
        names = ("bm25", "balanced", "bm25_window", "dialogue", "speaker", "content", "combined")
        labels = ("BM25", "Balanced", "BM25 with neighbors", "Dialogue", "Speaker", "Content", "Combined")
        for name, label in zip(names, labels, strict=True):
            m = rank["locomo"]["metrics"]["overall"][name]
            self.assertIn(f"| {label} | {m['found']:,} | {m['recall_pct']:.2f}% | {m['complete']} | "
                          f"{m['zero']} | {m['first']} | {m['mrr']:.4f} | {m['mean_bytes']:.1f} |", guide)
            q = rank["qmsum"]["metrics"]["overall"][name]
            self.assertIn(f"| {label} | {q['found']} | {q['spans_hit']} | {q['zero']} | "
                          f"{q['first']} | {q['mrr']:.4f} |", guide)
            if name in answers.ORDER:
                a = answer["totals"][name]
                fields = ("covered", "first", "citation", "exact", "cited_exact", "reviewed", "unknown")
                self.assertIn("| " + " | ".join([label, *(str(a[k]) for k in fields),
                                                 f"{a['mean_tokens']:.2f}"]) + " |", guide)

    def test_timing_pairs_use_the_same_frozen_orders(self):
        with ZipFile(DOCS / "assets/reply-ranking.zip") as archive:
            ranks = list(map(json.loads, archive.read("locomo.ranks").splitlines()))
        with ZipFile(DOCS / "assets/reply-timing.zip") as archive:
            for stage in ("before", "after"):
                expected = json.loads(archive.read(f"{stage}/timing.json"))
                for direction in ("forward", "reverse"):
                    pairs = map(json.loads, archive.read(f"{stage}/{direction}.jsonl").splitlines())
                    self.assertEqual(reply_timing.summary(ranks, pairs), expected[direction])

    def test_rankings_and_every_paired_interval(self):
        results = json.loads((DOCS / "reply-ranking-results.json").read_bytes())
        with ZipFile(DOCS / "assets/reply-ranking.zip") as z:
            all_rows = json.loads(z.read("reply-details.json"))
            for name, n in (("locomo", 1438), ("qmsum", 244)):
                rows = all_rows[name]
                self.assertEqual(len({r["id"] for r in rows}), n)
                self.assertEqual(len(rows), n)
                ranks = list(map(json.loads, z.read(name + ".ranks").splitlines()))
                live = list(map(json.loads, z.read(name + ".live").splitlines()))
                controls = iter(map(json.loads, z.read(name + ".control").splitlines()))
                for group, delivery in zip(ranks, live, strict=True):
                    for order, actual in zip(group, delivery, strict=True):
                        replay.check_orders(order, actual)
                        self.assertEqual(next(controls), actual)
                        self.assertEqual(len(set(next(controls))), min(6, len(order["bm25"])))
                self.assertEqual(list(controls), [])
                for row in rows:
                    arms = row["arms"]
                    self.assertLessEqual(arms["capped"]["bytes"], arms["dialogue"]["bytes"])
                    self.assertTrue(set(arms["capped"]["selected"]) <= set(arms["combined"]["selected"]))
                    for arm in arms.values():
                        ids = arm["selected"]
                        self.assertEqual(len(ids), len(set(ids)))
                        self.assertLessEqual(len(ids), 6)
                        self.assertLessEqual(arm["bytes"], 6000)
                        self.assertEqual(arm["found"], len(set(ids).intersection(row["evidence"])))
                self.assertEqual(results[name], replay.report(rows))

    def test_reader_control_grades_citations_and_summary(self):
        result = json.loads((DOCS / "reply-answer-results.json").read_bytes())
        with ZipFile(DOCS / "assets/reply-ranking.zip") as archive:
            cases = {r["id"]: r for r in json.loads(archive.read("reply-details.json"))["locomo"]
                     if r["category"] == "temporal"}
            self.assertEqual(hashlib.sha256(archive.read("locomo.ranks")).hexdigest(), result["ranks_sha256"])
        with ZipFile(DOCS / "assets/event-dates.zip") as archive:
            old = json.loads(archive.read("event-details.json"))
        with ZipFile(DOCS / "assets/reply-answers.zip") as archive:
            grades = json.loads(archive.read("reply-grades.json"))
            checks = json.loads(archive.read("reply-checks.json"))
            raw = archive.read("reply-model.jsonl")
            self.assertEqual(hashlib.sha256(raw).hexdigest(), result["predictions_sha256"])
            self.assertEqual(hashlib.sha256(archive.read("reply-notes.json")).hexdigest(), answers.NOTES)
        self.assertEqual(reader.fingerprint(grades), result["details_sha256"])
        self.assertEqual(reader.fingerprint(checks), result["checks_sha256"])
        preds = {p["request"]: p for p in map(json.loads, raw.splitlines())}
        self.assertEqual({r["combined"]["request"] for r in grades}, set(preds))
        self.assertEqual(len(grades), 320)
        self.assertEqual(set(cases), {r["id"] for r in grades})
        used = set()
        for i, row in enumerate(grades):
            case = cases[row["id"]]
            for name in answers.ORDER:
                grade = row[name]
                ids = case["arms"][name]["selected"]
                self.assertEqual(grade["covered"], bool(case["arms"][name]["found"]))
                self.assertEqual(grade["first"], ids[0] in case["evidence"])
                self.assertEqual(grade["cited_exact"], grade["citation"] and grade["exact"])
                if grade["check"]:
                    used.add(grade["check"])
                event = checks["events"].get(grade["check"])
                self.assertEqual(grade["changed"], bool(event and "Ok" in event["decision"]))
                if not grade["changed"]:
                    self.assertEqual(grade["reviewed"], grade["cited_exact"])
                if name == "combined":
                    pred = preds[grade["request"]]
                    self.assertEqual(pred["model"], reader.DIGEST)
                    parsed = scoring.grade(pred, "", case["evidence"], ids)
                    for key in ("citation", "source", "invalid", "unknown", "tokens", "out_of_range"):
                        self.assertEqual(grade[key], parsed[key])
                else:
                    prior = old["minicpm_" + name][i]
                    self.assertEqual(prior["id"], row["id"])
                    self.assertEqual(grade["request"], prior["request"])
                    self.assertEqual(grade["reviewed"], prior["extended"]["cited_exact"])
                    for k, v in prior["original"].items():
                        self.assertEqual(grade[k], v)
        self.assertEqual(used, set(checks["events"]))
        self.assertEqual(used, set(checks["prior"]))
        for key, value in answers.report(grades).items():
            self.assertEqual(value, result[key])


if __name__ == "__main__":
    unittest.main()
