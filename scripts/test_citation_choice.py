"""Offline citation checks using only frozen numeric evidence and synthetic examples."""
import hashlib
import json
from pathlib import Path
import unittest
from zipfile import ZipFile

import citation_data as data
import citation_predict as predict
import citation_score as score
import citation_transfer as transfer


DOCS = Path(__file__).resolve().parents[1] / "docs"
ARCHIVE = DOCS / "assets/citation-choice.zip"
RETRIEVAL = DOCS / "assets/scene-retrieval.zip"


class SelectionTests(unittest.TestCase):
    def test_only_visible_content_order_and_time_reach_the_selector(self):
        block = {"utterances:": [{"speakers": ["Z"], "utterance": word} for word in ("a", "HIDDEN", "b")],
                 "qas": [{"question": "Which?", "answers": ["LEAK"], "id": "LABEL"}]}
        corpus = {"data": [{"paragraphs": [block]}]}
        item, = data.queries(corpus, [[[2, 0]]])
        self.assertEqual(set(item), {"question", "sources"})
        self.assertEqual([s["content"] for s in item["sources"]], ["Z: b", "Z: a"])
        self.assertTrue(all(set(s) == {"content", "at"} for s in item["sources"]))
        self.assertGreater(item["sources"][0]["at"], item["sources"][1]["at"])
        for bad in ([0, 0], [1, 3], [-1], [False]):
            with self.assertRaises(ValueError):
                data.candidates(block, bad)

    def test_episodes_stay_together_and_missing_evidence_survives(self):
        def scene(episode):
            block = {"utterances:": [{"speakers": ["Z"], "utterance": "word"}],
                     "qas": [{"question": "Q", "answers": [{"utterance_id": 0}]}]}
            return {"title": episode + "_scene", "paragraphs": [block]}

        samples = {"data": [scene(k) for k in ("a", "b", "a", "c", "d")]}
        reviews = iter([{"question": "Q", "speaker": "Z", "text": "word"}] * 5)
        folds, examples = data.partitions(samples, [[[0]], [[0]], [[]], [[0]], [[0]]], reviews)
        self.assertEqual(list(map(len, examples)), [2, 1, 1, 1])
        self.assertEqual([v["accepted"] for v in folds[0]], [[1], []])

    def test_selection_cannot_escape_the_delivery_or_avoid_the_cutoff(self):
        source = {"speaker": "Z", "text": "café"}
        v = {"number": 1, "share": 300000,
             "answer": {"choice": [1, 1], "mass": 10000, "span": {"start": 3, "end": 8}}}
        row = {"choices": dict.fromkeys(predict.SELECTORS, v), "order": [0], "neighbors": [True]}
        predict.validate(row, [0], [source])
        self.assertEqual(score.select(row)["selective"], v)
        v["share"] -= 1
        self.assertIsNone(score.select(row)["selective"])
        for bad in ({"number": 2}, {"number": 0}, {"share": 1000001}, {"number": True}, {"answer": None}):
            row["choices"]["joint"] = {**v, **bad}
            with self.assertRaises(ValueError):
                predict.validate(row, [0], [source])


class SavedTests(unittest.TestCase):
    def test_hashes_and_weight_format(self):
        self.assertEqual(hashlib.sha256(ARCHIVE.read_bytes()).hexdigest(),
                         "075beebdb1017029f71c8d47b5d2bbc6676cd4beff52df33eb087012bbb73b74")
        with ZipFile(ARCHIVE) as z:
            ranks = z.read("trn.snapshot")
            self.assertEqual(hashlib.sha256(ranks).hexdigest(),
                             "749972a6c2e99f399263dfb0acef6ac00232117249cbbbb60411bccc62589539")
            self.assertEqual(sum(len(v) for v in map(json.loads, ranks.splitlines())), 9874)
            for mode, digest in predict.SELECTORS.items():
                b = z.read(mode + ".model")
                self.assertEqual(hashlib.sha256(b).hexdigest(), digest)
                wire = json.loads(b)
                self.assertEqual(set(wire), {"weights", "cues", "version"})
                self.assertEqual(wire["cues"].lower(), mode)
                self.assertEqual(wire["version"], 1)
                self.assertEqual(len(wire["weights"]), 774)
                self.assertTrue(all(type(v) is int and -32768 <= v < 32768 for v in wire["weights"]))

    def test_grades_positions_comparisons_and_upstream_scores(self):
        guide = (DOCS / "CITATION_CHOICE.md").read_text()
        with ZipFile(ARCHIVE) as z, ZipFile(DOCS / "assets/learned-spans.zip") as previous:
            for split, label in (("dev", "dev"), ("tst", "results")):
                summary = json.loads((DOCS / f"citation-choice-{label}.json").read_bytes())
                rows = json.loads(z.read(f"{split}-out/grades.json"))
                choices = list(map(json.loads, z.read(f"{split}-choices.jsonl").splitlines()))
                files = {k: json.loads(z.read(f"{split}-out/{k}.json")) for k in summary["metrics"]}
                self.assertEqual(score.report(split, rows, choices, files), summary)
                official = json.loads(z.read("official.json"))[split]
                prior = json.loads(previous.read("official.json"))[split]["local_idf"]
                for k, method in score.BASE.items():
                    self.assertEqual(official[k], prior[method])
                for k, m in summary["metrics"].items():
                    self.assertEqual(len(files[k]), len(rows))
                    self.assertEqual(m["quoted_hits"] + m["unlisted"], m["answered"])
                    for metric in ("f1", "exact_match"):
                        self.assertEqual(m[metric], round(official[k][metric], 8))
                    if split == "tst":
                        self.assertIn(f"| `{k}` | {m['answered']} | {m['quoted_hits']} | {m['unlisted']} | "
                                      f"{m['exact']} | {m['exact_match']:.2f} | {m['f1']:.2f} |", guide)
                orders = (o for scene in data.orders(RETRIEVAL, split) for o in scene)
                for r, choice, order in zip(rows, choices, orders, strict=True):
                    self.assertEqual(choice["order"], order)
                    self.assertEqual(len(choice["neighbors"]), len(order))
                    arms = r["arms"]
                    for k, v in score.select(choice).items():
                        self.assertEqual(arms[k]["first"], order[v["number"] - 1] if v else None)
                        if v and v["number"] == 1:
                            self.assertEqual(arms[k], arms["first"])
                    if order and choice["choices"]["joint"]["share"] >= 300000:
                        self.assertEqual(arms["joint"], arms["selective"])
                    else:
                        self.assertIsNone(arms["selective"]["first"])
                        self.assertFalse(arms["selective"]["exact"])
                        self.assertEqual(arms["selective"]["f1"], 0.0)

    def test_transfer_on_same_evidence(self):
        saved = json.loads((DOCS / "citation-choice-transfer.json").read_bytes())
        with ZipFile(ARCHIVE) as z:
            for name, stats in saved.items():
                rows = transfer.records(RETRIEVAL, name)
                preds = json.loads(z.read(f"transfer/{name}.json"))
                self.assertEqual(transfer.report(name, rows, preds), stats)


if __name__ == "__main__":
    unittest.main()
