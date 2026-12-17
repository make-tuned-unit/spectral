"""Grade the primary raw comparison and the separate event review on the same replies."""
import argparse
import hashlib
import json
from pathlib import Path
import statistics

import calendar_answers as reader
from calendar_answers import require
import calendar_score as scoring
import event_score
import period_answers as study
import period_score as period
import reply_answers
from retrieval_answers import RANKINGS

NEW = "combined"
ORDER = (*RANKINGS, NEW)
NOTES = "b642080d8580a8d7fc46040ad2d29d42e108ba479c29a8ee61172cda7a2679fc"


def prepare(args):
    reader.pinned(args.previous, period.PREVIOUS)
    previous = reader.load_cache(args.previous)
    predictions = reader.load_cache(args.predictions)
    require(all(predictions[k] == previous[k] for k in previous.keys() & predictions.keys()),
            "repeated request changed")
    groups, jobs = {}, {}
    used = set()
    for arm in ORDER:
        if arm == NEW:
            samples = reply_answers.cases(args.corpus, args.rows, args.ranks)
            contexts = scoring.from_annotations(samples, json.loads(reader.pinned(args.notes, NOTES)))
            cache = predictions
        else:
            samples, contexts = study.cases(args, arm)
            cache = previous
        group = []
        for case, pair in zip(samples, contexts, strict=True):
            key = reader.fingerprint(reader.request(case["question"], pair["calendar"]))
            used.add(key)
            prediction = cache[key]
            item = period.proposal(case, prediction)
            check = None
            if item:
                check = reader.fingerprint(item)
                jobs[check] = item
            group.append((case, prediction, check))
        groups[arm] = group
    require(used == previous.keys() | predictions.keys(), "unused predictions")
    return groups, jobs


def combine(groups, checked, data):
    grades = {arm: period.grade(group, checked, data) for arm, group in groups.items()}
    rows = []
    for i, reference in enumerate(grades["dialogue"]):
        row = {k: reference[k] for k in ("id", "conversation")}
        _, c, q = row["id"].split("_")
        gold = {str(x).strip() for x in data[int(c)]["qa"][int(q)]["evidence"]}
        for arm in ORDER:
            item = grades[arm][i]
            case = groups[arm][i][0]
            require(item["id"] == case["id"] == row["id"], "question order changed")
            ids = case["ids"]
            row[arm] = {**item["original"], "request": item["request"], "check": item["check"],
                        "first": ids[0] in gold, "covered": bool(gold.intersection(ids)),
                        "changed": item["changed"], "reviewed": item["checked"]["cited_exact"]}
        rows.append(row)
    return rows


def report(rows):
    metrics = ("covered", "first", "citation", "exact", "cited_exact", "reviewed")
    totals = {}
    for arm in ORDER:
        values = [r[arm] for r in rows]
        totals[arm] = {k: sum(v[k] for v in values)
                       for k in (*metrics, "unknown", "invalid", "out_of_range", "changed")}
        totals[arm]["mean_tokens"] = round(statistics.mean(v["tokens"] for v in values), 4)
    paired = {arm: {k: scoring.comparison(rows, k, scoring.DRAWS, (arm, NEW))
                    for k in metrics} for arm in RANKINGS}
    return {"totals": totals, "to_combined": paired,
            "conversations": {str(i): scoring.comparison(
                [r for r in rows if r["conversation"] == i], "cited_exact", arms=("dialogue", NEW))
                for i in sorted({r["conversation"] for r in rows})}}


def main():
    parser = study.arguments(__doc__)
    for name in ("previous", "ranks", "notes", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--details", type=Path)
    parser.add_argument("--save-checks", type=Path)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--binary", type=Path)
    mode.add_argument("--checks", type=Path)
    args = parser.parse_args()
    paths = [p.resolve() for p in vars(args).values() if p]
    require(len(paths) == len(set(paths)), "use distinct paths")
    groups, jobs = prepare(args)
    if args.binary:
        checks = {"prior": period.run_checks(jobs, args.binary),
                  "events": period.run_checks(jobs, args.binary, "--event")}
    else:
        checks = json.loads(args.checks.read_bytes())
    checked = event_score.policies(jobs, checks["prior"], checks["events"])["extended"]
    rows = combine(groups, checked, json.loads(reader.pinned(args.corpus, reader.CORPUS)))
    results = {"primary": "dialogue_to_combined/cited_exact", "n": len(rows),
               "corpus_sha256": reader.CORPUS, "rows_sha256": reader.ROWS,
               "ranks_sha256": reply_answers.RANKS, "previous_sha256": period.PREVIOUS,
               "notes_sha256": NOTES, "checks_sha256": reader.fingerprint(checks),
               "details_sha256": reader.fingerprint(rows), "model": reader.MODEL,
               "predictions_sha256": hashlib.sha256(args.predictions.read_bytes()).hexdigest(),
               "model_digest": reader.DIGEST, "seed": scoring.SEED,
               "bootstrap_draws": scoring.DRAWS, **report(rows)}
    args.output.write_text(json.dumps(results, indent=2, sort_keys=True) + "\n")
    for path, value in ((args.details, rows), (args.save_checks, checks)):
        if path:
            path.write_text(json.dumps(value, sort_keys=True) + "\n")
    print(results["to_combined"]["dialogue"]["cited_exact"])


if __name__ == "__main__":
    main()
