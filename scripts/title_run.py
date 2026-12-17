"""Fit title profiles, replay reviewed search, and verify live receipt prefixes."""
import argparse
import hashlib
import json
from pathlib import Path
import tempfile

from association_run import ARMS, SIZES, predict, split, training
from beir_replay import payload, require


def run(args, name, dev, expected):
    key = name + ("-dev" if dev else "-test")
    docs, queries, train, evaluation = split(args.data, name, dev)
    search = payload(docs, queries, evaluation)
    folder = args.out / key
    folder.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        scaled = args.stage in ("scaled", "scaled-rank")
        profiles = []
        pairs = training(docs, queries, train, False)
        for arm in ARMS:
            if args.stage not in ("rank", "all") and arm != "recognition":
                continue
            mode = "--literal" if arm == "literal" else "--recognition"
            data = training(docs, queries, train, True) if arm == "shuffled" else pairs
            model = predict([args.bin / "association_replay", mode], data)
            digest = hashlib.sha256(model).hexdigest()
            require(digest == expected[key]["profiles"][arm], "training profile changed")
            path = Path(tmp) / arm
            path.write_bytes(model)
            profiles.append(path)
        joint = args.stage in ("cues", "cues-rank")
        if args.stage in ("rank", "all") or scaled or joint:
            flags = ["--reviewed-cues"] if joint else ["--scaled"] if scaled else []
            command = [args.bin / "title_replay", *flags, *profiles]
            rows = predict(command, {**search, "reviews": pairs["examples"]})
            require(len(rows.splitlines()) == len(evaluation), "missing rankings")
            filename = "cues.jsonl" if joint else "scaled.jsonl" if scaled else "rankings.jsonl"
            (folder / filename).write_bytes(rows)
            print(key, len(evaluation), "rankings", flush=True)
        if not dev and args.stage not in ("rank", "scaled-rank", "cues-rank"):
            source = Path(tmp) / "training.json"
            source.write_text(json.dumps(pairs["examples"]))
            mode = {"all": "live", "scaled": "compare-v2", "cues": "cues-live"}.get(args.stage, args.stage)
            command = [args.bin / "response_replay", "--title-" + mode, profiles[-1], source]
            deliveries = predict(command, search)
            require(len(deliveries.splitlines()) == len(evaluation), "missing receipt")
            (folder / (mode + ".jsonl")).write_bytes(deliveries)
            print(key, len(evaluation), mode, flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("data", "bin", "out", "previous"):
        parser.add_argument("--" + arg, type=Path, required=True)
    parser.add_argument("--collection", choices=SIZES)
    parser.add_argument("--stage", choices=("rank", "live", "times", "compare", "scaled", "scaled-rank",
                                            "cues", "cues-live", "cues-rank", "cue-cost", "stages", "all"),
                        default="all")
    args = parser.parse_args()
    args.out.mkdir(exist_ok=True)
    expected = json.loads(args.previous.read_bytes())["tables"]
    for name in ([args.collection] if args.collection else SIZES):
        if args.stage in ("rank", "all", "scaled", "scaled-rank", "cues", "cues-rank"):
            run(args, name, True, expected)
        run(args, name, False, expected)


if __name__ == "__main__":
    main()
