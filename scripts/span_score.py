"""Compare frozen single-line readers without changing retrieval or calling a language model."""
import argparse
from collections import Counter
import json
from pathlib import Path

import calendar_answers as actor
from calendar_answers import require
import scene_score as score
from scene_replay import DRAWS, FILES, SEED
import span_predict as predict

THRESHOLD = 200_000
POSITIONS = {"dev": "3132c05e53cb20d018be0a7181ab299fcf937487a48da92069a36bdd77e03fc1",
             "tst": "446edfddafeb879fcd9144a7d5dfe082452440f09cf6ec376d9b912e738bf9ad"}
MODELS = {"recognition": "de7d5c94e598c324056e0a972de4a8308ee6a90bd1e82b49c91ed80f0c1bb85a",
          "literal": "32549ea77cd6cb03261ea6ea9a70c1b2b630bc0b5979d4cb85a4db4230afbda9"}
# Model and whether to require an existing quotation before replacing it.
POLICIES = {"hybrid": ("recognition", False), "quoted_only": ("recognition", True),
            "literal_hybrid": ("literal", False)}
QUOTED = ("statement", "speaker")
METRICS = ("exact", "same_source_exact", "f1")


def choose(kind, proposal, quoted_only):
    """Choose before scoring. Explicit abstention always wins."""
    require(kind in QUOTED + score.NO_SPAN, "invalid reader status")
    return (kind != "abstained" and (not quoted_only or kind in QUOTED)
            and proposal is not None and proposal["mass"] >= THRESHOLD)


def readers(jobs, reader, proposals):
    require(proposals.keys() == MODELS.keys() and reader.keys() == jobs.keys(), "wrong readers or messages")
    results = {"reader": reader}
    for name, outputs in proposals.items():
        require(outputs.keys() == jobs.keys(), "missing model responses")
        results[name] = {k: {**predict.extraction(v, outputs[k]), "selected_model": name}
                         for k, v in jobs.items()}
    for name, (model, restrict) in POLICIES.items():
        results[name] = {
            k: {**results[model][k], "tokens": r["tokens"]}
            if choose(r["kind"], proposals[model][k], restrict) else r
            for k, r in reader.items()}
    return results


def compact(grades):
    """Store scores for both learned models. Composite grades follow from positions alone."""
    out = {}
    for model in MODELS:
        out[model] = {}
        for row in grades[model]:
            out[model][row["id"]] = {
                a: [v[k] for k in METRICS] for a, v in row["arms"].items()}
    return out


def rows_for(order, baseline, compact_scores, results):
    for r in baseline:
        b = r["arms"][order]
        key = b["request"]
        arms = {"reader": b}
        if key is None:
            require(b["kind"] == "empty", "missing receipt")
            arms.update(dict.fromkeys([*MODELS, *POLICIES], b))
        else:
            for model in MODELS:
                fields = dict(zip(METRICS, compact_scores[model][r["id"]][order], strict=True))
                arms[model] = {**b, **fields, "kind": results[model][key]["kind"], "tokens": 0}
            for policy in POLICIES:
                source = results[policy][key].get("selected_model", "reader")
                arms[policy] = {**arms[source], "tokens": b["tokens"]}
        yield {"id": r["id"], "episode": r["episode"], "arms": arms}


def analyze(rows, results, name):
    summary = score.summarize(rows, name)
    summary["unlisted_quotes"] = sum(not v["hit"] and v["kind"] in QUOTED
                                     for r in rows for v in [r["arms"][name]])
    if name == "reader":
        return summary
    moves = {}
    for r in rows:
        old, new = (r["arms"][k] for k in ("reader", name))
        key = old["request"]
        if key is None:
            continue
        before, after = results["reader"][key], results[name][key]
        move = moves.setdefault(old["kind"], Counter())
        move["requests"] += 1
        move["model_used"] += "selected_model" in after
        move["different_span"] += after.get("span") != before.get("span")
        move["gains"] += new["exact"] and not old["exact"]
        move["losses"] += old["exact"] and not new["exact"]
        move["unlisted_quotes"] += not new["hit"] and new["kind"] in QUOTED
    summary["by_reader_response"] = moves
    return summary


def report(split, baseline, compact_scores, proposals, results):
    orders = {}
    for order in baseline[0]["arms"]:
        rows = list(rows_for(order, baseline, compact_scores, results))
        pairs = [("reader", "hybrid"), ("reader", "recognition"),
                 ("literal", "recognition"), ("literal_hybrid", "hybrid"), ("reader", "quoted_only")]
        orders[order] = {"metrics": {m: analyze(rows, results, m) for m in results},
                         "paired": {a + "_to_" + b: score.paired(rows, a, b) for a, b in pairs}}
    return {"split": split, "questions": len(baseline), "episodes": len({r["episode"] for r in baseline}),
            "orders": orders, "requests": len(results["reader"]), "threshold_ppm": THRESHOLD,
            "draws": DRAWS, "seed": SEED, "corpus_sha256": FILES[split], "weights_sha256": MODELS,
            "positions_sha256": POSITIONS[split], "proposal_digest": actor.fingerprint(proposals),
            "baseline_digest": actor.fingerprint(baseline), "score_digest": actor.fingerprint(compact_scores)}


def save(path, value):
    path.write_text(json.dumps(value, sort_keys=True) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("corpus", "archive", "positions", *MODELS, "output", "export"):
        parser.add_argument("--" + arg, type=Path, required=True)
    parser.add_argument("--split", choices=POSITIONS, required=True)
    args = parser.parse_args()
    paths = [v.resolve() for v in vars(args).values() if isinstance(v, Path)]
    require(len(set(paths)) == len(paths), "path collision")
    split = args.split
    samples = predict.cases(split, args.corpus, args.archive)
    actor.pinned(args.positions, POSITIONS[split])
    original = actor.load_cache(args.positions)
    proposals = {}
    for k, expected in MODELS.items():
        payload = json.loads(getattr(args, k).read_bytes())
        require(payload["weights_sha256"] == expected, "wrong model")
        proposals[k] = payload["predictions"]
    results = readers(predict.inputs(samples), original, proposals)
    data = json.loads(actor.pinned(args.corpus, FILES[split]))
    grades = {}
    args.export.mkdir(exist_ok=False)
    for name, receipts in results.items():
        grades[name], exports = score.grade(samples, data, receipts, split)
        for order, predictions in exports.items():
            save(args.export / f"{name}-{order}.json", predictions)
    base = grades["reader"]
    reduced = compact(grades)
    for order in base[0]["arms"]:
        restored = list(rows_for(order, base, reduced, results))
        for name, records in grades.items():
            require(all(a["arms"][name] == b["arms"][order] for a, b in zip(restored, records, strict=True)),
                    "grade reconstruction disagrees")
    save(args.export / "base.json", base)
    save(args.export / "scores.json", reduced)
    summary = report(split, base, reduced, proposals, results)
    args.output.write_text(json.dumps(summary, sort_keys=True, indent=2) + "\n")
    for order, details in summary["orders"].items():
        print(order, {k: (v["exact"], round(v["f1"], 3), v["unlisted_quotes"])
                      for k, v in details["metrics"].items()})


if __name__ == "__main__":
    main()
