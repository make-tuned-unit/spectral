"""Offline checks for independent scene retrieval and frozen transfer comparisons."""
import json
from pathlib import Path
import unittest
from zipfile import ZipFile

import evidence_replay
import reply_replay
import reply_timing
import scene_replay as scene

DOCS = Path(__file__).resolve().parents[1] / "docs"


def example():
    turns = [{"uid": i, "speakers": ["Kai", "Pat"], "utterance": "Today."} for i in range(3)]
    question = {"id": "hidden", "question": "When?", "answers": [
        {"utterance_id": i, "answer_text": "secret"} for i in (1, 1, 2)]}
    block = {"utterances:": turns, "qas": [question]}
    return {"data": [{"title": "episode_scene", "paragraphs": [block]}]}


class SceneTests(unittest.TestCase):
    def test_ranking_input_has_no_answers_scene_ids_or_positions(self):
        sample, = scene.scenes(example())
        request = evidence_replay.payload(sample)
        self.assertEqual(request, {"sessions": [{"start": "2025-01-01T12:00:00Z",
                                                  "texts": ["Kai Pat: Today."] * 3}],
                                   "questions": ["When?"]})
        self.assertEqual(sample["qa"][0]["evidence"], ["1", "2"])
        self.assertEqual([t["dia_id"] for t in sample["turns"]], ["0", "1", "2"])

    def test_alternatives_count_once_and_live_order_must_match(self):
        samples = scene.scenes(example())
        order = [0, 2, 1]
        r = {k: order for k in ("bm25", "balanced", "dialogue", *reply_replay.PREFERENCES)}
        new = [1, 0, 2]
        args = dict(name="dev", samples=samples, ranks=[[r]], live=[[order]], control=[order, order],
                    snapshot=[[new]], idf=[new, new])
        rows = scene.grade(**args)
        self.assertEqual(reply_replay.summary(rows, "local_idf")["first"], 1)
        self.assertEqual(reply_replay.summary(rows, "combined")["mrr"], 0.5)
        self.assertEqual(scene.compare(rows, "combined", 1)["wins"], 1)
        self.assertEqual(scene.compare(rows, "combined", 6)["wins"], 0)
        for change in ({"snapshot": [[order]]}, {"idf": [new, [True, 0, 2]]},
                       {"control": [order]}, {"control": [order, order, []]},
                       {"idf": [new, [1, 2, 3]]}, {"idf": [new, [1, 1, 2]]}):
            with self.assertRaises(ValueError):
                scene.grade(**(args | change))

    def test_invalid_evidence_never_silently_drops_questions(self):
        for value in (False, -1, 3, "0"):
            data = example()
            data["data"][0]["paragraphs"][0]["qas"][0]["answers"][0]["utterance_id"] = value
            with self.assertRaises(ValueError):
                scene.scenes(data)
        data = example()
        data["data"][0]["paragraphs"][0]["qas"][0]["answers"] = []
        with self.assertRaises(ValueError):
            scene.scenes(data)

    def test_no_overlap_returns_an_empty_selection_and_a_miss(self):
        empty = {k: [] for k in ("bm25", "balanced", "dialogue", *reply_replay.PREFERENCES)}
        rows = scene.grade("dev", scene.scenes(example()), [[empty]], [[[]]],
                           [[], []], [[[]]], [[], []])
        self.assertEqual(reply_replay.summary(rows, "local_idf")["zero"], 1)
        self.assertEqual(reply_replay.summary(rows, "local_idf")["mrr"], 0)


class PublishedTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.scores = json.loads((DOCS / "scene-results.json").read_bytes())
        with ZipFile(DOCS / "assets/scene-retrieval.zip") as z:
            cls.archive = {p: z.read(p) for p in z.namelist()}

    def test_all_scores_and_intervals_match_saved_positions(self):
        for split in scene.FILES:
            rows = list(map(json.loads, self.archive[f"grades/{split}.jsonl"].splitlines()))
            for row in rows:
                for arm in row["arms"].values():
                    positions = arm["selected"]
                    self.assertEqual(len(set(positions)), len(positions))
                    self.assertLessEqual(len(positions), 6)
                    self.assertLessEqual(arm["bytes"], 6000)
                    self.assertEqual(arm["found"], len(set(row["evidence"]).intersection(positions)))
            self.assertEqual(scene.report(split, rows), self.scores[split])
            if split in scene.SCENES:
                self.assertEqual(len(rows), scene.SCENES[split][1])
                live = list(map(json.loads, self.archive[f"{split}.snapshot"].splitlines()))
                for row, selected in zip(rows, (r for group in live for r in group), strict=True):
                    self.assertEqual(row["arms"]["local_idf"]["selected"], list(map(str, selected)))

    def test_reserved_table_reports_every_method(self):
        guide = (DOCS / "SCENE_RETRIEVAL.md").read_text().replace("**", "")
        labels = {"bm25": "BM25", "bm25_window": "BM25 with neighbors", "balanced": "Balanced",
                  "dialogue": "Dialogue", "speaker": "Speaker", "content": "Content",
                  "combined": "Combined", "bm25_replies": "BM25 with Combined",
                  "local_idf": "LocalIdf", "bm25_local_idf": "BM25 with LocalIdf"}
        for arm, m in self.scores["tst"]["metrics"].items():
            self.assertIn(f"| {labels[arm]} | {m['first']} | {m['supported']} | {m['zero']} | "
                          f"{m['mrr']:.4f} | {m['mean_bytes']:.1f} |", guide)

    def test_original_replays_and_cross_split_check(self):
        with ZipFile(DOCS / "assets/reply-ranking.zip") as z:
            old = json.loads(z.read("reply-details.json"))
        for name in ("locomo", "qmsum"):
            rows = map(json.loads, self.archive[f"grades/{name}.jsonl"].splitlines())
            for row, earlier in zip(rows, old[name], strict=True):
                del row["arms"]["local_idf"], row["arms"]["bm25_local_idf"]
                self.assertEqual(row, earlier)
        audit = self.scores["sensitivity"]
        excluded = set(audit["excluded_for_sensitivity"])
        self.assertEqual((audit["shared_episodes"], audit["shared_transcripts"]), (0, 0))
        rows = [r for r in map(json.loads, self.archive["grades/tst.jsonl"].splitlines())
                if r["id"] not in excluded]
        self.assertEqual((len(rows), len(excluded)), (1158, 43))
        for arm, first in audit["first"].items():
            self.assertEqual(reply_replay.summary(rows, arm)["first"], first)

    def test_timing_uses_the_actual_orders(self):
        stats = json.loads((DOCS / "scene-timing.json").read_bytes())
        ranks = list(map(json.loads, self.archive["dev.ranks"].splitlines()))
        live = map(json.loads, self.archive["dev.snapshot"].splitlines())
        for group, selected in zip(ranks, live, strict=True):
            for r, order in zip(group, selected, strict=True):
                r["local_idf"] = order
        for k in ("dev-forward", "dev-reverse"):
            times = map(json.loads, self.archive[k + ".jsonl"].splitlines())
            self.assertEqual(reply_timing.summary(ranks, times, ("combined", "local_idf")), stats[k])


if __name__ == "__main__":
    unittest.main()
