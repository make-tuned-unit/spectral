#!/usr/bin/env python3
"""Prepare LongMemEval inputs or audit completed blind Harmony QA reports offline."""

import argparse
import csv
import hashlib
import json
import re
from collections import Counter, defaultdict
from pathlib import Path


def questions(path):
    """Stream the cleaned JSON array without loading the entire M split into RAM."""
    decoder = json.JSONDecoder()
    with path.open(encoding="utf-8") as source:
        buf = source.read(1)
        if buf != "[":
            raise ValueError("expected a LongMemEval JSON array")
        buf = ""
        first = True
        while True:
            if not buf.strip():
                buf = source.read(1 << 20)
            buf = buf.lstrip()
            if buf.startswith("]"):
                if buf[1:].strip() or source.read().strip():
                    raise ValueError("trailing data after dataset")
                return
            if not first:
                if not buf.startswith(","):
                    raise ValueError("missing dataset separator")
                buf = buf[1:]
            first = False
            while True:
                try:
                    row, end = decoder.raw_decode(buf.lstrip())
                    buf = buf.lstrip()[end:]
                    break
                except json.JSONDecodeError:
                    chunk = source.read(4 << 20)
                    if not chunk:
                        raise
                    buf += chunk
            yield row


def selected(path, stride):
    seen = set()
    for i, q in enumerate(questions(path)):
        if q["question_id"] in seen:
            raise ValueError("duplicate question in dataset")
        seen.add(q["question_id"])
        if i % stride == 0:
            yield q
    if len(seen) != 500:
        raise ValueError(f"expected the complete 500-question dataset, got {len(seen)}")


def load_reports(paths):
    rows = {}
    identity = None
    fingerprints = []
    for path in paths:
        report = json.loads(path.read_text())
        current = (report["actor_name"], report["judge_name"], report["judge_rubric_fingerprint"])
        if not all(current) or (identity and current != identity):
            raise ValueError(f"{path}: inconsistent model or judge rubric")
        identity = current
        if report["run_status"] != "completed" or report["retrieval_path"] != "harmony":
            raise ValueError(f"{path}: incomplete or wrong retrieval path")
        if not report["config_fingerprint"] or report["config_fingerprint"] in fingerprints:
            raise ValueError(f"{path}: missing or repeated shard fingerprint")
        fingerprints.append(report["config_fingerprint"])
        if (not report["results"] or report["total_questions"] != len(report["results"])
                or report["correct"] != sum(r["correct"] for r in report["results"])):
            raise ValueError(f"{path}: inconsistent report totals")
        for row in report["results"]:
            key = row["question_id"]
            if key in rows or row["outcome_class"] != "ok":
                raise ValueError(f"{key}: duplicate or ungraded question")
            rows[key] = row
    return rows, identity, sorted(fingerprints)


def check_row(q, row):
    qid = q["question_id"]
    truth = q["answer"] if isinstance(q["answer"], str) else json.dumps(q["answer"])
    if (row["category"], row["question"], row["question_date"], row["ground_truth"]) != (
            q["question_type"], q["question"], q["question_date"], truth):
        raise ValueError(f"{qid}: report does not match dataset")
    context = row["actor_context"]
    headers = re.findall(r"^--- Session (.*)$", context, re.MULTILINE)
    if not headers or any(not re.fullmatch(r"s\d{5} \(.*\) ---", h) for h in headers):
        raise ValueError(f"{qid}: missing or unblinded session header")
    usage = row["efficiency"]
    if usage["expansion_input_tokens"] != 0 or usage["expansion_output_tokens"] != 0:
        raise ValueError(f"{qid}: query expansion was used")
    keys = row["retrieved_memory_keys"]
    if not 0 < len(keys) <= 40:
        raise ValueError(f"{qid}: unexpected retrieval count")
    sessions = q["haystack_session_ids"]
    if len(sessions) != len(q["haystack_sessions"]):
        raise ValueError(f"{qid}: invalid session count")
    available = set()
    gold = {}
    counts = Counter(sessions)
    for sid, turns in zip(sessions, q["haystack_sessions"]):
        for i, turn in enumerate(turns):
            key = f"{sid}:turn:{i}:{turn['role']}"
            available.add(key)
            if turn.get("has_answer"):
                if counts[sid] != 1:
                    raise ValueError(f"{qid}: ambiguous evidence ID")
                gold[key] = turn["content"].strip()
    if not set(keys) <= available:
        raise ValueError(f"{qid}: unknown retrieved key")
    hits = gold.keys() & set(keys)
    verbatim = sum(bool(gold[k]) and gold[k] in context for k in hits)
    return len(hits), len(gold), verbatim


