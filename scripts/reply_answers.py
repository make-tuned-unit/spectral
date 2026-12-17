"""Run the same local MiniCPM request on six reordered Dialogue messages."""
import argparse
from datetime import datetime
import json
from pathlib import Path

import calendar_answers as reader
import calendar_score as scoring
import evidence_replay as replay
import period_score as period
from retrieval_answers import VERSION

RANKS = "563205bfb65b56c9387d7226d2d582175eb4956196327784f87d9336a928cfba"


def cases(corpus, rows, ranks):
    old = reader.cases(corpus, rows, "dialogue")
    orders = list(map(json.loads, reader.pinned(ranks, RANKS).splitlines()))
    sources = []
    for sample, group in zip(replay.load(corpus), orders, strict=True):
        reader.require(len(group) == len(sample["qa"]), "incomplete ranking")
        turns = []
        for stamp, messages in replay.sessions(sample):
            day = datetime.strptime(stamp, "%I:%M %p on %d %B, %Y").date().isoformat()
            for m in messages:
                source = {"date": day, "text": m["speaker"] + ": " + m["text"].strip()}
                turns.append((m["dia_id"], source))
        sources.append(turns)
    result = []
    for case in old:
        _, c, q = case["id"].split("_")
        order = orders[int(c)][int(q)]
        turns = sources[int(c)]
        reader.require([turns[i][0] for i in order["dialogue"][:6]] == case["ids"],
                       "Dialogue order changed")
        six = order["combined"]
        reader.require(len(set(six)) == len(six) == 6 and set(six) <= set(order["dialogue"]),
                       "invalid reply order")
        result.append({**case, "ids": [turns[i][0] for i in six],
                       "sources": [turns[i][1] for i in six]})
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("corpus", "rows", "ranks", "renderer", "previous", "predictions", "notes"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    reader.require(len({p.resolve() for p in vars(args).values()}) == len(vars(args)), "path collision")
    reader.require(reader.local("version")["version"] == VERSION, "wrong reader version")
    reader.require(any(m["name"] == reader.MODEL and m["digest"] == reader.DIGEST
                       for m in reader.local("tags")["models"]), "missing pinned reader")
    reader.pinned(args.previous, period.PREVIOUS)
    previous = reader.load_cache(args.previous)
    samples = cases(args.corpus, args.rows, args.ranks)
    rendered = reader.render(samples, args.renderer)
    notes = scoring.annotations(samples, rendered)
    if args.notes.exists():
        reader.require(json.loads(args.notes.read_bytes()) == notes, "renderer changed")
    else:
        args.notes.write_text(json.dumps(notes, sort_keys=True) + "\n")
    jobs = [reader.request(c["question"], pair["calendar"])
            for c, pair in zip(samples, rendered, strict=True)]
    cache = reader.load_cache(args.predictions)
    keys = set(map(reader.fingerprint, jobs))
    reader.require(cache.keys() <= keys and all(previous[k] == cache[k]
                   for k in previous.keys() & cache.keys()), "incompatible cache")
    print(f"{len(keys)} requests, {len(keys & previous.keys())} reusable, {len(cache)} cached", flush=True)
    with args.predictions.open("a", encoding="utf8") as out:
        for job in jobs:
            key = reader.fingerprint(job)
            if key in cache:
                continue
            cache[key] = previous[key] if key in previous else reader.predict(job)
            print(json.dumps(cache[key], sort_keys=True), file=out, flush=True)
            if len(cache) == 1 or len(cache) % 20 == 0:
                print(f"{len(cache)} / {len(keys)} complete", flush=True)


if __name__ == "__main__":
    main()
