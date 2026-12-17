"""Label-blind source selection with an independent live LocalIdf delivery check."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

from calendar_answers import require
import citation_data as data
import span_predict
from span_score import MODELS

SELECTORS = {
    "single": "5013fc3d6596f39195f02afb03c934e841ef04d593aa586fe4875e97849c21ea",
    "dialogue": "5d2fda68e647f4277777c51b55ae8e752e4eb9bd5882f27ff7e25ff12701217f",
    "joint": "83d92db985ce10a622877f22eb6a49f6241e20d5665922603be253a6a55847c1",
    "literal": "aa87c85bb229b938790dbbee7f93529238e18a1ed571028cda86a1b9e1bc14b8",
    "unordered": "ab148b1073597c6f8d9ff9cb6c130ce151150dbeacf5fdff022388939fadf2f5",
}
CUTOFF = 300_000


def run(command, batch):
    proc = subprocess.run(command, input=batch.encode(), stdout=subprocess.PIPE, check=True)
    return list(map(json.loads, proc.stdout.splitlines()))


def live_requests(corpus):
    for scene in corpus["data"]:
        block, = scene["paragraphs"]
        turns = [data.span_data.source(t) for t in block["utterances:"]]
        yield {"texts": [t["speaker"] + ": " + t["text"] for t in turns],
               "start": data.START.isoformat(),
               "questions": [{"question": q["question"], "replies": [None, None]} for q in block["qas"]]}


def validate(row, order, sources):
    require(row["order"] == order and len(row["neighbors"]) == len(order)
            and all(type(i) is int for i in row["order"])
            and all(type(b) is bool for b in row["neighbors"]), "changed delivery")
    require(row["choices"].keys() == SELECTORS.keys(), "missing selector")
    for v in row["choices"].values():
        if not order:
            require(v is None, "prediction on empty result")
            continue
        require(v and type(v["number"]) is int and 1 <= v["number"] <= len(order)
                and type(v["share"]) is int and 0 <= v["share"] <= 1_000_000
                and v["answer"] is not None, "invalid citation")
        idx = order[v["number"] - 1]
        span_predict.extraction(sources[idx], v["answer"])


def predict(corpus, ranks, binary, check, models, spans):
    require(hashlib.sha256(spans.read_bytes()).hexdigest() == MODELS["recognition"], "wrong span model")
    batch = data.lines(data.queries(corpus, ranks))
    outputs = {}
    for name, digest in SELECTORS.items():
        model = models / (name + ".model")
        require(hashlib.sha256(model.read_bytes()).hexdigest() == digest, "wrong selector")
        outputs[name] = run([binary.resolve(), "--predict", model, spans], batch)
    scenes = run([check.resolve(), "--live-selector", models / "joint.model", spans],
                 data.lines(live_requests(corpus)))
    choices = iter(zip(*outputs.values(), strict=True))
    for scene, expected, live in zip(corpus["data"], ranks, scenes, strict=True):
        block, = scene["paragraphs"]
        sources = list(map(data.span_data.source, block["utterances:"]))
        for order, seen in zip(expected, live, strict=True):
            selected = dict(zip(outputs, next(choices), strict=True))
            require(selected["joint"] == seen["selected"], "live quotation disagrees")
            row = {"order": seen["order"], "neighbors": seen["neighbors"], "choices": selected}
            validate(row, order, sources)
            yield row
    require(next(choices, None) is None, "extra choices")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--split", choices=data.ORDERS, required=True)
    for arg in ("corpus", "archive", "binary", "check", "models", "spans", "output"):
        parser.add_argument("--" + arg, type=Path, required=True)
    args = parser.parse_args()
    corpus = data.load(args.corpus, args.split)
    ranks = data.orders(args.archive, args.split)
    rows = list(predict(corpus, ranks, args.binary, args.check, args.models, args.spans))
    require(len(rows) == data.scene_replay.SCENES[args.split][1], "wrong question count")
    with args.output.open("x") as out:
        out.write(data.lines(rows))
    print(args.split, len(rows), "deliveries verified")


if __name__ == "__main__":
    main()
