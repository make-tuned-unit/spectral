"""Fit on BEIR training titles, then predict from unlabelled documents and questions."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

from beir_replay import DATA, extract, payload, require

SIZES = {"scifact": 809, "nfcorpus": 2590}
ARMS = ("literal", "shuffled", "recognition")


def held(labels):
    name = " ".join(sorted(labels)).encode()
    return hashlib.sha256(name).digest()[0] < 64


def split(data, name, development):
    docs, queries, train = extract(data, name, "train", SIZES[name])
    if development and name == "scifact":
        test = {q: v for q, v in train.items() if held(v)}
        train = {q: v for q, v in train.items() if q not in test}
        require(len(train) == 593 and len(test) == 216, "unexpected training partition")
    else:
        _, _, test = extract(data, name, "dev" if development else "test",
                             324 if development else DATA[name][2])
    require(train.keys().isdisjoint(test) and test.keys().isdisjoint(docs), "split overlap")
    return docs, queries, train, test


def training(docs, queries, train, shuffle):
    ids = sorted(docs)
    lookup = {k: i for i, k in enumerate(ids)}
    questions = sorted(train, key=lambda q: hashlib.sha256(queries[q]["text"].encode()).digest())
    offset = len(questions) // 2 if shuffle else 0
    examples = []
    for i, q in enumerate(questions):
        other = questions[(i + offset) % len(questions)]
        positive = sorted(lookup[k] for k, y in train[other].items() if y > 0)
        examples.append([queries[q]["text"], positive])
    return {"titles": [docs[k].get("title") or "" for k in ids], "examples": examples}


def predict(command, data):
    return subprocess.run(command, input=json.dumps(data).encode(), stdout=subprocess.PIPE,
                          check=True).stdout


def write_run(args, name, development):
    docs, queries, train, test = split(args.data, name, development)
    path = args.out / (name + ("-dev" if development else "-test"))
    path.mkdir()
    binary = args.reader.resolve()
    models = []
    hashes = {}
    for mode in ARMS:
        pairs = training(docs, queries, train, mode == "shuffled")
        cmd = [binary, "--literal" if mode == "literal" else "--recognition"]
        weights = predict(cmd, pairs)
        require(weights == predict(cmd, pairs), "fit not repeatable")
        profile = path / (mode + ".model")
        profile.write_bytes(weights)
        models.append(profile.resolve())
        hashes[mode] = hashlib.sha256(weights).hexdigest()
    (path / "models.json").write_text(json.dumps(hashes, sort_keys=True) + "\n")
    inputs = payload(docs, queries, test)
    raw = predict([binary, *models], inputs)
    require(len(raw.splitlines()) == len(test), "missing scores")
    (path / "predictions.jsonl").write_bytes(raw)
    print(path.name, len(test), "predictions", flush=True)
    if not development:
        live = predict([args.live.resolve(), "--live", models[-1]], inputs)
        require(len(live.splitlines()) == len(test), "missing live deliveries")
        (path / "live.jsonl").write_bytes(live)
        print(path.name, len(test), "deliveries", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("data", "out", "reader", "live"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--collection", choices=SIZES)
    args = parser.parse_args()
    args.out.mkdir(exist_ok=True)
    for name in ([args.collection] if args.collection else SIZES):
        for development in (True, False):
            write_run(args, name, development)


if __name__ == "__main__":
    main()
