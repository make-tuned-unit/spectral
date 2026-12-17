"""Score one fixed pair per temporal question. No model or network is used here."""
from collections import Counter
from datetime import date
import hashlib
import json
import math
from pathlib import Path
import random
import re
import statistics

import calendar_answers as reader


MONTHS = "january february march april may june july august september october november december".split()
ABBREVIATIONS = {name[:3]: name for name in MONTHS}
ABBREVIATIONS["sept"] = "september"
DRAWS = 10_000
SEED = 77


def normalize(value):
    """Exact tokens with a common spelling for calendar formats of equal precision."""
    s = str(value).strip().casefold()
    iso = re.fullmatch(r"(\d{4})[-/](\d{1,2})[-/](\d{1,2})[.]?", s)
    if iso:
        try:
            return date(*map(int, iso.groups())).isoformat()
        except ValueError:
            pass
    s = re.sub(r"\b([0-9]{1,2})(?:st|nd|rd|th)\b", r"\1", s)
    words = [ABBREVIATIONS.get(x, x) for x in re.findall(r"\w+", s)]
    if len(words) in (2, 3) and words[0] in MONTHS and words[1].isdigit() and len(words[1]) <= 2:
        words[0], words[1] = words[1], words[0]
    if len(words) in (2, 3) and words[0].isdigit() and len(words[0]) <= 2 and words[1] in MONTHS:
        words[0] = str(int(words[0]))
        if len(words) == 3 and re.fullmatch(r"\d{4}", words[2]):
            try:
                return date(int(words[2]), MONTHS.index(words[1]) + 1, int(words[0])).isoformat()
            except ValueError:
                pass
    return " ".join(words)


def source_lines(case):
    """Independently reconstruct the baseline from dates and the frozen source order."""
    for number, source in enumerate(case["sources"], 1):
        day = date.fromisoformat(source["date"])
        label = f"{day.day} {MONTHS[day.month - 1].title()} {day.year}"
        yield f"[{number}] {label} | {' '.join(source['text'].split())}"


def annotations(samples, contexts):
    """Keep only the added suffixes. No source text is needed in the archive."""
    notes = {}
    for case, pair in zip(samples, contexts, strict=True):
        lines = list(source_lines(case))
        reader.require(pair["dated"] == "\n".join(lines), "dated sources differ from order or text")
        suffixes = []
        for base, current in zip(lines, pair["calendar"].splitlines(), strict=True):
            reader.require(current.startswith(base), "calendar renderer changed a source")
            suffix = current[len(base):]
            reader.require(not suffix or re.fullmatch(r" \[Calendar: [^\[\]\n]+\]", suffix),
                           "unexpected annotation")
            suffixes.append(suffix)
        notes[case["id"]] = suffixes
    return notes


def from_annotations(samples, notes):
    reader.require(set(notes) == {c["id"] for c in samples}, "annotation set mismatch")
    contexts = []
    for case in samples:
        lines = list(source_lines(case))
        combined = [text + suffix for text, suffix in zip(lines, notes[case["id"]], strict=True)]
        contexts.append({"dated": "\n".join(lines), "calendar": "\n".join(combined)})
    reader.require(annotations(samples, contexts) == notes, "invalid suffixes")
    return contexts


def parse_reply(prediction):
    """Only complete replies matching the reader schema can be checked."""
    try:
        obj = json.loads(prediction["reply"])
    except (json.JSONDecodeError, TypeError):
        obj = None
    valid = (prediction["finish"] == "stop" and isinstance(obj, dict)
             and set(obj) == {"answer", "source"} and isinstance(obj["answer"], str)
             and type(obj["source"]) is int)
    return obj if valid else None


def grade(prediction, answer, evidence, ids):
    obj = parse_reply(prediction)
    valid = obj is not None
    text = normalize(obj["answer"]) if valid else ""
    number = obj["source"] if valid else 0
    cited = 1 <= number <= len(ids) and ids[number - 1] in evidence
    unknown = text == "unknown"
    correct = bool(text) and not unknown and text == normalize(answer)
    return {"cited_exact": correct and cited, "exact": correct, "citation": cited,
            "invalid": not valid, "unknown": unknown, "out_of_range": not 0 <= number <= len(ids),
            "source": number, "tokens": prediction["tokens"]}


def mcnemar(wins, losses):
    discordant = wins + losses
    tail = sum(math.comb(discordant, k) for k in range(min(wins, losses) + 1))
    return min(1.0, 2 * tail / 2**discordant)


