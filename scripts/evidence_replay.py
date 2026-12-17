#!/usr/bin/env python3
"""Score LoCoMo or QMSum retrieval and source order. See docs/EVIDENCE.md."""
import argparse
from collections import Counter
from datetime import datetime
import hashlib
import json
from pathlib import Path
import random
import re
import subprocess
import sys

from locomo_to_oracle import to_lme_date

LOCOMO = "79fa87e90f04081343b8c8debecb80a9a6842b76a7aa537dc9fdf651ea698ff4"
QMSUM = "6bcd428211260ad2efae3af76cbaf6a7f5ae4bb5e1e59c45a4b8e89539cb9208"
CATEGORIES = {0: "specific", 1: "multi-hop", 2: "temporal", 4: "single-hop"}
MAX_TURNS = 40
MAX_BYTES = 6000


def load(path):
    raw = path.read_bytes()
    digest = hashlib.sha256(raw).hexdigest()
    if digest == LOCOMO:
        return json.loads(raw)
    if digest == QMSUM:
        return [meeting(json.loads(line)) for line in raw.splitlines()]
    raise ValueError("Dataset differs from both pinned sources. See docs/EVIDENCE.md.")


def meeting(sample):
    # Keep even the 17 speaker-only utterances to preserve span offsets.
    turns = [{"dia_id": str(i), "text": t["content"], "speaker": t["speaker"]}
             for i, t in enumerate(sample["meeting_transcripts"])]
    questions = []
    for q in sample["specific_query_list"]:
        spans = []
        for a, b in q["relevant_text_span"]:
            if not 0 <= int(a) <= int(b) < len(turns):
                raise ValueError("invalid meeting span")
            spans.append([str(n) for n in range(int(a), int(b) + 1)])
        questions.append({"category": 0, "question": q["query"], "spans": spans,
                          "evidence": [i for span in spans for i in span]})
    return {"turns": turns, "qa": questions, "general": len(sample["general_query_list"])}


def sessions(sample):
    if "turns" in sample:
        yield "12:00 pm on 1 January, 2025", sample["turns"]
        return
    c = sample["conversation"]
    keys = sorted((k for k in c if re.fullmatch(r"session_\d+", k)),
                  key=lambda k: int(k.split("_")[1]))
    for key in keys:
        turns = [t for t in c[key] if (t.get("text") or "").strip()]
        yield c[key + "_date_time"], turns


def payload(sample):
    blocks = []
    for date, turns in sessions(sample):
        start = datetime.strptime(to_lme_date(date), "%Y/%m/%d (%a) %H:%M")
        texts = [t["speaker"] + ": " + t["text"].strip() for t in turns]
        blocks.append({"start": start.isoformat() + "Z", "texts": texts})
    return {"sessions": blocks, "questions": [q["question"] for q in sample["qa"]]}


def retrieve(samples, binary):
    command = [str(binary.resolve())] if binary else [
        "cargo", "run", "--locked", "--release", "-p", "spectral",
        "--no-default-features", "--example", "evidence_replay"]
    stdin = "".join(json.dumps(payload(s)) + "\n" for s in samples)
    return subprocess.run(command, input=stdin, text=True, check=True,
                          stdout=subprocess.PIPE).stdout


