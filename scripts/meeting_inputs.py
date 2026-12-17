"""Generate separate unlabelled QMSum requests and training-only passage memberships."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

from calendar_answers import require
import evidence_replay as evidence

FILES = {"train": "55964a968e4b4c1c9da2434678f213f3b70c0c3d3cf609f5cd4ecd44cc8d2427",
         "val": "fc7444e241bdbe6997c01720d07f1a58b7357284acb73f909766e5a4700db49f",
         "tst": evidence.QMSUM}
MODES = ("individual", "literal", "neighborhood")
START = "2025-01-01T12:00:00Z"


def load(path):
    raw = path.read_bytes()
    digest = hashlib.sha256(raw).hexdigest()
    split, = [name for name, sha in FILES.items() if digest == sha]
    return split, [json.loads(line) for line in raw.splitlines()]


def live(meeting):
    return {"start": START,
            "texts": [t["speaker"] + ": " + t["content"].strip() for t in meeting["meeting_transcripts"]],
            "questions": [q["query"] for q in meeting["specific_query_list"]]}


def ranking_inputs(meetings):
    for meeting in meetings:
        m = live(meeting)
        yield {"sessions": [{"start": m["start"], "texts": m["texts"]}], "questions": m["questions"]}


def ordered(meetings, ranks, training=False):
    for meeting, queries in zip(meetings, ranks, strict=True):
        m = live(meeting)
        items = []
        for q, r in zip(meeting["specific_query_list"], queries, strict=True):
            row = {"question": q["query"], "ranked": r["balanced"]}
            if training:
                indices = set()
                for left, right in q["relevant_text_span"]:
                    require(0 <= int(left) <= int(right) < len(m["texts"]), "bad training interval")
                    indices.update(range(int(left), int(right) + 1))
                require(indices, "missing training evidence")
                row["accepted"] = sorted(indices)
            else:
                row["bm25"] = r["bm25"]
            items.append(row)
        yield {"texts": m["texts"], "queries": items}


def lines(rows):
    return "".join(json.dumps(r) + "\n" for r in rows).encode()


def run(command, batch):
    return subprocess.run(command, input=batch, check=True, stdout=subprocess.PIPE).stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("corpus", "ranks", "out", "binary"):
        parser.add_argument("--" + arg, type=Path, required=True)
    parser.add_argument("--replay", type=Path, help="create fresh ranks with evidence_replay")
    parser.add_argument("--models", type=Path, help="omit to train on the training file")
    args = parser.parse_args()
    split, meetings = load(args.corpus)
    require((split == "train") == (args.models is None), "training and evaluation must be separate")
    if args.replay:
        raw = run([args.replay.resolve(), "--replies"], lines(ranking_inputs(meetings)))
        with args.ranks.open("xb") as f:
            f.write(raw)
    ranks = list(map(json.loads, args.ranks.read_bytes().splitlines()))
    batch = lines(ordered(meetings, ranks, training=split == "train"))
    args.out.mkdir()
    if split == "train":
        for name in MODES:
            weights = run([args.binary.resolve(), "--train", name, "40"], batch)
            (args.out / f"{name}.model").write_bytes(weights)
    else:
        positions = run([args.binary.resolve(), "--predict", args.models], batch)
        (args.out / "positions.jsonl").write_bytes(positions)
        deliveries = run([args.binary.resolve(), "--live", args.models], lines(map(live, meetings)))
        (args.out / "live.jsonl").write_bytes(deliveries)
    print(split, len(meetings), "meetings")


if __name__ == "__main__":
    main()
