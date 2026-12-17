"""Episode-disjoint training and frozen six-message inputs for citation selection."""
import argparse
from datetime import datetime, timedelta, timezone
import hashlib
import json
from pathlib import Path
import subprocess
from zipfile import ZipFile

import calendar_answers as reader
from calendar_answers import require
import evidence_replay
import scene_answers
import scene_replay
import span_data


FOLDS = 4
FILES = {"trn": span_data.TRAIN, **{s: scene_replay.FILES[s] for s in ("dev", "tst")}}
ORDERS = {"dev": span_data.DEV_ORDER, "tst": scene_answers.CONTROL["snapshot"]}
START = datetime(2025, 1, 1, 12, tzinfo=timezone.utc)


def load(corpus, split):
    return json.loads(reader.pinned(corpus, FILES[split]))


def orders(archive, split):
    with ZipFile(archive) as z:
        raw = z.read(f"{split}.snapshot")
    require(hashlib.sha256(raw).hexdigest() == ORDERS[split], "changed deliveries")
    return list(map(json.loads, raw.splitlines()))


def candidates(block, order):
    turns = block["utterances:"]
    require(len(order) <= 6 and len(set(order)) == len(order) and
            all(type(i) is int and 0 <= i < len(turns) for i in order), "invalid citation list")
    out = []
    for i in order:
        v = span_data.source(turns[i])
        out.append({"content": v["speaker"] + ": " + v["text"],
                    "at": (START + timedelta(seconds=i)).isoformat()})
    return out


def queries(data, ranks):
    """The predictor gets no annotations, source IDs, episode or question numbers."""
    for scene, orders_for_scene in zip(data["data"], ranks, strict=True):
        block, = scene["paragraphs"]
        for q, order in zip(block["qas"], orders_for_scene, strict=True):
            yield {"question": q["question"], "sources": candidates(block, order)}


def partitions(data, ranks, reviews):
    """Group by episode before splitting, keeping all questions of a scene together."""
    folds = [[] for _ in range(FOLDS)]
    examples = [[] for _ in range(FOLDS)]
    episodes = {}
    inputs = iter(queries(data, ranks))
    for scene, orders_for_scene in zip(data["data"], ranks, strict=True):
        episode = scene["title"].rsplit("_", 1)[0]
        fold = episodes.setdefault(episode, len(episodes) % FOLDS)
        block, = scene["paragraphs"]
        for q, order in zip(block["qas"], orders_for_scene, strict=True):
            hits = dict.fromkeys(a["utterance_id"] for a in q["answers"])
            for i in hits:
                row = next(reviews)
                require(row["question"] == q["question"] and
                        all(row[k] == v for k, v in span_data.source(block["utterances:"][i]).items()),
                        "review order changed")
                examples[fold].append(row)
            accepted = [n for n, i in enumerate(order, 1) if i in hits]
            folds[fold].append({**next(inputs), "accepted": accepted})
    require(next(reviews, None) is None and next(inputs, None) is None, "unconsumed rows")
    return folds, examples


def lines(rows):
    return "".join(json.dumps(r, sort_keys=True) + "\n" for r in rows)


def prepare(corpus, binary, span, out):
    data = load(corpus, "trn")
    out.mkdir()
    requests = map(evidence_replay.payload, scene_replay.scenes(data))
    raw = scene_replay.run(binary, "--check-local-idf", requests)
    (out / "trn.snapshot").write_bytes(raw)
    train(corpus, data, raw, span, out)


def train(corpus, data, raw, span, out):
    ranks = list(map(json.loads, raw.splitlines()))
    folds, examples = partitions(data, ranks, span_data.training(corpus))
    for k, fold in enumerate(folds):
        training = (v for j, rows in enumerate(examples) if j != k for v in rows)
        model = subprocess.run([span.resolve(), "--train", "16"], input=lines(training).encode(),
                               stdout=subprocess.PIPE, check=True).stdout
        (out / f"{k}.model").write_bytes(model)
        (out / f"{k}.jsonl").write_text(lines(fold))
        print("held-out group", k, len(fold), "questions", len(examples[k]), "excluded pairs", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("corpus", "replay", "span", "out"):
        parser.add_argument("--" + arg, type=Path, required=True)
    args = parser.parse_args()
    prepare(args.corpus, args.replay, args.span, args.out)


if __name__ == "__main__":
    main()
