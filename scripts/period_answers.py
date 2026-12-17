"""Collect one second-reader reply per frozen Balanced calendar prompt."""
import argparse
import json
from pathlib import Path

import calendar_answers as reader
import calendar_score as scoring
from retrieval_answers import VERSION

MODEL = "gemma4:e4b-it-qat"
DIGEST = "ee665637121887cf3befff38abbb1be4ee117c7db867d97a67e29049ecd7e15f"
NOTES = "e344eece78303ed60a32c701bd09b6d7a9f6b015c1100cf0db4d9c878ac05c7b"


def cases(args, ranking):
    samples = reader.cases(args.corpus, args.rows, ranking)
    notes = json.loads(reader.pinned(args.annotations, NOTES))[ranking]
    return samples, scoring.from_annotations(samples, notes)


def request(case, context):
    return {**reader.request(case["question"], context["calendar"]),
            "model": MODEL, "keep_alive": "1m"}


def arguments(description):
    parser = argparse.ArgumentParser(description=description)
    for name in ("corpus", "rows", "annotations", "predictions"):
        parser.add_argument("--" + name, type=Path, required=True)
    return parser


def main():
    args = arguments(__doc__).parse_args()
    reader.require(reader.local("version")["version"] == VERSION, "unexpected reader version")
    reader.require(any(m["name"] == MODEL and m["digest"] == DIGEST
                       for m in reader.local("tags")["models"]), "missing pinned model")
    samples, contexts = cases(args, "balanced")
    jobs = [request(c, pair) for c, pair in zip(samples, contexts, strict=True)]
    cache = reader.load_cache(args.predictions, digest=DIGEST)
    reader.require(cache.keys() <= {reader.fingerprint(j) for j in jobs}, "unrelated predictions")
    print(f"{len(jobs)} questions, {len(cache)} cached requests", flush=True)
    with args.predictions.open("a", encoding="utf8") as out:
        for job in jobs:
            key = reader.fingerprint(job)
            if key in cache:
                continue
            cache[key] = reader.predict(job, model=MODEL, digest=DIGEST)
            print(json.dumps(cache[key], sort_keys=True), file=out, flush=True)
            if len(cache) == 1 or len(cache) % 10 == 0:
                print(f"{len(cache)} requests complete", flush=True)


if __name__ == "__main__":
    main()
