"""Grade six-source choices and frozen first-source readers with a common evaluator."""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
from zipfile import ZipFile

import calendar_answers as actor
from calendar_answers import require
import citation_data as data
from citation_predict import CUTOFF, SELECTORS, validate
import scene_answers
import scene_score as score
from scene_replay import DRAWS, SEED
import span_predict
import span_score

BASE = {"actor": "reader", "hybrid": "hybrid", "first": "recognition", "first_literal": "literal"}
PAIRS = (("first", "joint"), ("first_literal", "joint"), ("single", "dialogue"),
         ("dialogue", "joint"), ("literal", "joint"), ("unordered", "joint"),
         ("actor", "selective"), ("hybrid", "selective"), ("first", "selective"),
         ("hybrid", "joint"))


def controls(split, cases, answers, spans):
    with ZipFile(answers) as old, ZipFile(spans) as models:
        raw = old.read("positions.jsonl") if split == "tst" else models.read("dev-positions.jsonl")
        require(hashlib.sha256(raw).hexdigest() == span_score.POSITIONS[split], "different control")
        cache = {r["request"]: r for r in map(json.loads, raw.splitlines())}
        proposed = {k: json.loads(models.read(f"{split}-{k}.json"))["predictions"]
                    for k in span_score.MODELS}
    jobs = span_predict.inputs(cases)
    return span_score.readers(jobs, {k: cache[k] for k in jobs},
                              {a: {k: p[k] for k in jobs} for a, p in proposed.items()})


def select(row):
    choices = row["choices"].copy()
    best = choices["joint"]
    choices["selective"] = best if best and best["share"] >= CUTOFF else None
    return choices


def grade(split, corpus, ranks, choices, answers, spans):
    first, options, receipts = [], [], {}
    observed = iter(choices)
    for ci, (scene, orders) in enumerate(zip(corpus["data"], ranks, strict=True)):
        block, = scene["paragraphs"]
        sources = [data.span_data.source(t) for t in block["utterances:"]]
        for qi, (question, order) in enumerate(zip(block["qas"], orders, strict=True)):
            row = next(observed)
            validate(row, order, sources)
            q = question["question"]
            sample = {"id": f"{split}_{ci}_{qi}", "question": q, "sources": sources}
            first.append({**sample, "first": {"local_idf": order[0] if order else None}})
            picked = {}
            for name, v in select(row).items():
                if v is None:
                    picked[name] = None
                    continue
                idx = order[v["number"] - 1]
                picked[name] = idx
                key = actor.fingerprint(scene_answers.request(q, sources[idx]))
                receipt = span_predict.extraction(sources[idx], v["answer"])
                require(receipts.setdefault(key, receipt) == receipt, "one source produced two answers")
            options.append({**sample, "first": picked})
    require(next(observed, None) is None, "extra rows")
    rows, exports = score.grade(options, corpus, receipts, split)
    prior = controls(split, first, answers, spans)
    for k, v in receipts.items():
        if k in prior["recognition"]:
            require(v["span"] == prior["recognition"][k]["span"], "first-source answer changed")
    for label, method in BASE.items():
        baseline, files = score.grade(first, corpus, prior[method], split)
        exports[label] = files["local_idf"]
        for row, old in zip(rows, baseline, strict=True):
            require(row["id"] == old["id"], "question order changed")
            row["arms"][label] = old["arms"]["local_idf"]
    for row, delivery in zip(rows, choices, strict=True):
        if delivery["order"] and row["arms"]["selective"]["first"] is None:
            row["arms"]["selective"]["kind"] = "abstained"
    return rows, exports


def metrics(rows, choices, name):
    summary = score.summarize(rows, name)
    positions = Counter()
    quoted_hits = quoted = neighbors = neighbor_exact = 0
    for r, delivery in zip(rows, choices, strict=True):
        v = r["arms"][name]
        if v["kind"] not in span_score.QUOTED:
            continue
        quoted += 1
        quoted_hits += v["hit"]
        i = delivery["order"].index(v["first"])
        positions[str(i + 1)] += 1
        if delivery["neighbors"][i]:
            neighbors += 1
            neighbor_exact += v["exact"]
    return {**summary, "answered": quoted, "quoted_hits": quoted_hits, "unlisted": quoted - quoted_hits,
            "quoted_positions": dict(positions), "neighbors": neighbors, "neighbor_exact": neighbor_exact}


def report(split, rows, choices, exports):
    return {"split": split, "questions": len(rows), "episodes": len({r["episode"] for r in rows}),
            "corpus_sha256": data.FILES[split], "order_sha256": data.ORDERS[split],
            "cutoff_ppm": CUTOFF, "draws": DRAWS, "seed": SEED, "models": SELECTORS,
            "spans": span_score.MODELS["recognition"], "choices_digest": actor.fingerprint(choices),
            "grades_digest": actor.fingerprint(rows),
            "export_digests": {k: actor.fingerprint(v) for k, v in exports.items()},
            "metrics": {k: metrics(rows, choices, k) for k in rows[0]["arms"]},
            "paired": {a + "_to_" + b: score.paired(rows, a, b) for a, b in PAIRS}}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--split", choices=data.ORDERS, required=True)
    for arg in ("corpus", "archive", "answers", "spans", "choices", "export", "output"):
        parser.add_argument("--" + arg, type=Path, required=True)
    args = parser.parse_args()
    split = args.split
    choices = list(map(json.loads, args.choices.read_bytes().splitlines()))
    rows, files = grade(split, data.load(args.corpus, split), data.orders(args.archive, split),
                        choices, args.answers, args.spans)
    summary = report(split, rows, choices, files)
    args.export.mkdir()
    span_score.save(args.export / "grades.json", rows)
    for arm, predictions in files.items():
        span_score.save(args.export / f"{arm}.json", predictions)
    with args.output.open("x") as out:
        print(json.dumps(summary, sort_keys=True, indent=2), file=out)
    for name, m in summary["metrics"].items():
        print(name, m["answered"], m["quoted_hits"], m["unlisted"], m["exact"], m["f1"])


if __name__ == "__main__":
    main()
