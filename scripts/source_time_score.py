"""Audit source spans and compare the optional readings with the frozen event review."""
from datetime import date, timedelta
import hashlib
import json
from pathlib import Path
import re
import statistics

import calendar_answers as reader
from calendar_answers import require
import calendar_score as scoring
import event_score
import period_score
from retrieval_score import reference_form
import source_times

WEEKDAYS = "Monday Tuesday Wednesday Thursday Friday Saturday Sunday".split()
WEEKDAY = {alias: name for name in WEEKDAYS for alias in (name.lower(), name.lower()[:3])}
WEEKDAY.update(tues="Tuesday", thurs="Thursday")
PRIMARY = "combined"
ANNOTATED = "annotated"
CHOICE = "choice"


def clock_answer(phrase, day):
    """Independent reconstruction. Never substitute a representative day for a period."""
    words = phrase.split()
    anchor = f"{day.day} {scoring.MONTHS[day.month-1].title()} {day.year}"
    if len(words) == 2 and words[0] in ("last", "next") and words[1] in (
            "weekend", "week", "month", "year"):
        return words[1], period_score.period_answer(phrase, day)
    if phrase == "past weekend":
        return "weekend", period_score.period_answer("last weekend", day)
    if phrase == "this week":
        return "week", f"the week of {anchor}"
    if words and words[-1] in WEEKDAY:
        direction = " ".join(words[:-1])
        require(direction in ("past", "last", "next", "this coming"), "unanchored weekday")
        relation = "before" if direction in ("past", "last") else "after"
        return "weekday", f"the {WEEKDAY[words[-1]]} {relation} {anchor}"
    if phrase in ("this month", "this year"):
        return words[1], (str(day.year) if words[1] == "year"
                          else f"{scoring.MONTHS[day.month-1].title()} {day.year}")
    if re.fullmatch(r"\w+ (month|year)s? ago", phrase):
        offset = event_score.day_offset(f"{words[0]} days ago")
        if words[1].startswith("year"):
            return "year", str(day.year + offset)
        year, month = divmod(12 * day.year + day.month - 1 + offset, 12)
        return "month", f"{scoring.MONTHS[month].title()} {year}"
    target = day + timedelta(days=event_score.day_offset(phrase))
    return "day", f"{target.day} {scoring.MONTHS[target.month-1].title()} {target.year}"


def validate(jobs, results):
    require(jobs.keys() == results.keys(), "wrong source set")
    clocks = {}
    for key, item in jobs.items():
        result = results[key]
        witness = result["reading"]
        if witness is None:
            require(result["annotation"] is None, "annotation without reading")
            continue
        source = item["source"]
        require(witness["recorded_on"] == source["date"], "changed clock")
        raw = source["text"].encode()
        start, end = (witness["span"][k] for k in ("start", "end"))
        require(type(start) is int and type(end) is int and 0 <= start < end <= len(raw),
                "invalid byte span")
        phrase = " ".join(raw[start:end].decode().lower().split())
        precision, answer = clock_answer(phrase, date.fromisoformat(source["date"]))
        require(precision == witness["precision"], "changed precision")
        decision = witness["decision"]
        if "Ok" in decision:
            require(decision == {"Ok": answer} and result["annotation"] == f" [Event time: {answer}]"
                    and witness["matched"] and len(witness["matched"]) >= len(witness["missing"]),
                    "wrong answer or unsupported annotation")
        else:
            require(result["annotation"] is None and set(decision) == {"Err"}
                    and decision["Err"] in ("denied", "subject", "insufficient_evidence"),
                    "unsupported decision")
        clocks[key] = (phrase, answer)
    return clocks


def resolve_choice(case, pred, results):
    """A command can address only the trusted time field at the selected number."""
    reply = scoring.parse_reply(pred)
    if reply is None or reply["answer"] != source_times.COMMAND:
        return pred, None
    if not 1 <= reply["source"] <= len(case["ids"]):
        return pred, "unavailable"
    reading = results[source_times.key(case, reply["source"])]["reading"]
    if not reading or "Ok" not in reading["decision"]:
        return pred, "unavailable"
    value = {**reply, "answer": reading["decision"]["Ok"]}
    return {**pred, "reply": json.dumps(value)}, "selected"


