#!/usr/bin/env python3
"""Blind LongMemEval-S for an order-only retrieval regression, one history per probe."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path

from prepare import normalized, opaque, pack, save, transcript_text

# Digest insensitive to file formatting, order of questions and local sharding.
PIN = "f495b499d24229d811b200653904da4467ce34766faffa478f4cf50da9b07373"


def load(source):
    paths = [source] if source.is_file() else [source / f"s{i}" / "input.json" for i in range(10)]
    rows = []
    for path in paths:
        with path.open(encoding="utf-8") as src:
            rows.extend(json.load(src))
    rows.sort(key=lambda q: q["question_id"])
    digest = hashlib.sha256()
    for row in rows:
        digest.update((pack(row) + "\n").encode())
    if digest.hexdigest() != PIN:
        raise ValueError("wrong LongMemEval-S version")
    return rows


def turns(rows, probes, partitions, labels):
    for j, q in enumerate(rows):
        key = opaque("transfer-probe", j)
        probes.append({"key": key, "text": q["question"]})
        count = 0
        refs = []
        for e, session in enumerate(q["haystack_sessions"]):
            # Source session names can reveal relevance and need not be unique.
            episode = opaque("transfer-session", j, e)
            if not session:
                raise ValueError("empty session")
            for i, m in enumerate(session):
                if m["role"] not in ("user", "assistant"):
                    raise ValueError("unexpected speaker")
                turn = opaque("transfer-turn", j, e, i)
                text = transcript_text({"role": m["role"], "content": m["content"]})
                yield {"key": turn, "episode": episode, "step": i, "role": m["role"], "text": text}
                count += 1
                if m.get("has_answer"):
                    refs.append({"source": opaque("transfer-text", normalized(text)), "episode": episode,
                                 "turns": [turn], "verbatim": [turn], "role": m["role"]})
        if not count:
            raise ValueError("empty history")
        partitions.append({"key": key, "rows": count})
        labels.append({"key": key, "duplicate": opaque("query", normalized(q["question"])),
                       "abstain": q["question_id"].endswith("_abs"), "references": refs})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="longmemeval_s_cleaned.json or local s0–s9 shard directory")
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    output = args.output / "transfer-dev"
    inputs, labels = output / "inputs", output / "scoring" / "labels.jsonl"
    for folder in [inputs, labels.parent]:
        folder.mkdir(exist_ok=True, parents=True)
    probes, partitions, gold = [], [], []
    history = turns(load(args.source), probes, partitions, gold)
    files = [
        save(inputs / "history.jsonl", history),
        save(inputs / "queries.jsonl", probes),
        save(inputs / "partitions.jsonl", partitions),
    ]
    manifest = {"dataset": "transfer", "split": "dev", "inputs": files, "scoring": save(labels, gold)}
    (output / "manifest.json").write_text(pack(manifest) + "\n", encoding="utf-8")
    print(pack(manifest))


if __name__ == "__main__":
    main()
