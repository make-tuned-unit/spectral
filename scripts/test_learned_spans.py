"""Offline checks for learned extraction. No dialogue, annotations or model service required."""
import hashlib
import json
from pathlib import Path
import unittest
from zipfile import ZipFile

import calendar_answers as actor
import scene_answers as study
import span_predict as predict
import span_score as score

DOCS = Path(__file__).resolve().parents[1] / "docs"
ARCHIVE = DOCS / "assets/learned-spans.zip"


class ExtractionTests(unittest.TestCase):
    def setUp(self):
        self.job = {"speaker": "Zoë", "text": "café café .", "question": "What was repeated?"}
        self.prediction = {"choice": [2, 2], "mass": 200000, "span": {"start": 12, "end": 17}}

    def test_prediction_inputs_are_label_blind_and_deduplicated(self):
        c = {"id": "dev_0_0", "question": self.job["question"], "answers": ["SECRET"],
             "sources": [{**self.job, "annotation": "SECRET"}], "first": {"one": 0, "two": 0, "none": None}}
        jobs = predict.inputs([c, c])
        self.assertEqual(list(jobs.values()), [self.job])
        self.assertEqual(list(jobs), list(study.requests([c])))

    def test_same_utf8_occurrence_and_whole_speaker_are_required(self):
        p = self.prediction
        self.assertEqual(predict.extraction(self.job, p)["span"], p["span"])
        label = {**p, "choice": [0, 0], "span": {"start": 0, "end": 4}}
        self.assertEqual(predict.extraction(self.job, label)["kind"], "speaker")
        self.assertEqual(predict.extraction(self.job, None)["kind"], "abstained")
        for bad in ({"choice": [1, 1]}, {"choice": [0, 2]}, {"choice": [1, 4]},
                    {"choice": [True, 2]}, {"span": {"start": 12, "end": 16}},
                    {"mass": True}, {"mass": 1_000_001}, {"mass": -1}):
            with self.assertRaises(ValueError):
                predict.extraction(self.job, {**p, **bad})

    def test_alternatives_preserve_abstention_and_account_for_the_actor(self):
        p = self.prediction
        for kind in ("unmatched", "unfinished", "statement", "speaker", "abstained"):
            base = {"kind": kind, "tokens": 43}
            plans = score.readers({"a": self.job}, {"a": base}, {m: {"a": p} for m in score.MODELS})
            self.assertEqual("selected_model" in plans["hybrid"]["a"], kind != "abstained")
            self.assertEqual("selected_model" in plans["quoted_only"]["a"], kind in score.QUOTED)
            self.assertEqual(plans["hybrid"]["a"]["tokens"], 43)
            self.assertEqual(plans["recognition"]["a"]["tokens"], 0)
            self.assertFalse(score.choose(kind, {**p, "mass": 199999}, False))
            self.assertFalse(score.choose(kind, None, False))
        with self.assertRaises(ValueError):
            score.readers({"a": self.job}, {"a": base}, {m: {"a": p, "b": p} for m in score.MODELS})


def reconstruct(archive, prior, split):
    """Independently reconstruct the choice rule from registered, text-free positions."""
    if split == "dev":
        raw = archive.read("dev-positions.jsonl")
        base = json.loads(archive.read("dev-out/base.json"))
    else:
        raw = prior.read("positions.jsonl")
        base = json.loads(prior.read("grades.json"))
    actor.require(hashlib.sha256(raw).hexdigest() == score.POSITIONS[split], "different actor")
    old = {r["request"]: r for r in map(json.loads, raw.splitlines())}
    actor.require(set(old) == {v["request"] for r in base for v in r["arms"].values() if v["request"]},
                  "missing input")
    results, proposals = {"reader": old}, {}
    for name, digest in score.MODELS.items():
        payload = json.loads(archive.read(f"{split}-{name}.json"))
        actor.require(payload["weights_sha256"] == digest, "wrong model")
        proposals[name] = payload["predictions"]
        actor.require(old.keys() == proposals[name].keys(), "missing prediction")
        results[name] = {k: {"kind": "speaker" if v["choice"] == [0, 0] else "statement",
                             "span": v["span"], "selected_model": name, "tokens": 0}
                         for k, v in proposals[name].items()}
    for name, model in (("hybrid", "recognition"), ("quoted_only", "recognition"), ("literal_hybrid", "literal")):
        results[name] = {}
        for key, r in old.items():
            eligible = r["kind"] != "abstained" and (name != "quoted_only" or "span" in r)
            use = eligible and proposals[model][key]["mass"] >= 200_000
            results[name][key] = {**results[model][key], "tokens": r["tokens"]} if use else r
    grades = json.loads(archive.read(f"{split}-out/scores.json"))
    return score.report(split, base, grades, proposals, results)


class PublishedTests(unittest.TestCase):
    def test_weights_and_payload(self):
        self.assertEqual(hashlib.sha256(ARCHIVE.read_bytes()).hexdigest(),
                         "c4594aadb123d7f08c3198f3c9689b080df74b8f7aad4eae2ce822d30ea12d41")
        with ZipFile(ARCHIVE) as z:
            for name, digest in score.MODELS.items():
                raw = z.read(name + ".model")
                self.assertEqual(hashlib.sha256(raw).hexdigest(), digest)
                m = json.loads(raw)
                self.assertEqual(set(m), {"weights", "version", "alignment"})
                self.assertEqual(m["version"], 1)
                self.assertEqual(m["alignment"].lower(), name)
                self.assertEqual(len(m["weights"]), 9 * 1230)
                self.assertTrue(all(type(v) is int and -32768 <= v < 32768 for v in m["weights"]))

    def test_all_grade_summaries_episode_resampling_and_emory_scores(self):
        with ZipFile(ARCHIVE) as z, ZipFile(DOCS / "assets/scene-answers.zip") as prior:
            official = json.loads(z.read("official.json"))
            for split, label in (("dev", "dev"), ("tst", "results")):
                saved = json.loads((DOCS / f"learned-spans-{label}.json").read_bytes())
                self.assertEqual(reconstruct(z, prior, split), saved)
                self.assertEqual(set(saved["orders"]), {"local_idf"} if split == "dev" else set(study.ARMS))
                for order, report in saved["orders"].items():
                    for name, metrics in report["metrics"].items():
                        for k in ("exact_match", "f1"):
                            self.assertEqual(round(official[split][order][name][k], 8), metrics[k])
                        self.assertEqual(metrics["hit"], report["metrics"]["reader"]["hit"])

    def test_guide_uses_saved_metrics(self):
        guide = (DOCS / "LEARNED_SPANS.md").read_text()
        local = json.loads((DOCS / "learned-spans-results.json").read_bytes())["orders"]["local_idf"]
        for k, m in local["metrics"].items():
            self.assertIn(f"| `{k}` | {m['exact']} | {m['exact_match']:.2f} | {m['f1']:.2f} | "
                          f"{m['same_source_exact']} | {m['unlisted_quotes']} |", guide)


if __name__ == "__main__":
    unittest.main()
