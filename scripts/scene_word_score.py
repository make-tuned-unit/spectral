"""Verify numbered attempts on failed extractions and keep earlier grades intact."""
from collections import Counter
import json
from pathlib import Path
import re
import subprocess

import calendar_answers as reader
from calendar_answers import require
import scene_answers as study
import scene_score as score
import scene_words as retry


def selection(source, prediction):
    try:
        choice = json.loads(prediction["reply"])
    except (TypeError, json.JSONDecodeError):
        choice = None
    if not (prediction["finish"] == "stop" and isinstance(choice, list) and len(choice) == 2
            and all(type(x) is int for x in choice)):
        return "invalid", None, None
    first, last = choice
    if choice == [-1, -1]:
        return "abstained", None, None
    if choice == [0, 0]:
        return "speaker", {"start": 0, "end": len(source["speaker"].encode())}, choice
    text = source["text"]
    words = list(re.finditer(r"\S+", text))
    if not 1 <= first <= last <= len(words):
        return "invalid", None, None
    offset = len((source["speaker"] + ": ").encode())
    return "statement", {
        "start": offset + len(text[:words[first-1].start()].encode()),
        "end": offset + len(text[:words[last-1].end()].encode())}, choice


def apply_choices(positions, mapping, predictions, binary=None):
    receipts, native, expected, status = positions.copy(), [], [], {}
    require({k for k, v in positions.items() if v["kind"] in retry.RETRY} == mapping.keys(),
            "only failed extractions can be retried")
    require({key for key, _ in mapping.values()} == predictions.keys(), "wrong retry requests")
    for old, (new, source) in mapping.items():
        pred = predictions[new]
        kind, span, choice = selection(source, pred)
        status[old] = kind
        receipt = {**positions[old], "tokens": positions[old]["tokens"] + pred["tokens"]}
        if span:
            receipt.update(kind=kind, span=span)
        receipts[old] = receipt
        if binary:
            # An invalid selection and an abstention have no legal boundary.
            first, last = choice or [0, 1]
            native.append({"content": source["speaker"] + ": " + source["text"],
                           "first": first, "last": last})
            numbered = " ".join(f"{i}:{w}" for i, w in enumerate(source["text"].split(), 1))
            expected.append({"numbered": numbered, "span": span})
    if binary:
        batch = "".join(json.dumps(p) + "\n" for p in native)
        run = subprocess.run([binary.resolve(), "--words"], input=batch, text=True,
                             stdout=subprocess.PIPE, check=True)
        require(list(map(json.loads, run.stdout.splitlines())) == expected, "native selection mismatch")
    return receipts, status


def report(previous, rows, status):
    results = {}
    for arm in study.ARMS:
        totals = Counter()
        for a, b in zip(previous, rows, strict=True):
            prior, after = a["arms"][arm], b["arms"][arm]
            require(a["id"] == b["id"] and prior["first"] == after["first"], "ranking changed")
            if prior["request"] not in status:
                require(prior == after, "untouched answer changed")
                continue
            require(prior["kind"] in retry.RETRY and not prior["exact"] and not prior["f1"],
                    "retry on a scored prediction")
            totals["requests"] += 1
            totals["prompt_tokens"] += after["tokens"] - prior["tokens"]
            totals[status[prior["request"]]] += 1
            if after["kind"] in ("speaker", "statement"):
                totals["selected"] += 1
                totals["unlisted"] += not after["hit"]
                totals["exact_added"] += after["exact"]
        results[arm] = dict(totals)
    return results


def main():
    parser = study.arguments(__doc__)
    for name in ("positions", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--export", type=Path)
    args = parser.parse_args()
    paths = [p.resolve() for p in vars(args).values() if p]
    require(len(paths) == len(set(paths)), "path collision")
    reader.pinned(args.positions, retry.PIN)
    positions = reader.load_cache(args.positions)
    cases = study.frozen(args.corpus, args.archive)
    _, mapping = retry.prepare(cases, positions)
    predictions = reader.load_cache(args.predictions)
    receipts, status = apply_choices(positions, mapping, predictions, args.binary)
    data = json.loads(reader.pinned(args.corpus, score.FILES["tst"]))
    previous, _ = score.grade(cases, data, positions)
    rows, exports = score.grade(cases, data, receipts)
    summary = score.report(rows, receipts, exports)
    summary["extra"] = report(previous, rows, status)
    summary["retry_requests"] = len(predictions)
    summary["retry_sha256"] = reader.fingerprint(predictions)
    if args.export:
        args.export.mkdir(parents=True, exist_ok=False)
        for arm, values in {**exports, "grades": rows}.items():
            (args.export / f"{arm}.json").write_text(json.dumps(values, sort_keys=True) + "\n")
    args.output.write_text(json.dumps(summary, sort_keys=True, indent=2) + "\n")
    for arm, m in summary["metrics"].items():
        print(arm, m["exact"], m["exact_match"], m["f1"], m["same_source_exact"], summary["extra"][arm])


if __name__ == "__main__":
    main()