def audit(dataset, stride, paths, predictions=None, scores=None):
    rows, identity, fingerprints = load_reports(paths)
    groups = defaultdict(lambda: {"correct": 0, "questions": 0})
    evidence = Counter()
    usage = Counter()
    hypotheses = []
    score_rows = []
    for q in selected(dataset, stride):
        qid = q["question_id"]
        if qid not in rows:
            raise ValueError(f"{qid}: missing question")
        row = rows.pop(qid)
        hits, total, verbatim = check_row(q, row)
        abstain = qid.endswith("_abs")
        counts = (None, None, None) if abstain else (total, hits, verbatim)
        score_rows.append((qid, row["category"], int(row["correct"]), *counts))
        for group in ("overall", row["category"], "abstention" if abstain else "answerable"):
            groups[group]["correct"] += row["correct"]
            groups[group]["questions"] += 1
        if not abstain:
            if not total:
                raise ValueError(f"{qid}: no evidence labels for answerable question")
            evidence["turns"] += total
            evidence["retrieved"] += hits
            evidence["verbatim"] += verbatim
            coverage = "all" if hits == total else ("partial" if hits else "none")
            evidence[coverage] += 1
            evidence[f"errors_{coverage}"] += int(not row["correct"])
        metrics = row["efficiency"]
        for name in ("actor_input_tokens", "actor_output_tokens", "judge_input_tokens",
                     "judge_output_tokens", "estimated_cost_usd", "judge_cost_usd"):
            usage[name] += metrics[name]
        usage["retries"] += row["retry_count"]
        hypotheses.append(json.dumps({"question_id": qid, "hypothesis": row["predicted"]}))
    if rows:
        raise ValueError(f"{len(rows)} unexpected questions")
    output = ("\n".join(hypotheses) + "\n").encode()
    if predictions:
        predictions.write_bytes(output)
    if scores:
        with scores.open("w", newline="", encoding="utf-8") as f:
            writer = csv.writer(f, lineterminator="\n")
            writer.writerow(["question_id", "category", "correct", "evidence", "retrieved", "verbatim"])
            writer.writerows(score_rows)
    return {
        "stride": stride, "actor": identity[0], "judge": identity[1],
        "judge_rubric_fingerprint": identity[2], "shard_fingerprints": fingerprints,
        "hypotheses_sha256": hashlib.sha256(output).hexdigest(),
        "scores": dict(groups), "answerable_evidence": dict(evidence),
        "usage": {k: round(v, 6) for k, v in usage.items()},
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dataset", type=Path, help="Original cleaned 500-question JSON")
    parser.add_argument("--stride", type=int, choices=[1, 5], default=1)
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--prepare", type=Path, help="Write selected rows for the Rust harness")
    action.add_argument("--reports", nargs="+", type=Path, help="One or more completed reports")
    parser.add_argument("--predictions", type=Path, help="Write local hypotheses for regrading")
    parser.add_argument("--scores", type=Path, help="Write per-question scores without text")
    args = parser.parse_args()
    if args.prepare:
        if args.predictions or args.scores:
            parser.error("--predictions and --scores require --reports")
        with args.prepare.open("x") as out:
            out.write("[\n")
            for i, q in enumerate(selected(args.dataset, args.stride)):
                if i:
                    out.write(",\n")
                json.dump(q, out, ensure_ascii=False)
            out.write("\n]\n")
    else:
        summary = audit(args.dataset, args.stride, args.reports, args.predictions, args.scores)
        print(json.dumps(summary, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
