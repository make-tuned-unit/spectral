"""Audit developer replays after prediction, without emitting source text or argument values."""
import argparse
from collections import Counter
import json
from pathlib import Path
import re

from prepare import opaque, read_lines, sha, verify
from score import (ActionHistory, check, clusters, merge, messages, paired, source_metrics,
                   verify_files)

DETAIL = "harmony_details_minilm_user_distinct"
LINKED = "harmony_ex100_aligned_bm25f_clar_fu_u1_minilm_user_distinct"
WORKFLOW = "workflow_labeled"


def literal(value, text):
    """Exact, case-sensitive scalar copy. Never split a decimal or signed number."""
    if type(value) not in (str, int, float) or not str(value).strip():
        return False
    token = re.escape(str(value))
    return re.search(r"(?<!\w)(?<![+\-])(?<!\d\.)" + token + r"(?!\w)(?!\.\d)", text) is not None


def explicit_counts(call, query, sources, deliveries):
    """Count only a literal in a labeled user turn returned by that reader."""
    counts = Counter()
    for field, info in call["grounding_info"].items():
        if info["type"] != "explicit":
            continue
        counts["explicit"] += 1
        value = call["arguments"].get(field)
        if type(value) not in (str, float, int) or not str(value).strip():
            counts["unsupported_or_missing"] += 1
            continue
        if literal(value, query):
            counts["in_query"] += 1
            continue
        keys = {key for key, text in sources.items() if literal(value, text)}
        if not keys:
            counts["no_literal_in_labeled_user_turn"] += 1
            continue
        counts["copyable"] += 1
        for name, selected in deliveries.items():
            counts[name] += int(not keys.isdisjoint(selected))
    return counts


def action_errors(queries, labels, answers):
    totals = Counter()
    confusions = Counter()
    for key, label in labels.items():
        target = label["expected"]
        proposed = answers[key][WORKFLOW]
        other = answers[key]["logistic"]
        previous = [value for kind, value in queries[key]["events"] if kind == "action"]
        bucket = "repeat" if target in previous else "new"
        totals[bucket] += 1
        if proposed[:1] == [target]:
            totals[bucket + "_correct"] += 1
        else:
            totals["missed"] += 1
            totals["also_missed_by_logistic"] += int(other[:1] != [target])
            totals["available_at_2_or_3"] += int(target in proposed[1:3])
            confusions[(proposed[0] if proposed else "(none)", target)] += 1
    return {"decisions": totals, "common_errors": [
        dict(predicted=a, expected=b, count=n) for (a, b), n in confusions.most_common(10)]}


def exchange_order(stage):
    """Move the best exchange already in the delivery to the front."""
    packed = stage["packed"]
    for key, *_ in stage["exchange"]:
        if key in packed:
            return [key] + [k for k in packed if k != key]
    return packed


def fusion_errors(trace, answers, gold):
    """Describe overlapping evidence and replay a single change of order."""
    counts = Counter()
    seen = set()
    for row in read_lines(trace):
        key = row["key"]
        check(key in gold and key not in seen, "unknown or repeated query in trace")
        seen.add(key)
        stage = row["methods"][LINKED]
        before = answers[key][LINKED]
        check(stage["packed"] == before, "trace differs from delivered predictions")
        after = exchange_order(stage)
        check(sorted(before) == sorted(after), "order probe changed the evidence")
        target = {k for r in gold[key]["references"] for k in r["verbatim"]}
        counts["changed_first"] += before[:1] != after[:1]
        old_hit = not target.isdisjoint(before[:1])
        new_hit = not target.isdisjoint(after[:1])
        counts["original_first_correct"] += old_hit
        counts["exchange_first_correct"] += new_hit
        counts["wins"] += new_hit and not old_hit
        counts["losses"] += old_hit and not new_hit
        # Count each delivered user message once per question. Several layers
        # may support the same source. A positive contribution is not causation.
        fusion = {hit["key"]: hit for hit in stage["fusion"]}
        for k in target.intersection(before):
            counts["labeled_deliveries"] += 1
            hit = fusion[k]
            for channel in ("exchange", "spec", "constellation", "acr", "concept", "ambient"):
                counts["positive_" + channel] += hit[channel] > 0
    check(seen == gold.keys(), "incomplete trace")
    return {"trace_sha256": sha(trace), **counts}


def analyze(data, predictions, corpora, traces=None):
    spec, queries, gold = verify_files(data)
    check(spec["split"] == "dev", "diagnostic requires development data")
    task = spec["dataset"]
    answers, supports = merge([predictions], gold.keys())
    history = read_lines(data / "inputs" / "history.jsonl")
    provenance = {"predictions_sha256": sha(predictions), "manifest_sha256": sha(data / "manifest.json")}
    if task == "abcd":
        bank = ActionHistory(history)
        for k in gold:
            bank.verify(queries[k], answers[k][WORKFLOW], supports[k][WORKFLOW], latest=True)
        return {**provenance, **action_errors(queries, gold, answers)}
    check(task in ("mem2act", "operations"), "wrong dataset")
    control = ("hint" if task == "operations" else "joined") + "_bm25_blend_user_distinct"
    rows = list(history)
    bank = messages(rows)
    users = {r["key"]: r["text"].removeprefix("User: ") for r in rows if r["role"] == "user"}
    source = verify(corpora, "mem2act-full-qa.jsonl")
    # Require an unambiguous match on both request and reference IDs.
    tasks = {}
    wanted = {q["text"] for q in queries.values()}
    for item in read_lines(source):
        if item["query"] in wanted:
            label = (item["query"], tuple(opaque("source", r["source_id"])
                                          for r in item["evolution_chain"]))
            check(label not in tasks, "ambiguous metadata")
            tasks[label] = item["tool_call"]
    metrics = {m: [] for m in (DETAIL, LINKED, control)}
    fields = Counter()
    for key, g in gold.items():
        text = queries[key]["text"]
        call = tasks[text, tuple(r["source"] for r in g["references"])]
        turns = {k: users[k] for r in g["references"] for k in r["verbatim"] if k in users}
        for m in metrics:
            metrics[m].append(source_metrics(m, answers[key][m], g, bank)["primary"])
        fields.update(explicit_counts(call, text, turns, {m: answers[key][m] for m in metrics}))
    if traces is not None:
        provenance["fusion"] = fusion_errors(traces / f"{task}.trace", answers, gold)
    return {**provenance, "control": control, "fields": fields,
            "linked_minus_other": paired(LINKED, metrics, clusters(task, gold), 10000, 20261220)}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("data", type=Path, help="directory containing the three *-dev inputs")
    parser.add_argument("predictions", type=Path, help="directory of <task>.jsonl replay outputs")
    parser.add_argument("corpora", type=Path)
    parser.add_argument("--traces", type=Path, help="directory of <task>.trace files")
    args = parser.parse_args()
    print(json.dumps({task: analyze(args.data / f"{task}-dev", args.predictions / f"{task}.jsonl",
                                    args.corpora, args.traces)
                      for task in ("mem2act", "operations", "abcd")}, sort_keys=True, indent=2))
