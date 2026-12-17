"""Check frozen source choices on earlier dialogue and meeting evidence. No answer grading."""
import argparse
from datetime import datetime, timedelta
import hashlib
import json
from pathlib import Path
from zipfile import ZipFile

import calendar_answers as reader
from calendar_answers import require
import citation_data as data
import citation_predict as selection
import evidence_replay
import scene_replay
from span_score import MODELS

ORDERS = ("combined", "local_idf")
GRADES = {"locomo": "d765af9ce12c68db6139b6a598be0a3f188ae502cb8723d2d668ede62f57e65e",
          "qmsum": "fb82af82f9492a81e744c9bf5f4a942fe9933e7f0cc7b56926021c3e63b651bf"}


def records(archive, name):
    with ZipFile(archive) as z:
        raw = z.read(f"grades/{name}.jsonl")
    require(hashlib.sha256(raw).hexdigest() == GRADES[name], "wrong prior evidence")
    return list(map(json.loads, raw.splitlines()))


def inputs(samples, rows):
    messages = []
    for sample in samples:
        visible = {}
        payload = evidence_replay.payload(sample)
        for (_, turns), session in zip(evidence_replay.sessions(sample), payload["sessions"], strict=True):
            at = datetime.fromisoformat(session["start"].replace("Z", "+00:00"))
            for i, (t, text) in enumerate(zip(turns, session["texts"], strict=True)):
                require(t["dia_id"] not in visible, "duplicate position")
                visible[t["dia_id"]] = {"at": (at + timedelta(seconds=i)).isoformat(), "content": text}
        messages.append(visible)
    for row in rows:
        _, ci, qi = row["id"].split("_")
        require(int(ci) == row["conversation"], "wrong conversation")
        q = samples[int(ci)]["qa"][int(qi)]["question"]
        for arm in ORDERS:
            order = row["arms"][arm]["selected"]
            require(len(order) <= 6, "wrong selection limit")
            yield {"question": q, "sources": [messages[int(ci)][k] for k in order]}


def positions(outputs):
    it = iter(outputs)
    for v in it:
        yield [None if item is None else [item["number"], item["share"]] for item in (v, next(it))]


def report(name, rows, predictions):
    result = {"corpus_sha256": scene_replay.FILES[name], "source_digest": GRADES[name],
              "prediction_digest": reader.fingerprint(predictions), "questions": len(rows),
              "groups": len({r["conversation"] for r in rows})}
    for index, arm in enumerate(ORDERS):
        tests = []
        for r, pair in zip(rows, predictions, strict=True):
            order = r["arms"][arm]["selected"]
            groups = {"first": order[:1], "joint": [], "selective": []}
            v = pair[index]
            if v is not None:
                n, share = v
                require(type(n) is int and 1 <= n <= len(order) and type(share) is int
                        and 0 <= share <= 1_000_000, "invalid citation")
                groups["joint"] = [order[n - 1]]
                if share >= selection.CUTOFF:
                    groups["selective"] = groups["joint"]
            tests.append({"episode": str(r["conversation"]), "evidence": r["evidence"],
                          "arms": {k: {"selected": v} for k, v in groups.items()}})
        stats = {}
        for k in ("first", "joint", "selective"):
            hits = sum(bool(set(t["arms"][k]["selected"]).intersection(t["evidence"])) for t in tests)
            stats[k] = {"selected": sum(bool(t["arms"][k]["selected"]) for t in tests), "hits": hits}
            if k != "first":
                stats[k]["paired"] = scene_replay.compare(tests, "first", 1, k)
        result[arm] = stats
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("locomo", "qmsum", "archive", "binary", "model", "spans", "out"):
        parser.add_argument("--" + arg, type=Path, required=True)
    args = parser.parse_args()
    reader.pinned(args.model, selection.SELECTORS["joint"])
    reader.pinned(args.spans, MODELS["recognition"])
    args.out.mkdir()
    results = {}
    for name in GRADES:
        corpus, samples = scene_replay.load(getattr(args, name))
        require(name == corpus, "wrong transfer split")
        rows = records(args.archive, name)
        values = selection.run([args.binary.resolve(), "--predict", args.model, args.spans],
                               data.lines(inputs(samples, rows)))
        choices = list(positions(values))
        results[name] = report(name, rows, choices)
        (args.out / f"{name}.json").write_text(json.dumps(choices) + "\n")
        for arm in ORDERS:
            print(name, arm, {k: v["hits"] for k, v in results[name][arm].items()})
    (args.out / "transfer.json").write_text(json.dumps(results, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
