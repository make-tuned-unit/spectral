"""Run document-only cue search. No training profile or source reviews are read by the engine."""
import argparse
from pathlib import Path

from association_run import SIZES, predict, split
from beir_replay import DATA, extract, payload, require


def run(args, name, development):
    if development:
        docs, queries, _, evaluation = split(args.data, name, True)
    else:
        docs, queries, evaluation = extract(args.data, name, "test", DATA[name][2])
    key = name + ("-dev" if development else "-test")
    folder = args.out / key
    folder.mkdir(exist_ok=True)
    search = payload(docs, queries, evaluation)
    for stage, command in [
        ("rank", [args.bin / "recurring_replay"]),
        ("live", [args.bin / "response_replay", "--recurring-live"]),
        ("keys", [args.bin / "recurring_replay", "--time-keys"]),
    ]:
        if stage == "keys" and args.stage != "keys":
            continue
        if stage == "live" and development or args.stage not in ("all", stage):
            continue
        raw = predict(command, search)
        require(len(raw.splitlines()) == len(evaluation), "missing query results")
        (folder / (stage + ".jsonl")).write_bytes(raw)
        print(key, stage, len(evaluation), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("data", "bin", "out"):
        parser.add_argument("--" + arg, type=Path, required=True)
    parser.add_argument("--stage", choices=("all", "rank", "live", "keys"), default="all")
    args = parser.parse_args()
    args.out.mkdir(exist_ok=True)
    for name in SIZES:
        if args.stage not in ("live", "keys"):
            run(args, name, True)
        run(args, name, False)


if __name__ == "__main__":
    main()
