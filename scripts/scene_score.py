"""Grade the first-message reader and export predictions for Emory's best-answer evaluation."""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import random
import re
import statistics
import string

import calendar_answers as reader
from calendar_answers import require
import scene_answers as study
from scene_replay import SEED, DRAWS, FILES

MISS = {"uid": -1, "inner_left": -1, "inner_right": -1}
NO_SPAN = ("abstained", "unmatched", "unfinished")
DROP = str.maketrans("", "", string.punctuation.replace("_", ""))


def normalize(text):
    """FriendsQA split-context order matters for underscores and articles."""
    clean = re.sub(r"\b(?:a|an|the)\b", " ", text.lower().translate(DROP))
    return " ".join(clean.split()).replace("_", " ")


def score_span(answer, references):
    predicted = normalize(answer)
    tokens = Counter(predicted.split())
    exact, best = False, 0.0
    for reference in references:
        gold = normalize(reference["answer_text"])
        exact |= predicted == gold
        other = Counter(gold.split())
        common = (tokens & other).total()
        if common:
            best = max(best, 2.0 * common / (tokens.total() + other.total()))
    return exact, best


def project(source, uid, receipt):
    """Map UTF-8 bytes back to source tokens. References play no role here."""
    kind = receipt["kind"]
    if kind in NO_SPAN:
        require("span" not in receipt, "failed selection has a range")
        return MISS, None
    span = receipt["span"]
    start, end = span["start"], span["end"]
    require(type(start) is int and type(end) is int, "invalid offsets")
    label = " ".join(source["speakers"])
    # Emory's evaluator encodes only the first speaker's first two fields.
    speaker = "_".join(source["speakers"][0].split(" ")[:2])
    if kind == "speaker":
        require(start == 0 and end == len(label.encode()), "wrong speaker field")
        return {"uid": uid, "inner_left": 1, "inner_right": 1}, speaker
    require(kind == "statement", "unrecognized selection")
    text = source["utterance"]
    require(text == text.strip() and text.split() == text.split(" "), "unsupported token boundaries")
    offset = len((label + ": ").encode())
    raw = text.encode()
    start, end = start - offset, end - offset
    require(0 <= start < end <= len(raw)
            and (not start or raw[start - 1] == 32) and (end == len(raw) or raw[end] == 32)
            and raw[start] != 32 and raw[end - 1] != 32, "invalid statement boundaries")
    left = 2 + raw[:start].count(b" ")
    right = left + raw[start:end].count(b" ")
    answer = raw[start:end].decode()
    require(" ".join(text.split(" ")[left - 2:right - 1]) == answer, "projection changed text")
    return {"uid": uid, "inner_left": left, "inner_right": right}, answer


def grade(cases, data, receipts, split="tst"):
    used = set()
    rows, exports = [], {a: {} for a in cases[0]["first"]}
    expected = iter(cases)
    for ci, scene in enumerate(data["data"]):
        block, = scene["paragraphs"]
        for qi, qa in enumerate(block["qas"]):
            c = next(expected)
            require(c["id"] == f"{split}_{ci}_{qi}" and c["question"] == qa["question"], "wrong question")
            episode = scene["title"].rsplit("_", 1)[0]
            row = {"id": c["id"], "episode": episode, "arms": {}}
            for a, i in c["first"].items():
                if i is None:
                    key, prediction, answer, kind, tokens = None, MISS, None, "empty", 0
                else:
                    key = reader.fingerprint(study.request(c["question"], c["sources"][i]))
                    used.add(key)
                    item = receipts[key]
                    kind, tokens = item["kind"], item["tokens"]
                    prediction, answer = project(block["utterances:"][i], i, item)
                require(qa["id"] not in exports[a], "duplicate question")
                exports[a][qa["id"]] = prediction
                references = [ref for ref in qa["answers"] if i == ref["utterance_id"]]
                exact, f1, strict = False, 0.0, False
                if references and answer:
                    exact, f1 = score_span(answer, qa["answers"])
                    strict, _ = score_span(answer, references)
                row["arms"][a] = {"request": key, "first": i, "kind": kind,
                                  "hit": bool(references), "exact": exact, "f1": f1,
                                  "same_source_exact": strict, "tokens": tokens}
            rows.append(row)
    require(not list(expected) and used == receipts.keys(), "unaccounted questions or receipts")
    return rows, exports


