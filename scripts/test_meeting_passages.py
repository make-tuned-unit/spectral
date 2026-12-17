"""Recheck QMSum predictions, turn budgets, controls and paired reports without source dialogue."""
from pathlib import Path
import hashlib
import json
import math
from statistics import median
import unittest
from zipfile import ZipFile

import evidence_replay as evidence
import meeting_inputs as inputs
import meeting_score as score
import meeting_timing as timing

DOCS = Path(__file__).resolve().parents[1] / "docs"
ARCHIVE = DOCS / "assets/meeting-passages.zip"


class MeetingTests(unittest.TestCase):
    def test_prediction_never_sends_spans_answers_or_topics(self):
        q = {"query": "Where?", "answer": "SECRET", "relevant_text_span": [[0, 1], [1, 1]]}
        v = {"meeting_transcripts": [{"speaker": "Zoë", "content": " Café "}]*2,
             "specific_query_list": [q], "topic_list": ["SECRET"]}
        ranks = [[{"balanced": [0], "bm25": [0]}]]
        for obj in [inputs.live(v), *inputs.ordered([v], ranks), *inputs.ranking_inputs([v])]:
            for field in ("SECRET", "answer", "accepted", "relevant_text_span", "topic_list"):
                self.assertNotIn(field, json.dumps(obj))
        train, = inputs.ordered([v], ranks, training=True)
        self.assertEqual(train["queries"][0]["accepted"], [0, 1])
        self.assertEqual(train["texts"], ["Zoë: Café"]*2)
        self.assertNotIn("SECRET", json.dumps(train))

    def test_provenance_is_nearest_with_ranked_ties_and_distinct_direct_hits(self):
        costs = [9]*14
        anchors = [4, 0]
        self.assertEqual(score.selection([[2, 4], [0, None], [12, 4]], anchors, costs), [2, 0, 12])
        for malformed in [[[2, 0]], [[13, 4]], [[4, 4]], [[0, None], [0, None]],
                          [[2, None]], [[True, 0]], [[14, 4]], [[-1, 0]]]:
            with self.assertRaises(ValueError):
                score.selection(malformed, anchors, costs)
        with self.assertRaises(ValueError):
            score.selection([[0, None]], [0], [6001])

    def test_actual_cost_cap_applies_to_each_question_and_both_limits(self):
        self.assertEqual(score.limit_at_cost([0, 1, 2, 3], [9, 4, 5, 2], 2, 6), [1, 3])
        self.assertEqual(score.limit_at_cost([0, 1], [2, 2], 1, 8), [0])
        self.assertEqual(score.limit_at_cost([0], [1], 0, 500), [])
        row = {"conversation": 0, "orders": {"neighborhood": [1, 0], "dialogue": [0]},
               "costs": {"0": 2, "1": 4}, "spans": [[0, 1], [1, 3]]}
        scored = score.measure(row, 6)
        self.assertEqual(len(scored["evidence"]), 4)
        self.assertEqual(scored["arms"]["neighborhood"]["found"], 2)
        self.assertEqual(scored["arms"]["neighborhood"]["spans_hit"], 2)
        self.assertEqual(scored["arms"]["capped"]["selected"], [0])


