"""Replay source-local date decisions on five fixed sets of reader replies."""
from collections import Counter
from datetime import date, timedelta
import json
from pathlib import Path
import re

import calendar_answers as reader
from calendar_answers import require
import calendar_score as scoring
import period_answers as study
import period_score as period

GEMMA = "a14466898311b431d653052a4bbf701e9761b830e9c4a0776f8139064a3a05d5"
BASELINE = "d8b0f67501915a2ad5ed3e9b6b33bf800a740fbe4dcc2ed5f500082a380839de"
POLICIES = ("prior", "linked", "extended", "clock_only")


def day_offset(phrase):
    offsets = {"today": 0, "tonight": 0, "this evening": 0, "tomorrow": 1,
               "yesterday": -1, "last night": -1, "day before yesterday": -2,
               "day after tomorrow": 2}
    if phrase.startswith("the day "):
        phrase = phrase.removeprefix("the ")
    if phrase in offsets:
        return offsets[phrase]
    match = re.fullmatch(r"(\w+) (day|week)s? ago", phrase)
    require(match, "unexpected day anchor")
    count, unit = match.groups()
    words = "zero one two three four five six seven eight nine ten".split()
    if count in ("a", "an"):
        count = "one"
    n = int(count) if count.isdecimal() else words.index(count)
    return -n * (7 if unit == "week" else 1)


def clock_reading(job, prior, event):
    """Fail closed on a changed baseline, forged clock or invalid date arithmetic."""
    if event is None:
        require(prior is None, "missing copied-period review")
        return None
    require(set(event) == {"basis", "recorded_on", "phrase", "matched", "missing", "decision"},
            "unexpected review fields")
    basis, phrase, decision = event["basis"], event["phrase"], event["decision"]
    require(basis in ("copied_period", "other_period", "relative_day")
            and (basis == "copied_period") == (prior is not None), "wrong comparison")
    require(job["date"] == event["recorded_on"]
            and re.search(r"\b" + re.escape(phrase) + r"\b", " ".join(job["text"].lower().split())),
            "wrong source or anchor")
    if prior:
        require(prior["phrase"] == phrase, "different copied period")
    day = date.fromisoformat(job["date"])
    if basis == "relative_day":
        day += timedelta(days=day_offset(phrase))
        require(day.isoformat() != job["proposed"], "already agreed")
        answer = f"{day.day} {scoring.MONTHS[day.month - 1].title()} {day.year}"
    else:
        require(re.fullmatch(r"(last|next) (week|weekend|month|year)", phrase), "wrong period")
        require((job["proposed"] == job["date"]) == bool(prior), "wrong period group")
        answer = period.period_answer(phrase, day)
    reading = {"phrase": phrase, "recorded_on": job["date"], "suggestion": answer}
    require(not prior or prior == reading, "changed suggestion")
    if set(decision) == {"Err"}:
        require(decision["Err"] in ("subject", "denied", "insufficient_evidence"), "unknown reason")
    else:
        require(decision == {"Ok": answer} and event["matched"]
                and len(event["matched"]) >= len(event["missing"]), "unsupported suggestion")
    return reading


def policies(jobs, prior, events):
    period.validate(jobs, prior)
    require(events.keys() == jobs.keys(), "mismatched review set")
    # Post-hoc diagnostic only. Reconstruct the timing for *every* candidate
    # before filtering, including suggestions Rust declined to surface.
    clock = {k: clock_reading(job, prior[k], events[k]) for k, job in jobs.items()}
    extended = {k: clock[k] if ev and "Ok" in ev["decision"] else None for k, ev in events.items()}
    linked = {k: extended[k] if prior[k] else None for k in jobs}
    return {"prior": prior, "linked": linked, "extended": extended, "clock_only": clock}


def grade(group, checks, data):
    grades = [period.grade(group, checks[name], data) for name in POLICIES]
    rows = []
    for arms in zip(*grades, strict=True):
        old = arms[0]
        row = {key: old[key] for key in ("id", "conversation", "request", "check", "original")}
        for name, source in zip(POLICIES, arms, strict=True):
            row[name] = source["checked"]
        rows.append(row)
    return rows


def report(rows, events):
    def joint(a, b):
        return scoring.comparison(rows, "cited_exact", scoring.DRAWS, (a, b))

    stats = {"linked_vs_prior": joint("prior", "linked"),
             "extended_vs_linked": joint("linked", "extended"),
             "extended_vs_prior": joint("prior", "extended"),
             "posthoc_extended_vs_clock_only": joint("clock_only", "extended")}
    gains = [r for r in rows if r["prior"]["cited_exact"] and not r["original"]["cited_exact"]]
    for name in POLICIES:
        changed = []
        withheld = Counter()
        for row in rows:
            event = events.get(row["check"])
            if not event or (name in ("prior", "linked") and event["basis"] != "copied_period"):
                continue
            if name in ("linked", "extended") and "Err" in event["decision"]:
                withheld[event["decision"]["Err"]] += 1
            else:
                changed.append(row)
        stats[name] = {
            "vs_original": joint("original", name),
            "answer_only": scoring.comparison(rows, "exact", arms=("original", name)),
            "suggestions": len(changed),
            "unannotated": sum(not r[name]["citation"] for r in changed),
            "prior_gains_retained": sum(r[name]["cited_exact"] for r in gains),
            "withheld": dict(withheld),
        }
    return stats


def main():
    parser = study.arguments(__doc__)
    for name in ("previous", "baseline", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    choice = parser.add_mutually_exclusive_group(required=True)
    choice.add_argument("--binary", type=Path)
    choice.add_argument("--events", type=Path)
    parser.add_argument("--save-events", type=Path)
    parser.add_argument("--details", type=Path)
    args = parser.parse_args()
    paths = [p.resolve() for p in vars(args).values() if p]
    require(len(paths) == len(set(paths)), "use distinct paths")
    reader.pinned(args.predictions, GEMMA)
    prior = json.loads(reader.pinned(args.baseline, BASELINE))
    groups, jobs = period.prepare(args)
    if args.binary:
        require(period.run_checks(jobs, args.binary) == prior, "baseline failed to reproduce")
        events = period.run_checks(jobs, args.binary, "--event")
    else:
        events = json.loads(args.events.read_bytes())
    checks = policies(jobs, prior, events)
    data = json.loads(reader.pinned(args.corpus, reader.CORPUS))
    rows = {name: grade(group, checks, data) for name, group in groups.items()}
    summary = {
        "primary": period.PRIMARY, "comparison": "linked_vs_prior",
        "predictions_sha256": GEMMA, "previous_sha256": period.PREVIOUS,
        "baseline_sha256": BASELINE, "events_sha256": reader.fingerprint(events),
        "details_sha256": reader.fingerprint(rows), "corpus_sha256": reader.CORPUS,
        "rows_sha256": reader.ROWS, "annotations_sha256": study.NOTES,
        "bootstrap_draws": scoring.DRAWS, "seed": scoring.SEED, "distinct_checks": len(jobs),
        "results": {name: report(group, events) for name, group in rows.items()},
    }
    args.output.write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n")
    for path, payload in ((args.save_events, events), (args.details, rows)):
        if path:
            path.write_text(json.dumps(payload, sort_keys=True) + "\n")
    print(summary["results"][period.PRIMARY]["linked_vs_prior"])


if __name__ == "__main__":
    main()