def summarize(rows, arm):
    items = [r["arms"][arm] for r in rows]
    n = len(items)
    exact = sum(v["exact"] for v in items)
    return {"questions": n, "hit": sum(v["hit"] for v in items), "exact": exact,
            "exact_match": round(100 * exact / n, 8), "same_source_exact": sum(v["same_source_exact"] for v in items),
            "f1": round(100 * sum(v["f1"] for v in items) / n, 8),
            "mean_tokens": round(statistics.mean(v["tokens"] for v in items), 2),
            "responses": dict(Counter(v["kind"] for v in items))}


def paired(rows, control, treatment="local_idf"):
    groups = {}
    cells = {}
    wins = losses = same_prompt = 0
    for row in rows:
        old, new = (row["arms"][a] for a in (control, treatment))
        key = ("hit" if old["hit"] else "miss") + "_to_" + ("hit" if new["hit"] else "miss")
        cell = cells.setdefault(key, {"n": 0, "before": 0, "after": 0})
        cell["n"] += 1
        cell["before"] += old["exact"]
        cell["after"] += new["exact"]
        pair = groups.setdefault(row["episode"], [0, 0.0, 0])
        diff = int(new["exact"]) - int(old["exact"])
        wins += diff > 0
        losses += diff < 0
        same_prompt += old["request"] == new["request"] and old["request"] is not None
        pair[0] += diff
        pair[1] += new["f1"] - old["f1"]
        pair[2] += 1
    episodes = list(groups.values())
    rng = random.Random(SEED)
    samples = [[], []]
    for _ in range(DRAWS):
        batch = rng.choices(episodes, k=len(episodes))
        total = sum(e[2] for e in batch)
        for k, draws in enumerate(samples):
            draws.append(100 * sum(e[k] for e in batch) / total)
    result = {"wins": wins, "losses": losses, "ties": len(rows) - wins - losses,
              "shared_requests": same_prompt, "by_retrieval": cells,
              "exact_delta_by_episode": {k: v[0] for k, v in groups.items()}}
    for i, name in enumerate(("exact_match", "f1")):
        draws = sorted(samples[i])
        result[name] = {"difference_pp": round(100 * sum(e[i] for e in episodes) / len(rows), 5),
                        "episode_bootstrap_95_pp": [round(draws[j], 5) for j in (249, 9749)]}
    return result


def report(rows, receipts, exports):
    return {"questions": len(rows), "episodes": len({r["episode"] for r in rows}),
            "corpus_sha256": FILES["tst"], "digest": reader.DIGEST, "version": study.VERSION,
            "requests": len(receipts), "seed": SEED, "draws": DRAWS,
            "receipts_sha256": reader.fingerprint(receipts), "grades_sha256": reader.fingerprint(rows),
            "predictions_sha256": {a: reader.fingerprint(v) for a, v in exports.items()},
            "metrics": {a: summarize(rows, a) for a in study.ARMS},
            "to_local_idf": {a: paired(rows, a) for a in ("combined", "bm25", "bm25_local_idf", "content")},
            "bm25_to_bm25_local_idf": paired(rows, "bm25", "bm25_local_idf")}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("corpus", "archive", "positions", "output"):
        parser.add_argument("--" + arg, required=True, type=Path)
    parser.add_argument("--export", type=Path, help="new directory for grades and official-format predictions")
    args = parser.parse_args()
    paths = [p.resolve() for p in vars(args).values() if p]
    require(len(paths) == len(set(paths)), "path collision")
    cases = study.frozen(args.corpus, args.archive)
    receipts = reader.load_cache(args.positions)
    data = json.loads(reader.pinned(args.corpus, FILES["tst"]))
    rows, exports = grade(cases, data, receipts)
    summary = report(rows, receipts, exports)
    if args.export:
        args.export.mkdir(parents=True, exist_ok=False)
        (args.export / "grades.json").write_text(json.dumps(rows, sort_keys=True) + "\n")
        for arm, predictions in exports.items():
            (args.export / f"{arm}.json").write_text(json.dumps(predictions, sort_keys=True) + "\n")
    args.output.write_text(json.dumps(summary, sort_keys=True, indent=2) + "\n")
    for arm, m in summary["metrics"].items():
        print(arm, m["hit"], m["exact"], m["exact_match"], m["f1"], m["same_source_exact"])


if __name__ == "__main__":
    main()