def comparison(rows, key, draws=0, arms=reader.ARMS):
    control, treatment = arms
    groups = {}
    counts = Counter()
    for row in rows:
        a, b = (int(row[arm][key]) for arm in arms)
        counts[control] += a
        counts[treatment] += b
        counts["wins" if b > a else "losses" if b < a else "ties"] += 1
        diff, size = groups.get(row["conversation"], (0, 0))
        groups[row["conversation"]] = (diff + b - a, size + 1)
    result = {k: counts[k] for k in (control, treatment, "wins", "ties", "losses")}
    result["n"] = len(rows)
    if rows:
        result["difference_pp"] = round(100 * (counts[treatment] - counts[control]) / len(rows), 5)
    if draws and groups:
        rng = random.Random(SEED)
        units = list(groups.values())
        values = []
        for _ in range(draws):
            diff = total = 0
            for delta, size in rng.choices(units, k=len(units)):
                diff += delta
                total += size
            values.append(100 * diff / total)
        values.sort()
        result["conversation_bootstrap_95_pp"] = [round(values[i], 5)
                                                   for i in (draws // 40, -1 - draws // 40)]
        result["mcnemar_two_sided"] = round(mcnemar(counts["wins"], counts["losses"]), 10)
    return result


def score(samples, contexts, data, predictions):
    rows = []
    used = set()
    for case, pair in zip(samples, contexts, strict=True):
        _, ci, qi = case["id"].split("_")
        qa = data[int(ci)]["qa"][int(qi)]
        evidence = {str(x).strip() for x in qa["evidence"]}
        row = {"id": case["id"], "conversation": case["conversation"],
               "covered": bool(evidence.intersection(case["ids"])),
               "changed": pair["dated"] != pair["calendar"]}
        for arm in reader.ARMS:
            key = reader.fingerprint(reader.request(case["question"], pair[arm]))
            reader.require(key in predictions, f"missing prediction for {case['id']} {arm}")
            used.add(key)
            result = grade(predictions[key], qa["answer"], evidence, case["ids"])
            result["bytes"] = len(pair[arm].encode())
            result["request"] = key
            row[arm] = result
        if not row["changed"]:
            reader.require(row["dated"] == row["calendar"], "identical prompts diverged")
        rows.append(row)
    reader.require(used == set(predictions), "extra predictions in input")
    return rows


def report(rows):
    primary = "cited_exact"
    changed = [r for r in rows if r["changed"]]
    result = {"model": reader.MODEL, "model_digest": reader.DIGEST, "seed": SEED,
              "corpus_sha256": reader.CORPUS, "rows_sha256": reader.ROWS,
              "source_limit": 6, "bootstrap_draws": DRAWS, "questions": len(rows),
              "any_support_retrieved": sum(r["covered"] for r in rows),
              "unique_prompts": len({r[a]["request"] for r in rows for a in reader.ARMS}),
              "changed_prompts": len(changed),
              "primary": comparison(rows, primary, DRAWS),
              "changed_only": comparison(changed, primary),
              "answer_only": comparison(rows, "exact"),
              "citation_only": comparison(rows, "citation"),
              "conversations": {str(i): comparison([r for r in rows if r["conversation"] == i],
                                                   primary)
                                for i in sorted({r["conversation"] for r in rows})}}
    result["arms"] = {}
    for arm in reader.ARMS:
        stats = {k: sum(row[arm][k] for row in rows) for k in ("invalid", "unknown", "out_of_range")}
        for k in ("tokens", "bytes"):
            stats["mean_" + k] = round(statistics.mean(row[arm][k] for row in rows), 4)
        result["arms"][arm] = stats
    for label, win in (("gained", True), ("lost", False)):
        result[label] = [r["id"] for r in rows if r["dated"][primary] != r["calendar"][primary]
                         and r["calendar"][primary] == win]
    return result


def main():
    parser = reader.arguments(scoring=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--save-annotations", type=Path, help="save only the added suffixes")
    parser.add_argument("--details", type=Path, help="per-question flags and request hashes")
    args = parser.parse_args()
    samples = reader.cases(args.corpus, args.rows)
    predictions = reader.load_cache(args.predictions)
    contexts = (reader.render(samples, args.renderer) if args.renderer else
                from_annotations(samples, json.loads(args.annotations.read_bytes())))
    notes = annotations(samples, contexts)
    if args.save_annotations:
        args.save_annotations.write_text(json.dumps(notes, sort_keys=True) + "\n")
    rows = score(samples, contexts,
                 json.loads(reader.pinned(args.corpus, reader.CORPUS)), predictions)
    result = report(rows)
    result["predictions_sha256"] = hashlib.sha256(args.predictions.read_bytes()).hexdigest()
    args.output.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
    if args.details:
        args.details.write_text("".join(json.dumps(r, sort_keys=True) + "\n" for r in rows))
    print(result["primary"])


if __name__ == "__main__":
    main()
