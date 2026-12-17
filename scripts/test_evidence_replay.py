"""Offline guard for the evidence metrics and the published dashboard."""
import json
from pathlib import Path
import unittest

import evidence_replay as replay
from evidence_report import METHODS


class ReplayTest(unittest.TestCase):
    def setUp(self):
        self.sample = {
            "conversation": {
                "session_1_date_time": "12:01 pm on 1 January, 2025",
                "session_1": [
                    {"speaker": "A", "text": "Why?", "dia_id": "D1:1"},
                    {"speaker": "A", "text": "", "dia_id": "D1:2"},
                    {"speaker": "B", "text": "Café", "dia_id": "D1:3"},
                ],
            },
            "qa": [
                {"question": "Where?", "category": 4, "evidence": ["D1:3"], "answer": "KEY"},
                {"question": "Who?", "category": 1, "evidence": ["D1:1", "D1:2"]},
                {"question": "When?", "category": 5},
            ],
        }
        self.rank = {"balanced": [0], "bm25": [0], "dialogue": [0, 1]}
        self.output = [{"probes": [], "ranks": [self.rank] * 3}]

    def test_no_gold_or_metadata_reaches_reader(self):
        self.assertEqual(replay.payload(self.sample), {
            "sessions": [{"start": "2025-01-01T12:01:00Z", "texts": ["A: Why?", "B: Café"]}],
            "questions": ["Where?", "Who?", "When?"],
        })

    def test_session_hit_is_not_a_turn_hit(self):
        rows, skipped, _ = replay.score([self.sample], self.output)
        self.assertEqual(skipped, ["locomo_0_1"])
        self.assertEqual(len(rows), 1)
        self.assertEqual(replay.summary(rows, "balanced")["zero"], 1)
        self.assertEqual(replay.summary(rows, "dialogue")["complete"], 1)
        self.assertEqual(rows[0]["arms"]["dialogue"]["bytes"], len("A: Why?\nB: Café\n".encode()))

    def test_malformed_replay_fails_closed(self):
        for invalid in ({"balanced": [0, 0]}, {"bm25": [-1]}, {"dialogue": [0]}):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                replay.score([self.sample], [{"probes": [], "ranks": [self.rank | invalid] * 3}])
        self.output[0]["ranks"].pop()
        with self.assertRaises(ValueError):
            replay.score([self.sample], self.output)

    def test_budget_and_boundaries(self):
        self.assertEqual(list(replay.interleave([1], [0, 0, 1])), [1, 0])
        self.assertEqual(replay.pack([0, 1, 1, 2], [6001, 5999, 1]), ([1, 2], 6000))
        self.assertEqual(replay.pack(range(50), [1] * 50), (list(range(40)), 40))

    def test_hitting_a_span_differs_from_retrieving_it_all(self):
        sample = replay.meeting({
            "meeting_transcripts": [{"speaker": "A", "content": text} for text in ("", "a", "b")],
            "specific_query_list": [{"query": "Where?", "relevant_text_span": [["0", "1"], ["2", "2"]]}],
            "general_query_list": [],
        })
        rows, _, _ = replay.score([sample], [{"probes": [], "ranks": [self.rank]}])
        metric = replay.summary(rows, "dialogue")
        self.assertEqual((metric["found"], metric["required"]), (2, 3))
        self.assertEqual((metric["spans_hit"], metric["spans"]), (1, 2))

    def test_published_cases_reproduce_each_headline(self):
        docs = Path(__file__).resolve().parents[1] / "docs"
        html = (docs / "assets/evidence.html").read_text()
        report = json.loads(html.split('id="proof">')[1].split("</script>")[0])
        for name, block in zip(("locomo", "qmsum"), report, strict=True):
            data = json.loads((docs / f"{name}-evidence.json").read_text())
            self.assertEqual(data, block["summary"])
            cases = block["cases"]
            self.assertEqual(len({r[0] for r in cases}), len(cases))
            self.assertEqual(data["questions"], len(cases) + len(data["unresolved_citations"])
                             + sum(data["excluded_categories"].values()))
            for i, method in enumerate(METHODS):
                metric = data["metrics"]["overall"][method]
                counts = [sum(bool(mask & (1 << i)) for mask in r[3]) for r in cases]
                self.assertEqual(metric["found"], sum(counts))
                self.assertEqual(metric["required"], sum(len(r[2]) for r in cases))
                self.assertEqual(metric["zero"], counts.count(0))
                self.assertEqual(metric["complete"], sum(
                    n == len(r[2]) for r, n in zip(cases, counts)))


if __name__ == "__main__":
    unittest.main()
