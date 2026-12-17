"""Pinned PAWS-Wiki training and unlabelled prediction streams."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

FILES = {
    "train": "28cea292e3fe964ca951cc3fd08e8edcdc31ea7118eafc7b9725b5702e78f50c",
    "dev": "069c5c604db421f5d3513e932e9b1025456f1ffa7321ddb8336189bbc627bd67",
    "test": "51fc5f45bf33e7991a0c09b38bb4ff1ee482afd170128ae5ae5d8c4ba1d250cf",
}
MODELS = {
    "bag": "a2e7c2e0366cf7f266f72d65abefc11146afdd640ca10a0b5ead512fea136fcd",
    "literal": "96ac8ff9a166e92bc346a52ed136efda63da572e6221dea6370c629edd59b5e7",
    "landmarks": "535bf3a95730ce95960c2182b73344ffeb572381dc5b1d4790bace5c86aaa688",
}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def load(path):
    raw = path.read_bytes()
    digest = hashlib.sha256(raw).hexdigest()
    name, = [k for k, v in FILES.items() if v == digest]
    rows = []
    for line in raw.decode().splitlines()[1:]:
        _, a, b, label = line.split("\t")
        rows.append((a, b, int(label)))
    return name, rows


def requests(mode, rows):
    if mode == "bank":
        yield sorted((a for a, _, _ in rows), key=lambda s: hashlib.sha256(s.encode()).digest())
        for _, b, _ in rows:
            yield b
    elif mode == "pairs":
        for a, b, _ in rows:
            yield [a, b]
    else:
        raise ValueError("invalid mode")


def run(command, rows):
    batch = "".join(json.dumps(x) + "\n" for x in rows).encode()
    return subprocess.run(command, input=batch, stdout=subprocess.PIPE, check=True).stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for k in ("corpus", "binary", "out"):
        parser.add_argument("--" + k, type=Path, required=True)
    parser.add_argument("--models", type=Path)
    parser.add_argument("--live", type=Path, help="optional order_bank executable for the test audit")
    args = parser.parse_args()
    name, rows = load(args.corpus)
    require((name == "train") == (args.models is None), "wrong training or prediction split")
    require(not args.live or name == "test", "live audit runs on test only")
    args.out.mkdir()
    if args.models is None:
        for mode, expected in MODELS.items():
            raw = run([args.binary.resolve(), "--train", mode, "192"],
                      ({"s1": a, "s2": b, "label": y} for a, b, y in rows))
            require(hashlib.sha256(raw).hexdigest() == expected, "weights changed")
            (args.out / (mode + ".model")).write_bytes(raw)
    else:
        for mode, expected in MODELS.items():
            raw = (args.models / (mode + ".model")).read_bytes()
            require(hashlib.sha256(raw).hexdigest() == expected, "wrong model")
        for mode in ("pairs", "bank"):
            raw = run([args.binary.resolve(), "--" + mode, args.models.resolve()], requests(mode, rows))
            require(len(raw.splitlines()) == len(rows), "missing output")
            (args.out / (mode + ".jsonl")).write_bytes(raw)
        if args.live:
            raw = run([args.live.resolve(), args.models.resolve() / "landmarks.model"], requests("bank", rows))
            require(len(raw.splitlines()) == len(rows), "missing live output")
            (args.out / "live.jsonl").write_bytes(raw)
    print(name, len(rows))


if __name__ == "__main__":
    main()
