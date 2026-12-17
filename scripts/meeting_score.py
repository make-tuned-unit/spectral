"""Score passage membership after live and independently reconstructed orders agree."""
import argparse
import hashlib
import json
from pathlib import Path
import random

from calendar_answers import require
import evidence_replay as evidence
import meeting_inputs as inputs

RANKS = {"val": "bcf669a836e42436d1afb3ad3b38998957bade95e82068dd8e97345ad9fb290e",
         "tst": "e252d59cc3ac7d0a7b8e1df7adfadb9085ec2922b11d411c8683dbf240e5155b"}
MODELS = {"individual": "28ad306c1be5280f97f3247fe7bf439d897899fe02fe590a409c006e59b9e74c",
          "literal": "b79862ee76c44dec9bb03c2bb5960cbada4c83bc4a3f61cc6f79146eb67d8357",
          "neighborhood": "b8e7b8f7d251abd5ecbd86ff948472190dbe62e38ed19b7e89b68ae5d0deaf5c"}
ARMS = ("balanced", "dialogue", "bm25", "bm25_window", "individual",
        "literal", "ranked", "bm25_neighborhood", "neighborhood", "capped")
PAIRS = (("dialogue", "neighborhood"), ("balanced", "neighborhood"),
         ("dialogue", "capped"), ("individual", "neighborhood"),
         ("literal", "neighborhood"), ("bm25_neighborhood", "neighborhood"),
         ("bm25_window", "neighborhood"), ("dialogue", "ranked"), ("ranked", "neighborhood"))


def limit_at_cost(order, costs, limit, budget):
    picked = []
    for i in order:
        if len(picked) >= limit:
            break
        if costs[i] <= budget:
            picked.append(i)
            budget -= costs[i]
    return picked


def selection(choices, anchors, costs):
    require(len(choices) <= 40, "turn budget exceeded")
    order = []
    for i, via in choices:
        require(type(i) is int and 0 <= i < len(costs) and i not in order, "invalid or repeated source")
        # Each record comes from the closest eligible anchor. Ties go to earlier retrieval rank.
        nearest = min(anchors, key=lambda a: abs(i - a))
        require(abs(i - nearest) <= 8 and ((i == nearest and via is None) or
                (i != nearest and type(via) is int and via == nearest)), "invalid provenance")
        order.append(i)
    require(sum(costs[i] for i in order) <= 6000, "byte budget exceeded")
    return order


def controls(r, costs):
    out = {}
    for key in ("balanced", "bm25"):
        source = r[key]
        require(len(source) <= 40 and len(set(source)) == len(source) and
                all(type(i) is int and 0 <= i < len(costs) for i in source), "bad rankings")
        out[key] = evidence.pack(source, costs)[0]
        arm = "dialogue" if key == "balanced" else "bm25_window"
        out[arm] = evidence.pack(evidence.interleave(source, [0] * len(costs)), costs)[0]
    require(out["dialogue"] == r["dialogue"], "original retrieval changed")
    return out


def grade(split, meetings, ranks, predictions, live):
    require(split in RANKS, "cannot grade the training file")
    for ci, (meeting, base, batch, actual) in enumerate(zip(meetings, ranks, predictions, live, strict=True)):
        costs = [len(text.encode()) + 1 for text in inputs.live(meeting)["texts"]]
        queries = meeting["specific_query_list"]
        for qi, (q, r, choices, observed) in enumerate(zip(queries, base, batch, actual, strict=True)):
            orders = controls(r, costs)
            require(set(choices) == set(ARMS[4:-1]) and choices["neighborhood"] == observed,
                    "live selection differs")
            for k, outputs in choices.items():
                orders[k] = selection(outputs, r["bm25" if k == "bm25_neighborhood" else "balanced"], costs)
            spans = [[int(a), int(b)] for a, b in q["relevant_text_span"]]
            require(spans and all(0 <= a <= b < len(costs) for a, b in spans), "bad annotation")
            yield {"id": f"{split}_{ci}_{qi}", "conversation": ci, "spans": spans,
                   "costs": {str(i): costs[i] for seq in orders.values() for i in seq}, "orders": orders}