def add_reader(groups, results, args, choice=False):
    cache = reader.load_cache(args.choices if choice else args.predictions)
    group, used = [], set()
    prior = groups[PRIMARY]
    actions = []
    requests = source_times.annotated(prior, results, args.inputs, choice=choice)
    for (case, previous, _), payload in zip(prior, requests, strict=True):
        key = reader.fingerprint(payload)
        used.add(key)
        pred = cache[key]
        if previous["request"] == key:
            require(pred == previous, "identical request with a different reply")
        if choice:
            pred, action = resolve_choice(case, pred, results)
            actions.append(action)
        item = period_score.proposal(case, pred)
        group.append((case, pred, reader.fingerprint(item) if item else None))
    require(used == cache.keys(), "extra reader replies")
    groups[CHOICE if choice else ANNOTATED] = group
    return actions


def alternatives(case, prediction, old, clocks, results):
    """Keep an earlier suggestion and only supplement it on the same valid source."""
    if old:
        return None, old, old
    obj = scoring.parse_reply(prediction)
    if obj is None or not 1 <= obj["source"] <= len(case["ids"]):
        return None, None, None
    key = source_times.key(case, obj["source"])
    if key not in clocks:
        return None, None, None
    phrase, answer = clocks[key]
    value = scoring.normalize(obj["answer"])
    if (value == scoring.normalize(answer) or value == "unknown"
            or (reference_form(value) == "other" and value != scoring.normalize(phrase))):
        return None, None, None
    reading = {"suggestion": answer}
    linked = "Ok" in results[key]["reading"]["decision"]
    return key, reading if linked else None, reading


def grade(group, data, old_checks, clocks, results):
    reference = period_score.grade(group, old_checks, data)
    choices = [alternatives(case, pred, old_checks.get(check), clocks, results)
               for case, pred, check in group]
    indexed = [(case, pred, i) for i, (case, pred, _) in enumerate(group)]
    for j, arm in enumerate(("linked", "clock"), 1):
        checks = {i: choice[j] for i, choice in enumerate(choices)}
        trial = period_score.grade(indexed, checks, data)
        for r, change, choice in zip(reference, trial, choices, strict=True):
            require(change["original"] == r["original"], "baseline moved")
            r[arm] = change["checked"]
            r["source_check"] = choice[0]
            r[arm + "_extra"] = change["changed"] and not r["changed"]
    return reference


def report(rows):
    def paired(group, left, right):
        return scoring.comparison(group, "cited_exact", scoring.DRAWS, (left, right))
    result = {"primary": paired(rows, "checked", "linked"),
              "vs_raw": paired(rows, "original", "linked"),
              "clock_only": paired(rows, "checked", "clock"),
              "by_conversation_set": {name: paired(group, "checked", "linked")
                                      for name, group in (
                                          ("first_four", [r for r in rows if r["conversation"] < 4]),
                                          ("last_six", [r for r in rows if r["conversation"] >= 4]))}}
    for arm in ("linked", "clock"):
        changed = [r for r in rows if r[arm + "_extra"]]
        result[arm] = {"additional": len(changed),
                       "unannotated": sum(not r[arm]["citation"] for r in changed),
                       "answer_only": scoring.comparison(rows, "exact", arms=("checked", arm))}
    return result


def reader_report(before, after):
    matched = []
    for a, b in zip(before, after, strict=True):
        require(a["id"] == b["id"], "reader questions differ")
        matched.append({"conversation": a["conversation"], "prior": a["original"],
                        "shown": b["original"], "original_review": a["linked"],
                        "shown_review": b["linked"]})
    result = {k: scoring.comparison(matched, k, scoring.DRAWS, ("prior", "shown"))
              for k in ("cited_exact", "exact", "citation", "invalid", "unknown", "out_of_range")}
    result["after_review"] = scoring.comparison(matched, "cited_exact", scoring.DRAWS,
                                               ("original_review", "shown_review"))
    result["changed_prompts"] = sum(a["request"] != b["request"] for a, b in zip(before, after))
    result["mean_tokens"] = {k: round(statistics.mean(r[k]["tokens"] for r in matched), 4)
                             for k in ("prior", "shown")}
    result["by_conversation_set"] = {
        name: scoring.comparison(group, "cited_exact", scoring.DRAWS, ("prior", "shown"))
        for name, group in (("first_four", [r for r in matched if r["conversation"] < 4]),
                            ("last_six", [r for r in matched if r["conversation"] >= 4]))}
    return result