def interleave(ranked, boundaries):
    """Two direct hits, then one anchor's immediate neighbors, alternating."""
    for i in range(0, len(ranked), 2):
        yield from ranked[i:i + 2]
        anchor = ranked[i // 2]
        for pos in (anchor - 1, anchor + 1):
            if 0 <= pos < len(boundaries) and boundaries[pos] == boundaries[anchor]:
                yield pos


def pack(order, costs):
    selected = []
    used = 0
    for i in order:
        if i not in selected and used + costs[i] <= MAX_BYTES:
            selected.append(i)
            used += costs[i]
            if len(selected) == MAX_TURNS:
                break
    return selected, used


def score_question(ranks, ids, boundaries, costs, gold, spans, key):
    arms = {}
    for name in ("bm25", "balanced"):
        order = ranks[name]
        if (len(order) > MAX_TURNS or len(set(order)) != len(order)
                or any(type(i) is not int or not 0 <= i < len(ids) for i in order)):
            raise ValueError(f"invalid {name} ranks for {key}")
        window = "dialogue" if name == "balanced" else "bm25_window"
        for label, candidates in ((name, order), (window, interleave(order, boundaries))):
            picked, size = pack(candidates, costs)
            if label == "dialogue" and picked != ranks["dialogue"]:
                raise ValueError(f"native dialogue output differs from reference for {key}")
            selected = [ids[i] for i in picked]
            arms[label] = {"selected": selected, "bytes": size,
                           "found": len(gold.intersection(selected))}
            if spans:
                arms[label]["spans_hit"] = sum(
                    bool(set(selected).intersection(span)) for span in spans)
    return arms


def score(samples, output):
    rows, skipped, probes = [], [], Counter()
    for ci, (sample, result) in enumerate(zip(samples, output, strict=True)):
        turns, boundaries, blocks = [], [], []
        for s, (_, group) in enumerate(sessions(sample)):
            first = len(turns)
            turns.extend(group)
            boundaries.extend([s] * len(group))
            blocks.extend(range(first, len(turns) - 4, 5))
        ids = [t["dia_id"] for t in turns]
        if len(set(ids)) != len(ids):
            raise ValueError(f"duplicate turn ID in conversation {ci}")
        costs = [len((t["speaker"] + ": " + t["text"].strip() + "\n").encode()) for t in turns]
        for start, (ordered, swapped) in zip(blocks, result["probes"], strict=True):
            probes["windows"] += 1
            if ordered is None:
                probes["abstained"] += 1
            elif ordered == list(range(start, start + 5)):
                probes["correct"] += 1
            else:
                probes["wrong"] += 1
            probes["swapped_claims"] += int(swapped is not None)

        dataset = "qmsum" if "turns" in sample else "locomo"
        for qi, (qa, ranks) in enumerate(zip(sample["qa"], result["ranks"], strict=True)):
            if qa["category"] not in CATEGORIES:
                continue
            key = f"{dataset}_{ci}_{qi}"
            gold = {str(x).strip() for x in qa.get("evidence", [])}
            if not gold or not gold.issubset(ids):
                skipped.append(key)
                continue
            spans = qa.get("spans", [])
            arms = score_question(ranks, ids, boundaries, costs, gold, spans, key)
            rows.append({"id": key, "conversation": ci, "category": CATEGORIES[qa["category"]],
                         "evidence": sorted(gold), "spans": len(spans), "arms": arms})
    return rows, skipped, {key: probes[key] for key in
                           ("windows", "correct", "wrong", "abstained", "swapped_claims")}


def summary(rows, name):
    total = sum(len(row["evidence"]) for row in rows)
    hits = [row["arms"][name]["found"] for row in rows]
    result = {
        "found": sum(hits), "required": total, "recall_pct": round(sum(hits) * 100 / total, 2),
        "complete": sum(n == len(row["evidence"]) for n, row in zip(hits, rows)),
        "zero": hits.count(0), "questions": len(rows),
        "mean_bytes": round(sum(r["arms"][name]["bytes"] for r in rows) / len(rows), 1),
        "mean_turns": round(sum(len(r["arms"][name]["selected"]) for r in rows) / len(rows), 1),
    }
    spans = sum(r["spans"] for r in rows)
    if spans:
        covered = [r["arms"][name]["spans_hit"] for r in rows]
        result.update(spans_hit=sum(covered), spans=spans,
                      span_recall_pct=round(100 * sum(covered) / spans, 2),
                      all_spans=sum(h == row["spans"] for h, row in zip(covered, rows)))
    return result


def compare(rows, left, right):
    # Resample entire conversations together. Treating 1,438 questions
    # about ten histories as independent would understate uncertainty.
    delta = [r["arms"][right]["found"] - r["arms"][left]["found"] for r in rows]
    by_conversation = {}
    for row, change in zip(rows, delta):
        counts = by_conversation.setdefault(row["conversation"], [0, 0])
        counts[0] += change
        counts[1] += len(row["evidence"])
    clusters = list(by_conversation.values())
    rng = random.Random(421)
    draws = []
    for _ in range(10_000):
        sample = rng.choices(clusters, k=len(clusters))
        draws.append(100 * sum(d for d, _ in sample) / sum(n for _, n in sample))
    draws.sort()
    return {
        "more": sum(d > 0 for d in delta), "same": delta.count(0),
        "less": sum(d < 0 for d in delta), "net_turns": sum(delta),
        "delta_pp": round(100 * sum(delta) / sum(n for _, n in clusters), 2),
        "cluster_bootstrap_95_pp": [round(draws[249], 2), round(draws[9749], 2)],
        "conversation_deltas": {str(c): d for c, (d, _) in by_conversation.items()},
    }


def serialize(rows):
    return "".join(json.dumps(r, sort_keys=True) + "\n" for r in rows).encode()


def report(samples, output):
    rows, skipped, probes = score(samples, output)
    meetings = "turns" in samples[0]
    groups = {"overall": rows}
    if not meetings:
        for cat in CATEGORIES.values():
            groups[cat] = [r for r in rows if r["category"] == cat]
    results = {label: {name: summary(group, name) for name in rows[0]["arms"]}
               for label, group in groups.items() if group}
    pairs = [("bm25", "balanced"), ("balanced", "dialogue"),
             ("bm25", "bm25_window"), ("bm25_window", "dialogue")]
    exclusions = Counter(str(q["category"]) for c in samples
                         for q in c["qa"] if q["category"] not in CATEGORIES)
    if meetings:
        exclusions["general"] = sum(c["general"] for c in samples)
    return {
        "source_sha256": QMSUM if meetings else LOCOMO,
        "rows_sha256": hashlib.sha256(serialize(rows)).hexdigest(),
        "turn_limit": MAX_TURNS, "byte_limit": MAX_BYTES,
        "conversations": len(samples),
        "turns": sum(len(ts) for c in samples for _, ts in sessions(c)),
        "questions": len(rows) + sum(exclusions.values()) + len(skipped),
        "excluded_categories": dict(exclusions), "unresolved_citations": skipped,
        "order": probes, "metrics": results,
        "pairwise": {a + "_to_" + b: compare(rows, a, b) for a, b in pairs},
    }, rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    reader = parser.add_mutually_exclusive_group()
    reader.add_argument("--binary", type=Path, help="prebuilt evidence_replay executable")
    reader.add_argument("--score-only", type=Path, help="rescore saved reader output without running Rust")
    parser.add_argument("--save-predictions", type=Path, help="save raw reader output with indices only")
    parser.add_argument("--rows", type=Path, help="write per-question source IDs and retrieval IDs")
    parser.add_argument("--check", type=Path, help="fail if the summary differs from this file")
    args = parser.parse_args()
    if args.score_only and args.save_predictions:
        parser.error("Use --save-predictions only for a new retrieval run.")
    paths = [p.resolve() for p in vars(args).values() if p]
    if len(paths) != len(set(paths)):
        parser.error("Use a separate path for each input and output.")
    samples = load(args.source)
    raw = args.score_only.read_text() if args.score_only else retrieve(samples, args.binary)
    output = [json.loads(line) for line in raw.splitlines()]
    result, rows = report(samples, output)
    if args.save_predictions:
        args.save_predictions.write_text(raw)
    if args.rows:
        args.rows.write_bytes(serialize(rows))
    print(json.dumps(result, indent=2, sort_keys=True))
    if args.check and result != json.loads(args.check.read_text()):
        sys.exit("Results differ from the reference. Inspect the per-question rows.")


if __name__ == "__main__":
    main()