class PublishedTests(unittest.TestCase):
    def test_paired_builds_cover_every_question_and_reproduce_the_table(self):
        archive = DOCS / "assets/meeting-latency.zip"
        self.assertEqual(hashlib.sha256(archive.read_bytes()).hexdigest(),
                         "2b8280a721a26fdcd811ab84ed2f5edfa9afb9b9fd60ad0b802a04cd09ebc283")
        guide = (DOCS / "MEETING_PASSAGES.md").read_text()
        with ZipFile(ARCHIVE) as replay, ZipFile(archive) as z:
            manifest = json.loads(z.read("manifest.json"))
            self.assertEqual(manifest["columns"], list(timing.METRICS))
            self.assertEqual(manifest["unit"], "nanoseconds")
            for s, label in (("val", "Validation"), ("tst", "Test")):
                rows = list(map(json.loads, z.read(f"{s}.jsonl").splitlines()))
                ids = [json.loads(line)["id"] for line in replay.read(f"{s}/grades.jsonl").splitlines()]
                self.assertEqual([qid for qid, _ in rows], ids)
                for _, passes in rows:
                    self.assertEqual(len(passes), 2)
                    for before, after in passes:
                        for ns in (before, after):
                            self.assertEqual(len(ns), 3)
                            self.assertTrue(all(type(n) is int and n > 0 for n in ns))
                result = timing.summary(rows)
                self.assertEqual(manifest["summaries"][s], result)
                interval = timing.delivery_interval(rows)
                self.assertEqual(manifest["delivery_interval_ns"][s], interval)
                self.assertIn("–".join(f"{v / 1e6:.3f}" for v in interval) + " ms", guide)
                for metric, values in result.items():
                    m = values["both"]
                    times = [" → ".join(f"{v / 1e6:.2f}" for v in m[key]) for key in ("median_ns", "p95_ns")]
                    self.assertIn(f"| {label} | {metric.capitalize()} | {times[0]} | {times[1]} | "
                                  f"{m['median_saving_ns'] / 1e6:.3f} | {m['faster']} / {2 * len(rows)} |", guide)

    def test_weights_and_control_orders(self):
        self.assertEqual(hashlib.sha256(ARCHIVE.read_bytes()).hexdigest(),
                         "7934e69435243785002f52b55772e6edceb7b2fb2cc64a0153ff589bfba946d5")
        with ZipFile(ARCHIVE) as z, ZipFile(DOCS / "assets/reply-ranking.zip") as old:
            self.assertEqual(z.read("tst.ranks"), old.read("qmsum.ranks"))
            self.assertEqual(hashlib.sha256(z.read("train.ranks")).hexdigest(),
                             "553d327456eddd3ede441b5d79ca62276bf97a10f8a924dfc7809b2b635161a9")
            for name, sha in score.MODELS.items():
                raw = z.read(f"models/{name}.model")
                self.assertEqual(hashlib.sha256(raw).hexdigest(), sha)
                wire = json.loads(raw)
                self.assertEqual(set(wire), {"version", "cues", "weights"})
                self.assertEqual(wire["version"], 1)
                self.assertEqual(wire["cues"].lower(), name)
                self.assertEqual(len(wire["weights"]), 44)
                self.assertTrue(all(type(x) is int and -32768 <= x <= 32767 for x in wire["weights"]))

    def test_live_choices_match_the_independent_orders_and_all_scores(self):
        with ZipFile(ARCHIVE) as z:
            for s, label in (("val", "val"), ("tst", "test")):
                def read(name):
                    return list(map(json.loads, z.read(name).splitlines()))
                self.assertEqual(hashlib.sha256(z.read(f"{s}.ranks")).hexdigest(), score.RANKS[s])
                ranks = read(f"{s}.ranks")
                live = read(f"{s}/live.jsonl")
                batch = read(f"{s}/positions.jsonl")
                rows = read(f"{s}/grades.jsonl")
                iterator = iter(rows)
                for ci, triple in enumerate(zip(ranks, batch, live, strict=True)):
                    for qi, (r, choices, observed) in enumerate(zip(*triple, strict=True)):
                        row = next(iterator)
                        self.assertEqual(row["id"], f"{s}_{ci}_{qi}")
                        self.assertEqual(choices["neighborhood"], observed)
                        sparse = {int(k): v for k, v in row["costs"].items()}
                        # The archive omits unselected turns. Any such turn must fail the budget.
                        costs = [sparse.get(i, 6001) for i in range(max(sparse, default=-1) + 1)]
                        for k, outputs in choices.items():
                            prior = r["bm25" if k == "bm25_neighborhood" else "balanced"]
                            order = score.selection(outputs, prior, costs)
                            self.assertEqual(row["orders"][k], order)
                        self.assertEqual(row["orders"]["dialogue"], r["dialogue"])
                        for n in (6, 40):
                            measured = score.measure(row, n)["arms"]
                            for m in measured.values():
                                self.assertLessEqual(m["bytes"], 6000)
                                self.assertLessEqual(len(m["selected"]), n)
                            self.assertLessEqual(measured["capped"]["bytes"], measured["dialogue"]["bytes"])
                            self.assertLessEqual(len(measured["capped"]["selected"]),
                                                 len(measured["dialogue"]["selected"]))
                self.assertIsNone(next(iterator, None))
                saved = json.loads((DOCS / f"meeting-passages-{label}.json").read_bytes())
                self.assertEqual(score.report(rows, s), saved)
                for n in (6, 40):
                    measures = [score.measure(r, n) for r in rows]
                    control = evidence.compare(measures, "dialogue", "neighborhood")
                    change = saved[str(n)]["paired"]["dialogue_to_neighborhood"]["coverage"]
                    self.assertEqual(control["net_turns"], change["net"])
                    self.assertAlmostEqual(control["delta_pp"], change["difference_pp"], delta=0.006)

    def test_public_numbers_match(self):
        guide = (DOCS / "MEETING_PASSAGES.md").read_text()
        for label in ("val", "test"):
            report = json.loads((DOCS / f"meeting-passages-{label}.json").read_bytes())
            for k, m in report["40"]["metrics"].items():
                self.assertIn(f"| `{k}` | {m['found']:,} | {m['recall_pct']:.2f}% | {m['spans_hit']} | "
                              f"{m['zero']} | {m['mean_turns']:.1f} | {m['mean_bytes']:,.1f} |", guide)
            for k in ("dialogue", "neighborhood"):
                split = "Validation" if label == "val" else "Test"
                m = report["6"]["metrics"][k]
                self.assertIn(f"| {split} | {k.title()} | {m['found']} | {m['spans_hit']} | "
                              f"{m['zero']} | {m['first']} |", guide)

    def test_timing_table_uses_paired_queries_in_both_orders(self):
        for version, suffix in (("Original", "time"), ("Optimized", "current")):
            with self.subTest(version=version):
                self.check_control_times(version, suffix)

    def check_control_times(self, version, suffix):
        timing = json.loads((DOCS / f"meeting-passages-{suffix}.json").read_bytes())
        self.assertEqual((timing["split"], timing["unit"]), ("tst", "ns"))
        guide = (DOCS / "MEETING_PASSAGES.md").read_text()
        with ZipFile(ARCHIVE) as z:
            ids = [json.loads(line)["id"] for line in z.read("tst/grades.jsonl").splitlines()]
        self.assertEqual([q[0] for q in timing["queries"]], ids)

        def stats(times):
            p95 = sorted(times)[math.ceil(len(times) * 0.95) - 1]
            return f"{median(times):.2f} / {p95:.2f} ms"

        for p, label in enumerate(("first", "second")):
            base, model = [], []
            for qid, *passes in timing["queries"]:
                first, second = passes[p]
                self.assertGreater(min(first, second), 0)
                if (int(qid.split("_")[-1]) + p) % 2 == 0:
                    first, second = second, first
                base.append(first / 1e6)
                model.append(second / 1e6)
            delta = median(b - a for a, b in zip(base, model))
            self.assertIn(f"| {version} {label} | {stats(base)} | {stats(model)} | {delta:.2f} ms |", guide)


if __name__ == "__main__":
    unittest.main()
