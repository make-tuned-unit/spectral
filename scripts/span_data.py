"""Training labels and held-apart first-message development requests for answer extraction."""
import argparse
import hashlib
import json
from pathlib import Path
from zipfile import ZipFile

import calendar_answers as reader
from calendar_answers import require
import scene_answers as study
from scene_replay import FILES, SCENES

TRAIN = "d63685693b30cee5d33b7cf2e6408cd284c05e49be1b3b06954c4d01cfe1c91b"
DEV_ORDER = "c28fdd6107a5dbe6f1a4fbf6b9116ff54b982d23a0cc4e6557424928ae015d68"


def source(turn):
    return {"speaker": " ".join(turn["speakers"]), "text": turn["utterance"].strip()}


def development(corpus, archive):
    data = json.loads(reader.pinned(corpus, FILES["dev"]))
    with ZipFile(archive) as z:
        raw = z.read("dev.snapshot")
    require(hashlib.sha256(raw).hexdigest() == DEV_ORDER, "changed development deliveries")
    orders = map(json.loads, raw.splitlines())
    cases = []
    for ci, (item, ranks) in enumerate(zip(data["data"], orders, strict=True)):
        block, = item["paragraphs"]
        sources = [source(t) for t in block["utterances:"]]
        for qi, (qa, order) in enumerate(zip(block["qas"], ranks, strict=True)):
            cases.append({"id": f"dev_{ci}_{qi}", "sources": sources, "question": qa["question"],
                          "first": {"local_idf": order[0] if order else None}})
    require(len(cases) == SCENES["dev"][1], "wrong development count")
    return cases


def training(corpus):
    data = json.loads(reader.pinned(corpus, TRAIN))
    for item in data["data"]:
        block, = item["paragraphs"]
        turns = block["utterances:"]
        for qa in block["qas"]:
            positions = {}
            for a in qa["answers"]:
                i = a["utterance_id"]
                require(type(i) is int and 0 <= i < len(turns), "invalid training message")
                bounds = (0, 0) if a["is_speaker"] else (1 + a["inner_start"], 1 + a["inner_end"])
                positions.setdefault(i, set()).add(bounds)
            for i, positives in positions.items():
                yield {"question": qa["question"], **source(turns[i]), "answers": sorted(positives)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--corpus", type=Path, required=True)
    parser.add_argument("--archive", type=Path, help="scene retrieval archive for development inference")
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument("--training", type=Path, help="new training JSONL")
    target.add_argument("--predictions", type=Path, help="development reply cache")
    args = parser.parse_args()
    paths = [p.resolve() for p in vars(args).values() if p]
    require(len(paths) == len(set(paths)), "path collision")
    if args.training:
        with args.training.open("x", encoding="utf8") as out:
            for example in training(args.corpus):
                print(json.dumps(example, sort_keys=True), file=out)
    else:
        require(args.archive is not None, "supply the frozen archive")
        study.infer(study.requests(development(args.corpus, args.archive)), args.predictions)


if __name__ == "__main__":
    main()
