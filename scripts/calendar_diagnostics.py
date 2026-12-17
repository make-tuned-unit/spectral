"""Post-run checks on the archived LoCoMo pairs. Never used in generation."""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
from zipfile import ZipFile

import calendar_answers as reader


def diagnose(corpus, docs):
    data = json.loads(reader.pinned(corpus, reader.CORPUS))
    scores = json.loads((docs / "calendar-answer-results.json").read_bytes())
    with ZipFile(docs / "assets/calendar-answers.zip") as archive:
        rows = archive.read("locomo-rows.jsonl")
        reader.require(hashlib.sha256(rows).hexdigest() == reader.ROWS, "changed retrieval")
        replies = archive.read("predictions.jsonl")
        reader.require(hashlib.sha256(replies).hexdigest() == scores["predictions_sha256"],
                       "changed predictions")
        pairs = list(map(json.loads, archive.read("details.jsonl").splitlines()))
        notes = json.loads(archive.read("annotations.json"))
    predictions = {p["request"]: p for p in map(json.loads, replies.splitlines())}
    temporal = [r for r in map(json.loads, rows.splitlines()) if r["category"] == "temporal"]
    literal = Counter()
    coverage = Counter()
    failures = Counter()
    same_source = hinted_source = 0
    for case, pair in zip(temporal, pairs, strict=True):
        reader.require(case["id"] == pair["id"], "misaligned pair")
        _, ci, qi = case["id"].split("_")
        label = data[int(ci)]["qa"][int(qi)]
        evidence = set(label["evidence"])
        order = case["arms"]["balanced"]["selected"]
        for limit in (6, 12, "all"):
            visible = order if limit == "all" else order[:limit]
            coverage[str(limit)] += bool(evidence.intersection(visible))
        # Deliberately bypass the calendar scorer and all normalization.
        for arm in ("dated", "calendar"):
            pred = predictions[pair[arm]["request"]]
            reader.require(pred["finish"] == "stop", "unfinished archived reply")
            reply = json.loads(pred["reply"])
            number = reply["source"]
            hit = 1 <= number <= 6 and order[number - 1] in evidence
            reader.require(hit == pair[arm]["citation"], "citation mismatch")
            literal[arm] += hit and reply["answer"] == str(label["answer"])
        a, b = pair["dated"], pair["calendar"]
        if b["cited_exact"] and not a["cited_exact"]:
            same_source += a["source"] == b["source"]
            hinted_source += bool(notes[case["id"]][b["source"] - 1])
        if not evidence.intersection(order[:6]):
            failures["no_annotated_source"] += 1
        elif not b["cited_exact"]:
            failures["citation_only" if b["citation"] else
                     "answer_only" if b["exact"] else "neither"] += 1
    reader.require(len(pairs) == 320, "incomplete pairs")
    return {"questions": len(pairs), "literal_answer_and_citation": dict(literal),
            "balanced_coverage": dict(coverage), "calendar_misses": dict(failures),
            "wins_citing_same_number": same_source, "wins_citing_hinted_source": hinted_source}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--corpus", type=Path, required=True)
    args = parser.parse_args()
    print(json.dumps(diagnose(args.corpus, Path(__file__).resolve().parents[1] / "docs"),
                     indent=2, sort_keys=True))
