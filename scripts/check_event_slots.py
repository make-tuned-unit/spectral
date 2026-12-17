"""Stress the event check by proposing each retrieved message's own day."""
import argparse
from collections import Counter
import json
from pathlib import Path

import calendar_answers as reader
import calendar_score as scoring
import event_score
import period_score


def slots(cases, jobs):
    for case in cases:
        for number, source in enumerate(case["sources"], 1):
            job = {**source, "question": case["question"], "proposed": source["date"]}
            key = reader.fingerprint(job)
            jobs[key] = job
            yield case["id"], number, case["ids"][number - 1], key


def grade(positions, checks, data):
    rows = []
    for qid, number, source, key in positions:
        reading = checks["clock_only"][key]
        if reading is None:
            continue
        _, c, q = qid.split("_")
        qa = data[int(c)]["qa"][int(q)]
        rows.append({"id": qid, "number": number, "source": source,
                     "annotated": source in {str(k).strip() for k in qa["evidence"]},
                     "exact": scoring.normalize(reading["suggestion"]) == scoring.normalize(qa["answer"]),
                     "accepted": checks["extended"][key] is not None})
    return rows


def counts(rows):
    summary = {}
    for name in ("clock_only", "extended"):
        selected = [r for r in rows if name == "clock_only" or r["accepted"]]
        matches = Counter(r["id"] for r in selected if r["annotated"] and r["exact"])
        summary[name] = {"suggestions": len(selected),
                         "unannotated": sum(not r["annotated"] for r in selected),
                         "cited_exact": sum(matches.values()), "distinct_correct": len(matches)}
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("corpus", "rows", "binary", "output"):
        parser.add_argument("--" + option, type=Path, required=True)
    args = parser.parse_args()
    reader.require(len({v.resolve() for v in vars(args).values()}) == 4, "use distinct paths")
    jobs = {}
    positions = {name: list(slots(reader.cases(args.corpus, args.rows, name), jobs))
                 for name in ("balanced", "dialogue")}
    checks = event_score.policies(jobs, period_score.run_checks(jobs, args.binary),
                                  period_score.run_checks(jobs, args.binary, "--event"))
    data = json.loads(reader.pinned(args.corpus, reader.CORPUS))
    report = {}
    for name, group in positions.items():
        rows = grade(group, checks, data)
        report[name] = {"positions": len(group), "candidates": rows, "results": counts(rows)}
        print(name, len(group), report[name]["results"])
    args.output.write_text(json.dumps(report, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
