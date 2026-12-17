"""Dates in conversation questions: the frozen check.

Protocol: docs/internal/conversation-dates-prereg-2026-12-16.md

    cargo build --release -p spectral --example conversation_replay
    python3 scripts/conversation_dates.py locomo path/to/locomo10.json \\
        --binary target/release/examples/conversation_replay

The reader answers every question with and without the date cue. Scores come
from conversation_search.evaluate, with the date cue's selection in the
place of the first rule.
"""

import argparse
import json
import pathlib
import re
import subprocess

import conversation_search as cs

MONTHS = ("january february march april may june july august september october "
          "november december").split()
# The parser of ConversationIndex::set_date_cue, ported.
PERIOD = re.compile(
    r"\b(?:([0-9]{1,2})(?:st|nd|rd|th)?\s+(?:of\s+)?)?(" + "|".join(MONTHS)
    + r")\b(?:\s+([0-9]{1,2})(?:st|nd|rd|th)?\b)?(?:,?\s+(20[0-9][0-9]))?", re.I)
BEFORE = re.compile(r"\b(?:in|on|during|since|of|by|before|after|early|late|mid)[ -]+$")


def periods(question):
    """Month, day and year of each period a question names."""
    out = []
    for m in PERIOD.finditer(question):
        bare = not (m[1] or m[3] or m[4])
        if m[2].lower() == "may" and bare and not BEFORE.search(question[:m.start()].lower()):
            continue
        day = int(m[1] or m[3] or 0) or None
        out.append((MONTHS.index(m[2].lower()) + 1, day, int(m[4]) if m[4] else None))
    return out


def replay(histories, binary):
    lines = [json.dumps({"sessions": h["sessions"], "budgets": cs.BUDGETS, "dates": True,
                         "questions": [q["question"] for q in h["questions"]]})
             for h in histories]
    out = subprocess.run([binary], input="\n".join(lines) + "\n", text=True,
                         stdout=subprocess.PIPE, check=True).stdout.splitlines()
    if len(out) != len(histories):
        raise SystemExit("the reader did not answer every history")
    return [json.loads(line) for line in out]


def compare(histories, engine, level=0.995):
    asked = [q["question"] for h in histories for q in h["questions"]]
    answers = [a for e in engine for a in e["answers"]]
    if len(asked) != len(answers):
        raise SystemExit("the reader did not answer every question")
    named = [bool(periods(q)) for q in asked]
    for question, answer, dated in zip(asked, answers, named):
        if not dated and answer["with_dates"] != answer["selected"]:
            raise SystemExit(f"a question that names no period changed: {question!r}")
    swapped = [dict(e, answers=[dict(a, first_rule=a["with_dates"]) for a in e["answers"]])
               for e in engine]
    rows = cs.evaluate(histories, swapped, None)
    result = {"questions": len(rows), "naming a period": sum(named),
              "changed": sum(a["with_dates"] != a["selected"] for a in answers)}
    for label, subset in (("naming a period", [r for r, n in zip(rows, named) if n]),
                          ("all", rows)):
        gold = sum(r["gold"] for r in subset)
        if not gold:
            continue
        for b, (messages, size) in enumerate(cs.BUDGETS[:2]):
            def off(r):
                return r["found"]["conversations"][b]

            def on(r):
                return r["found"]["conversations v1"][b]

            ci = cs.interval(subset, off, on, level)
            result[f"{label}, {messages} messages and {size} bytes"] = {
                "without": 100 * sum(map(off, subset)) / gold,
                "with dates": 100 * sum(map(on, subset)) / gold,
                "difference": ci["difference"], "interval": [ci["low"], ci["high"]],
                "histories better, worse, all":
                    [ci["histories_better"], ci["histories_worse"], ci["histories"]]}
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("dataset", choices=["locomo", "realtalk", "convomem", "beam"])
    parser.add_argument("path", type=pathlib.Path)
    parser.add_argument("--binary", type=pathlib.Path, required=True)
    parser.add_argument("--output", type=pathlib.Path)
    args = parser.parse_args()
    histories = getattr(cs, args.dataset)(args.path)
    result = compare(histories, replay(histories, args.binary.resolve()))
    print(json.dumps(result, indent=1))
    if args.output:
        args.output.write_text(json.dumps(result) + "\n")


if __name__ == "__main__":
    main()
