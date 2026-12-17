"""Grade the four frozen LoCoMo rankings offline, with their own source numbers."""
import hashlib
import json
from pathlib import Path
import re
import statistics

import calendar_answers as reader
import calendar_score as scoring
import retrieval_answers as replay

PRIMARY = ("bm25_window", "dialogue")
SECONDARY = (("balanced", "dialogue"), ("bm25", "bm25_window"), ("bm25", "balanced"))
METRICS = ("cited_exact", "exact", "citation", "covered")


def reference_form(answer):
    """Post-hoc description of normalized strings. Never changes the grade."""
    normalized = scoring.normalize(answer)
    if re.fullmatch(r"\d{4}-\d{2}-\d{2}", normalized):
        return "day"
    if re.fullmatch(r"\d{4}", normalized):
        return "year"
    if (re.fullmatch(r"\w+ \d{4}", normalized)
            and normalized.split()[0] in scoring.MONTHS):
        return "month"
    return "other"


def score(samples, contexts, data, predictions):
    rows = []
    used = set()
    for i, case in enumerate(samples["balanced"]):
        _, ci, qi = case["id"].split("_")
        qa = data[int(ci)]["qa"][int(qi)]
        evidence = {str(x).strip() for x in qa["evidence"]}
        row = {"id": case["id"], "conversation": case["conversation"],
               "reference_form": reference_form(qa["answer"])}
        for name in replay.RANKINGS:
            current = samples[name][i]
            reader.require(current["id"] == case["id"] and current["question"] == qa["question"],
                           "misaligned question")
            ids = current["ids"]
            text = contexts[name][i]["calendar"]
            key = reader.fingerprint(reader.request(current["question"], text))
            reader.require(key in predictions, f"missing prediction for {case['id']} {name}")
            used.add(key)
            # Identical text can occupy distinct positions in different sessions.
            # Share the reply, but resolve its citation against this ranking only.
            result = scoring.grade(predictions[key], qa["answer"], evidence, ids)
            result.update(covered=bool(evidence.intersection(ids)), request=key,
                          bytes=len(text.encode()))
            row[name] = result
        rows.append(row)
    reader.require(used == predictions.keys(), "extra predictions in input")
    return rows


def contrast(rows, arms):
    control, treatment = arms
    coverage = {}
    for tag, flags in (("both", (True, True)), ("control_only", (True, False)),
                       ("treatment_only", (False, True)), ("neither", (False, False))):
        subset = [r for r in rows if (r[control]["covered"], r[treatment]["covered"]) == flags]
        coverage[tag] = scoring.comparison(subset, "cited_exact", arms=arms)
    return {"control": arms[0], "treatment": arms[1],
            "post_hoc_by_coverage": coverage,
            **{k: scoring.comparison(rows, k, scoring.DRAWS, arms) for k in METRICS}}


def report(rows):
    summary = {"questions": len(rows), "source_limit": 6, "corpus_sha256": reader.CORPUS,
               "rows_sha256": reader.ROWS, "model": reader.MODEL, "model_digest": reader.DIGEST,
               "seed": scoring.SEED, "bootstrap_draws": scoring.DRAWS,
               "unique_prompts": len({r[a]["request"] for r in rows for a in replay.RANKINGS}),
               "primary": contrast(rows, PRIMARY),
               "secondary": [contrast(rows, pair) for pair in SECONDARY],
               "conversations": {}, "rankings": {}}
    for conv in sorted({r["conversation"] for r in rows}):
        subset = [r for r in rows if r["conversation"] == conv]
        summary["conversations"][str(conv)] = scoring.comparison(subset, "cited_exact", arms=PRIMARY)
    summary["post_hoc_by_reference_form"] = {}
    for form in ("day", "month", "year", "other"):
        group = [r for r in rows if r["reference_form"] == form]
        summary["post_hoc_by_reference_form"][form] = {
            "questions": len(group),
            **{name: sum(r[name]["cited_exact"] for r in group) for name in replay.RANKINGS}}
    for name in replay.RANKINGS:
        group = [r[name] for r in rows]
        result = {k: sum(x[k] for x in group)
                  for k in (*METRICS, "invalid", "unknown", "out_of_range")}
        result["exact_without_citation"] = result["exact"] - result["cited_exact"]
        for k in ("tokens", "bytes"):
            result["mean_" + k] = round(statistics.mean(x[k] for x in group), 4)
        summary["rankings"][name] = result
    return summary


def main():
    parser = reader.arguments(scoring=True)
    parser.add_argument("--details", type=Path)
    parser.add_argument("--save-annotations", type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    paths = [p.resolve() for p in vars(args).values() if p]
    reader.require(len(paths) == len(set(paths)), "use distinct inputs and outputs")
    samples = replay.cases(args)
    if args.renderer:
        contexts = replay.render(samples, args.renderer)
    else:
        notes = json.loads(args.annotations.read_bytes())
        reader.require(set(notes) == set(replay.RANKINGS), "rankings mismatch")
        contexts = {n: scoring.from_annotations(samples[n], notes[n]) for n in replay.RANKINGS}
    annotations = {n: scoring.annotations(samples[n], contexts[n]) for n in replay.RANKINGS}
    rows = score(samples, contexts, json.loads(reader.pinned(args.corpus, reader.CORPUS)),
                 reader.load_cache(args.predictions))
    result = report(rows)
    result["predictions_sha256"] = hashlib.sha256(args.predictions.read_bytes()).hexdigest()
    args.output.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
    if args.details:
        args.details.write_text("".join(json.dumps(r, sort_keys=True) + "\n" for r in rows))
    if args.save_annotations:
        args.save_annotations.write_text(json.dumps(annotations, sort_keys=True) + "\n")
    print(result["primary"]["cited_exact"])


if __name__ == "__main__":
    main()
