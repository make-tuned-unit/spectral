"""Compare raw replies to reviewed period suggestions using identical source numbers."""
from datetime import date
import hashlib
import json
from pathlib import Path
import re
import subprocess

import calendar_answers as reader
import calendar_score as scoring
import period_answers as study
from retrieval_answers import RANKINGS

PREVIOUS = "8e2cb1a846193f6954be24e3f87e9fc9f8c63fdea6ccd69bc642f01cf0ba154c"
PAIR = ("original", "checked")
PRIMARY = "gemma_balanced"


def proposal(case, prediction):
    """Strip ranking metadata and every message except the one the reader cited."""
    reply = scoring.parse_reply(prediction)
    if reply is None or not 1 <= reply["source"] <= len(case["ids"]):
        return None
    day = scoring.normalize(reply["answer"])
    if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", day):
        return None
    source = case["sources"][reply["source"] - 1]
    return {"question": case["question"], "date": source["date"],
            "text": source["text"], "proposed": day}


def prepare(args):
    gemma = reader.load_cache(args.predictions, digest=study.DIGEST)
    reader.pinned(args.previous, PREVIOUS)
    previous = reader.load_cache(args.previous)
    used, jobs, groups = set(), {}, {}
    for ranking in RANKINGS:
        samples, contexts = study.cases(args, ranking)
        runs = [("minicpm_" + ranking, previous)]
        if ranking == "balanced":
            runs.append((PRIMARY, gemma))
        for name, cache in runs:
            group = []
            for case, context in zip(samples, contexts, strict=True):
                request = (study.request(case, context) if name == PRIMARY
                           else reader.request(case["question"], context["calendar"]))
                key = reader.fingerprint(request)
                reader.require(key in cache, f"missing request {key}")
                used.add(key)
                prediction = cache[key]
                item = proposal(case, prediction)
                check = None
                if item is not None:
                    check = reader.fingerprint(item)
                    jobs[check] = item
                group.append((case, prediction, check))
            groups[name] = group
    reader.require(used == gemma.keys() | previous.keys(), "extra predictions")
    return groups, jobs


def run_checks(jobs, binary, *flags):
    payload = "".join(json.dumps(item) + "\n" for item in jobs.values())
    result = subprocess.run([binary.resolve(), *flags], check=True, input=payload, text=True,
                            stdout=subprocess.PIPE)
    return dict(zip(jobs, map(json.loads, result.stdout.splitlines()), strict=True))


def period_answer(phrase, day):
    direction, unit = phrase.split()
    shift = -1 if direction == "last" else 1
    if unit == "year":
        return str(day.year + shift)
    if unit == "month":
        year, month = divmod(12 * day.year + day.month - 1 + shift, 12)
        return f"{scoring.MONTHS[month].title()} {year}"
    reader.require(unit != "weekend" or day.weekday() < 5, "weekend boundary")
    relation = "before" if shift < 0 else "after"
    month = scoring.MONTHS[day.month - 1].title()
    return f"the {unit} {relation} {day.day} {month} {day.year}"


def validate(jobs, checks):
    """Independently check the proposed period against the cited source and date."""
    reader.require(checks.keys() == jobs.keys(), "mismatched source checks")
    for key, job in jobs.items():
        reading = checks[key]
        if reading is None:
            continue
        reader.require(set(reading) == {"recorded_on", "phrase", "suggestion"}
                       and reading["recorded_on"] == job["date"] == job["proposed"],
                       "unexpected period anchor")
        phrase = reading["phrase"]
        reader.require(re.fullmatch(r"(last|next) (week|weekend|month|year)", phrase)
                       and re.search(r"\b" + phrase + r"\b", " ".join(job["text"].lower().split())),
                       "unsupported phrase")
        answer = period_answer(phrase, date.fromisoformat(job["date"]))
        reader.require(reading["suggestion"] == answer, "wrong period precision")


def grade(group, checks, data):
    rows = []
    for case, prediction, check in group:
        _, ci, qi = case["id"].split("_")
        qa = data[int(ci)]["qa"][int(qi)]
        gold = {str(x).strip() for x in qa["evidence"]}
        reading = checks[check] if check is not None else None
        candidate = prediction
        if reading is not None:
            obj = scoring.parse_reply(prediction)
            candidate = {**prediction, "reply": json.dumps({**obj, "answer": reading["suggestion"]})}
        original, checked = [scoring.grade(p, qa["answer"], gold, case["ids"])
                             for p in (prediction, candidate)]
        reader.require(all(original[k] == checked[k] for k in
                           ("source", "citation", "invalid", "unknown", "out_of_range")),
                       "review changed citation or eligibility")
        rows.append({"id": case["id"], "conversation": case["conversation"],
                     "request": prediction["request"], "check": check,
                     "changed": reading is not None, "original": original, "checked": checked})
    return rows


def report(rows):
    joint = "cited_exact"
    return {"primary": scoring.comparison(rows, joint, scoring.DRAWS, PAIR),
            "answer_only": scoring.comparison(rows, "exact", arms=PAIR),
            "changed": sum(r["changed"] for r in rows),
            "changed_only": scoring.comparison([r for r in rows if r["changed"]], joint, arms=PAIR),
            "conversations": {str(i): scoring.comparison(
                [r for r in rows if r["conversation"] == i], joint, arms=PAIR)
                for i in sorted({r["conversation"] for r in rows})},
            **{k: sum(r["original"][k] for r in rows)
               for k in ("citation", "unknown", "invalid", "out_of_range")}}


def main():
    parser = study.arguments(__doc__)
    parser.add_argument("--previous", type=Path, required=True)
    choice = parser.add_mutually_exclusive_group(required=True)
    choice.add_argument("--binary", type=Path)
    choice.add_argument("--checks", type=Path)
    parser.add_argument("--save-checks", type=Path)
    parser.add_argument("--details", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    paths = [p.resolve() for p in vars(args).values() if p]
    reader.require(len(paths) == len(set(paths)), "use distinct paths")
    groups, jobs = prepare(args)
    checks = run_checks(jobs, args.binary) if args.binary else json.loads(args.checks.read_bytes())
    validate(jobs, checks)
    data = json.loads(reader.pinned(args.corpus, reader.CORPUS))
    rows = {name: grade(group, checks, data) for name, group in groups.items()}
    summary = {"primary": PRIMARY, "model": study.MODEL, "model_digest": study.DIGEST,
               "previous_model_digest": reader.DIGEST, "previous_sha256": PREVIOUS,
               "corpus_sha256": reader.CORPUS, "rows_sha256": reader.ROWS,
               "predictions_sha256": hashlib.sha256(args.predictions.read_bytes()).hexdigest(),
               "checks_sha256": reader.fingerprint(checks), "source_limit": 6,
               "bootstrap_draws": scoring.DRAWS, "seed": scoring.SEED,
               "results": {name: report(group) for name, group in rows.items()}}
    args.output.write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n")
    if args.save_checks:
        args.save_checks.write_text(json.dumps(checks, sort_keys=True) + "\n")
    if args.details:
        args.details.write_text(json.dumps(rows, sort_keys=True) + "\n")
    print(summary["results"][PRIMARY]["primary"])


if __name__ == "__main__":
    main()
