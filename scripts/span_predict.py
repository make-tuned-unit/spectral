"""Fit-free inference on a frozen first-message order. No scores or labels enter the Rust input."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

import calendar_answers as reader
from calendar_answers import require
import scene_answers as study
import scene_positions as quotes
from scene_replay import FILES
import span_data


def cases(split, corpus, archive):
    if split == "dev":
        return span_data.development(corpus, archive)
    require(split == "tst", "invalid split")
    return study.frozen(corpus, archive)


def inputs(samples):
    jobs = {}
    for c in samples:
        for i in dict.fromkeys(c["first"].values()):
            if i is None:
                continue
            source = c["sources"][i]
            key = reader.fingerprint(study.request(c["question"], source))
            jobs[key] = {"question": c["question"], "speaker": source["speaker"], "text": source["text"]}
    return jobs


def predictions(jobs, binary, model):
    raw = "".join(json.dumps(job) + "\n" for job in jobs.values())
    result = subprocess.run([binary.resolve(), "--predict", model], input=raw, text=True, check=True,
                            stdout=subprocess.PIPE)
    return dict(zip(jobs, map(json.loads, result.stdout.splitlines()), strict=True))


def extraction(job, prediction):
    """Require both the chosen positions and UTF-8 bytes to identify the same span."""
    if prediction is None:
        return {"kind": "abstained", "tokens": 0}
    first, last = prediction["choice"]
    mass = prediction["mass"]
    require(type(first) is int and type(last) is int and type(mass) is int
            and 0 <= mass <= 1_000_000, "bad model output")
    words = job["text"].split(" ")
    if first == last == 0:
        kind, start, size = "speaker", 0, len(job["speaker"].encode())
    else:
        require(1 <= first <= last <= len(words), "unavailable selection")
        kind = "statement"
        start = len((job["speaker"] + ": ").encode()) + sum(len(w.encode()) + 1 for w in words[:first-1])
        size = len(" ".join(words[first-1:last]).encode())
    span = {"start": start, "end": start + size}
    require(span == prediction["span"] and all(type(v) is int for v in prediction["span"].values()),
            "changed byte boundaries")
    return {"kind": kind, "span": span, "tokens": 0}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("corpus", "archive", "binary", "model", "output"):
        parser.add_argument("--" + arg, type=Path, required=True)
    parser.add_argument("--split", choices=("dev", "tst"), required=True)
    parser.add_argument("--dev-replies", type=Path)
    parser.add_argument("--quote-check", type=Path)
    parser.add_argument("--dev-positions", type=Path)
    args = parser.parse_args()
    paths = [v.resolve() for v in vars(args).values() if isinstance(v, Path)]
    require(len(set(paths)) == len(paths), "path collision")
    extra = (args.dev_replies, args.quote_check, args.dev_positions)
    require(not any(extra) or (args.split == "dev" and all(extra)), "incomplete development inputs")
    jobs = inputs(cases(args.split, args.corpus, args.archive))
    results = predictions(jobs, args.binary, args.model)
    for key, job in jobs.items():
        extraction(job, results[key])
    if all(extra):
        cache = reader.load_cache(args.dev_replies)
        proposals = {k: quotes.proposal(v, cache[k]) for k, v in jobs.items()}
        checked = quotes.check_quotes(proposals, cache, args.quote_check)
        args.dev_positions.write_text("".join(json.dumps(r, sort_keys=True) + "\n" for r in checked))
    payload = {"weights_sha256": hashlib.sha256(args.model.read_bytes()).hexdigest(),
               "predictions": results}
    args.output.write_text(json.dumps(payload, sort_keys=True) + "\n")
    print(args.split, FILES[args.split], len(jobs), "positions checked")


if __name__ == "__main__":
    main()
