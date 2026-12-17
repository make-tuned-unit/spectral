"""Replay LoCoMo temporal questions with four six-message retrieval orders."""
import argparse
import json
from pathlib import Path

import calendar_answers as reader

RANKINGS = ("dialogue", "bm25_window", "bm25", "balanced")
VERSION = "0.40.18"
SEED_CACHE = "b370ffa17d8e6fb88228aa431cd8553329f626466bad7c69e3a3d54c215d2491"


def cases(args):
    return {name: reader.cases(args.corpus, args.rows, name) for name in RANKINGS}


def render(samples, renderer):
    return {name: reader.render(group, renderer) for name, group in samples.items()}


def requests(samples, contexts):
    for i, case in enumerate(samples["balanced"]):
        offset = i % len(RANKINGS)
        for name in RANKINGS[offset:] + RANKINGS[:offset]:
            reader.require(samples[name][i]["id"] == case["id"], "misaligned question")
            yield reader.request(case["question"], contexts[name][i]["calendar"])


def infer(args):
    reader.require(reader.local("version")["version"] == VERSION, "unexpected reader version")
    reader.require(any(m["name"] == reader.MODEL and m["digest"] == reader.DIGEST
                       for m in reader.local("tags")["models"]), "missing pinned model")
    samples = cases(args)
    contexts = render(samples, args.renderer)
    jobs = {reader.fingerprint(p): p for p in requests(samples, contexts)}
    cache = reader.load_cache(args.predictions)
    reader.require(cache.keys() <= jobs.keys(), "unrelated predictions in cache")
    if args.seed_cache:
        reader.pinned(args.seed_cache, SEED_CACHE)
        seed = reader.load_cache(args.seed_cache)
        for key in cache.keys() & seed.keys():
            reader.require(cache[key] == seed[key], "conflicting responses for identical request")
    else:
        seed = {}
    print(f"{len(jobs)} distinct prompts, {len(cache)} resumed, "
          f"{len((jobs.keys() & seed.keys()) - cache.keys())} reusable", flush=True)
    with args.predictions.open("a", encoding="utf8") as out:
        for key, payload in jobs.items():
            if key in cache:
                continue
            prediction = seed[key] if key in seed else reader.predict(payload)
            reader.require(prediction["request"] == key, "request mismatch")
            print(json.dumps(prediction, sort_keys=True), file=out, flush=True)
            cache[key] = prediction
            if len(cache) % 20 == 0 or len(cache) == len(jobs):
                print(f"{len(cache)} / {len(jobs)} complete", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("corpus", "rows", "predictions", "renderer"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--seed-cache", type=Path)
    infer(parser.parse_args())


if __name__ == "__main__":
    main()
