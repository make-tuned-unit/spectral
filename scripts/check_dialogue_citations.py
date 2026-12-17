"""Verify all six source positions through real Spectral deliveries without a model."""
import argparse
import json
from pathlib import Path
import subprocess

import calendar_answers as reader
import evidence_replay as replay


def check(corpus, rows, binary):
    cases = reader.cases(corpus, rows, "dialogue")
    direct = {c["id"]: c["ids"] for c in reader.cases(corpus, rows, "balanced")}
    payloads, expected = [], []
    for ci, sample in enumerate(replay.load(corpus)):
        payload = replay.payload(sample)
        ids = {k: i for i, k in enumerate(t["dia_id"] for _, group in replay.sessions(sample)
                                          for t in group)}
        group = [c for c in cases if c["conversation"] == ci]
        payload["questions"] = [c["question"] for c in group]
        payloads.append(json.dumps(payload) + "\n")
        expected.append([{"balanced": [ids[k] for k in direct[c["id"]]],
                          "dialogue": [ids[k] for k in c["ids"]]} for c in group])
    result = subprocess.run([binary.resolve(), "--check-periods"], input="".join(payloads),
                            text=True, check=True, stdout=subprocess.PIPE)
    actual = [json.loads(line) for line in result.stdout.splitlines()]
    reader.require(actual == expected, "live citation order differs from frozen retrieval")
    count = sum(len(c["ids"]) + len(direct[c["id"]]) for c in cases)
    print(f"{len(cases)} deliveries, {count} Balanced and Dialogue positions verified")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("corpus", "rows", "binary"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    check(args.corpus, args.rows, args.binary)