def measure(row, limit):
    spans = [set(range(a, b + 1)) for a, b in row["spans"]]
    gold = set.union(*spans)
    costs = {int(k): v for k, v in row["costs"].items()}
    orders = {name: ids[:limit] for name, ids in row["orders"].items()}
    prev = orders["dialogue"]
    orders["capped"] = limit_at_cost(orders["neighborhood"], costs, len(prev), sum(costs[k] for k in prev))
    arms = {}
    for name, ids in orders.items():
        require(len(set(ids)) == len(ids) <= limit, "duplicate position")
        selected = set(ids)
        arms[name] = {"selected": ids, "bytes": sum(costs[k] for k in ids),
                      "found": len(selected & gold), "first": int(bool(ids) and ids[0] in gold),
                      "spans_hit": sum(bool(s & selected) for s in spans)}
    return {"conversation": row["conversation"], "arms": arms, "evidence": gold, "spans": len(spans)}


def paired(rows, old, new):
    by_meeting = {}
    better = worse = 0
    for row in rows:
        a, b = (row["arms"][k] for k in (old, new))
        delta = b["found"] - a["found"]
        better += delta > 0
        worse += delta < 0
        c = by_meeting.setdefault(str(row["conversation"]), [0, 0, 0, 0])
        c[0] += delta
        c[1] += len(row["evidence"])
        c[2] += b["spans_hit"] - a["spans_hit"]
        c[3] += row["spans"]
    clusters = list(by_meeting.values())
    rng = random.Random(421)
    draws = [[], []]
    for _ in range(10000):
        sample = rng.choices(clusters, k=len(clusters))
        sums = list(map(sum, zip(*sample)))
        draws[0].append(100 * sums[0] / sums[1])
        draws[1].append(100 * sums[2] / sums[3])
    out = {"better": better, "worse": worse, "equal": len(rows) - better - worse, "meetings": by_meeting}
    for key, i, values in (("coverage", 0, draws[0]), ("reach", 2, draws[1])):
        values.sort()
        total = sum(v[i] for v in clusters)
        out[key] = {"net": total, "difference_pp": round(100 * total / sum(v[i+1] for v in clusters), 3),
                    "interval_95_pp": [round(values[j], 3) for j in (249, 9749)]}
    return out


def report(rows, split):
    result = {"split": split, "corpus_sha256": inputs.FILES[split], "rankings_sha256": RANKS[split],
              "weights_sha256": MODELS, "questions": len(rows), "meetings": len({r["conversation"] for r in rows}),
              "seed": 421, "draws": 10000, "rows_sha256": hashlib.sha256(evidence.serialize(rows)).hexdigest()}
    for n in (6, 40):
        measures = [measure(r, n) for r in rows]
        metrics = {k: {**evidence.summary(measures, k), "first": sum(r["arms"][k]["first"] for r in measures)}
                   for k in ARMS}
        result[str(n)] = {"metrics": metrics, "paired": {a + "_to_" + b: paired(measures, a, b) for a, b in PAIRS}}
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("corpus", "ranks", "models", "run"):
        parser.add_argument("--" + arg, type=Path, required=True)
    args = parser.parse_args()
    split, meetings = inputs.load(args.corpus)
    for k, expected in MODELS.items():
        require(hashlib.sha256((args.models / f"{k}.model").read_bytes()).hexdigest() == expected, "changed model")
    require(hashlib.sha256(args.ranks.read_bytes()).hexdigest() == RANKS[split], "changed ranks")
    def read(path):
        return map(json.loads, path.read_bytes().splitlines())
    rows = list(grade(split, meetings, read(args.ranks), read(args.run / "positions.jsonl"),
                      read(args.run / "live.jsonl")))
    result = report(rows, split)
    with (args.run / "grades.jsonl").open("xb") as f:
        f.write(evidence.serialize(rows))
    with (args.run / "report.json").open("x") as f:
        print(json.dumps(result, sort_keys=True, indent=2), file=f)
    for n in ("6", "40"):
        print(split, n, {k: [m["found"], m["spans_hit"], m["zero"]] for k, m in result[n]["metrics"].items()})


if __name__ == "__main__":
    main()