def choice_report(rows):
    pairs = []
    for a, b in zip(rows[PRIMARY], rows[CHOICE], strict=True):
        require(a["id"] == b["id"], "selection questions differ")
        pairs.append({"conversation": a["conversation"], "previous": a["checked"],
                      "direct": b["original"], "reviewed": b["linked"]})
    selected = [r for r in rows[CHOICE] if r["action"] == "selected"]
    return {"selected": len(selected),
            "unavailable": sum(r["action"] == "unavailable" for r in rows[CHOICE]),
            "cited_exact": sum(r["original"]["cited_exact"] for r in selected),
            "unannotated": sum(not r["original"]["citation"] for r in selected),
            "vs_annotated": reader_report(rows[ANNOTATED], rows[CHOICE]),
            "vs_original": reader_report(rows[PRIMARY], rows[CHOICE]),
            "vs_previous_review": {
                arm: scoring.comparison(pairs, "cited_exact", scoring.DRAWS, ("previous", arm))
                for arm in ("direct", "reviewed")}}


def main():
    parser = source_times.arguments(__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--bin-dir", type=Path)
    mode.add_argument("--checks", type=Path)
    parser.add_argument("--save-checks", type=Path)
    parser.add_argument("--choices", type=Path, required=True)
    parser.add_argument("--details", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    paths = [p.resolve() for p in vars(args).values() if p]
    require(len(set(paths)) == len(paths), "use distinct paths")
    groups, jobs = source_times.frozen(args.corpus, args.inputs)
    results = json.loads(args.readings.read_bytes())
    clocks = validate(jobs, results)
    add_reader(groups, results, args)
    actions = add_reader(groups, results, args, choice=True)
    previous = {check: period_score.proposal(c, p) for group in groups.values()
                for c, p, check in group if check}
    if args.bin_dir:
        require(period_score.run_checks(jobs, args.bin_dir / "calendar_evidence",
                                        "--event-time") == results, "readings changed")
        binary = args.bin_dir / "period_check"
        checks = {"prior": period_score.run_checks(previous, binary),
                  "events": period_score.run_checks(previous, binary, "--event")}
    else:
        checks = json.loads(args.checks.read_bytes())
    old = event_score.policies(previous, checks["prior"], checks["events"])["extended"]
    data = json.loads(reader.pinned(args.corpus, reader.CORPUS))
    rows = {k: grade(group, data, old, clocks, results) for k, group in groups.items()}
    for r, action in zip(rows[CHOICE], actions, strict=True):
        r["action"] = action
        require(action != "unavailable" or not r["linked"]["cited_exact"], "invalid choice credited")
    summary = {"primary": PRIMARY, "comparison": "checked_to_linked", "source_checks": len(jobs),
               "results": {k: report(group) for k, group in rows.items()},
               "reader": reader_report(rows[PRIMARY], rows[ANNOTATED]),
               "follow_up": choice_report(rows),
               "choices_sha256": hashlib.sha256(args.choices.read_bytes()).hexdigest(),
               "seed": scoring.SEED, "bootstrap_draws": scoring.DRAWS,
               "model_digest": reader.DIGEST, "corpus_sha256": reader.CORPUS,
               "readings_sha256": reader.fingerprint(results), "checks_sha256": reader.fingerprint(checks),
               "details_sha256": reader.fingerprint(rows),
               "replies_sha256": hashlib.sha256(args.predictions.read_bytes()).hexdigest()}
    args.output.write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n")
    for path, payload in ((args.details, rows), (args.save_checks, checks)):
        if path:
            path.write_text(json.dumps(payload, sort_keys=True) + "\n")
    print(summary["results"][PRIMARY]["primary"], summary["reader"]["cited_exact"])


if __name__ == "__main__":
    main()
