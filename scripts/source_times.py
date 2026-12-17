"""Render one question and source at a time. Run MiniCPM on changed Combined prompts."""
import argparse
import json
from pathlib import Path
from types import SimpleNamespace

import calendar_answers as reader
from calendar_answers import require
import calendar_score as scoring
import event_score
import period_score
import reply_score
from retrieval_answers import VERSION

COMBINED = "4592a075017633b74b5ea961973468a1890080ec3e5674a876c3a6410e00a51b"
COMMAND = "USE_EVENT_TIME"
CHOICE = (" If the Event time shown for the cited message answers the question, "
          "set answer to USE_EVENT_TIME and source to its number instead of retyping the time.")


def frozen(corpus, inputs):
    args = SimpleNamespace(corpus=corpus, rows=inputs / "calendar-answers/locomo-rows.jsonl",
                           previous=inputs / "retrieval-answers/predictions.jsonl",
                           annotations=inputs / "retrieval-answers/annotations.json",
                           ranks=inputs / "reply-ranking/locomo.ranks",
                           predictions=inputs / "reply-answers/reply-model.jsonl",
                           notes=inputs / "reply-answers/reply-notes.json")
    reader.pinned(args.predictions, COMBINED)
    groups, _ = reply_score.prepare(args)
    args.predictions = inputs / "period-answers/gemma.jsonl"
    reader.pinned(args.predictions, event_score.GEMMA)
    other, _ = period_score.prepare(args)
    groups[period_score.PRIMARY] = other[period_score.PRIMARY]
    jobs = {}
    for group in groups.values():
        for case, _, _ in group:
            for source in case["sources"]:
                item = {"question": case["question"], "source": source}
                jobs[reader.fingerprint(item)] = item
    return groups, jobs


def key(case, number):
    require(type(number) is int and 1 <= number <= len(case["sources"]), "missing citation")
    return reader.fingerprint({"question": case["question"], "source": case["sources"][number - 1]})


def annotated(group, readings, inputs, *, choice=False):
    notes = json.loads(reader.pinned(inputs / "reply-answers/reply-notes.json", reply_score.NOTES))
    contexts = scoring.from_annotations([c for c, _, _ in group], notes)
    for (case, previous, _), context in zip(group, contexts, strict=True):
        question = case["question"]
        original = reader.request(question, context["calendar"])
        require(reader.fingerprint(original) == previous["request"], "changed original request")
        lines = context["calendar"].splitlines()
        require(len(lines) == len(case["ids"]), "changed source count")
        offered = False
        for i, line in enumerate(lines):
            result = readings[key(case, i + 1)]
            reading = result["reading"]
            answer = reading["decision"].get("Ok") if reading else None
            suffix = f" [Event time: {answer}]" if answer else None
            require(suffix == result["annotation"], "inconsistent annotation")
            if suffix:
                offered = True
                lines[i] = line + suffix
        payload = reader.request(question, "\n".join(lines))
        if choice and offered:
            payload["messages"][0]["content"] += CHOICE
        yield payload


def arguments(description):
    parser = argparse.ArgumentParser(description=description)
    for name in ("corpus", "inputs", "readings", "predictions"):
        parser.add_argument("--" + name, type=Path, required=True)
    return parser


def main():
    parser = arguments(__doc__)
    parser.add_argument("--renderer", type=Path, required=True)
    parser.add_argument("--choice", action="store_true")
    args = parser.parse_args()
    paths = [p.resolve() for p in vars(args).values() if isinstance(p, Path)]
    require(len(set(paths)) == len(paths), "path collision")
    groups, jobs = frozen(args.corpus, args.inputs)
    readings = period_score.run_checks(jobs, args.renderer, "--event-time")
    if args.readings.exists():
        require(readings == json.loads(args.readings.read_bytes()), "renderer changed")
    else:
        args.readings.write_text(json.dumps(readings, sort_keys=True) + "\n")
    group = groups[reply_score.NEW]
    requests = list(annotated(group, readings, args.inputs, choice=args.choice))
    cache = reader.load_cache(args.predictions)
    seed = {p["request"]: p for _, p, _ in group}
    keys = {reader.fingerprint(p) for p in requests}
    require(cache.keys() <= keys and all(cache[k] == seed[k] for k in cache.keys() & seed.keys()),
            "incompatible prediction cache")
    print(f"{len(jobs)} unique source checks, {len(keys)} requests, "
          f"{len(keys & seed.keys())} reusable, {len(cache)} resumed", flush=True)
    if keys - (seed.keys() | cache.keys()):
        require(reader.local("version")["version"] == VERSION, "unexpected local reader version")
        require(any(m["name"] == reader.MODEL and m["digest"] == reader.DIGEST
                    for m in reader.local("tags")["models"]), "missing pinned reader")
    with args.predictions.open("a", encoding="utf8") as out:
        for request in requests:
            code = reader.fingerprint(request)
            if code in cache:
                continue
            cache[code] = seed[code] if code in seed else reader.predict(request)
            print(json.dumps(cache[code], sort_keys=True), file=out, flush=True)
            if len(cache) % 40 == 0 or len(cache) == len(keys):
                print(f"{len(cache)} / {len(keys)} complete", flush=True)


if __name__ == "__main__":
    main()
