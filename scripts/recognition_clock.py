"""Check chronological recognition against a physically separate prior-only brain."""
import argparse
from datetime import datetime
import hashlib
import json
from pathlib import Path
import re
import subprocess


CORPUS = "79fa87e90f04081343b8c8debecb80a9a6842b76a7aa537dc9fdf651ea698ff4"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def inputs(raw):
    require(hashlib.sha256(raw).hexdigest() == CORPUS, "unexpected LoCoMo version")
    conversations = []
    for sample in json.loads(raw):
        c = sample["conversation"]
        history = []
        for key, messages in c.items():
            if re.fullmatch(r"session_\d+", key):
                time = datetime.strptime(c[key + "_date_time"], "%I:%M %p on %d %B, %Y")
                texts = [m["text"].strip() for m in messages]
                require(texts and all(texts), "missing observation")
                history.append({"start": time.isoformat() + "Z", "messages": texts})
        conversations.append(sorted(history, key=lambda s: s["start"]))
    return conversations


def summarize(raw, conversations=None):
    rows = list(map(json.loads, raw.splitlines()))
    require(len(rows) == 272, "wrong number of sessions")
    expected = None
    if conversations is not None:
        expected = [(i, s["messages"]) for history in conversations for i, s in enumerate(history)]
        require(len(expected) == len(rows), "session count mismatch")
    totals = []
    for index, row in enumerate(rows):
        i = row["session"]
        if i == 0:
            totals.append(dict(sessions=0, records=0, identical=0, same_verdict=0,
                               unrestricted_identical=0, unrestricted_same_verdict=0,
                               history_windows=0, history_matches=0, nonempty_history=0))
        require(totals and i == totals[-1]["sessions"], "nonconsecutive session")
        t = totals[-1]
        t["sessions"] += 1
        if expected is not None:
            number, messages = expected[index]
            require(number == i and len(messages) == len(row["records"]), "incomplete session")
            windows = sum(len(set(messages[j:j+16])) > 1 for j in range(0, len(messages), 16))
            require(windows == len(row["windows"]), "wrong window count")
        for matched, present in row["windows"]:
            require(type(matched) is bool and type(present) is bool, "invalid history flag")
            t["history_windows"] += 1
            t["history_matches"] += matched
            t["nonempty_history"] += present
        for record in row["records"]:
            for key in ("prefix", "scoped", "unrestricted"):
                require(re.fullmatch("[0-9a-f]{64}", record[key]), "invalid result digest")
            t["records"] += 1
            for arm, name in (("scoped", ""), ("unrestricted", "unrestricted_")):
                same = record[name + "same_verdict"]
                match = record[arm] == record["prefix"]
                require(type(same) is bool and (not match or same), "inconsistent verdict")
                t[name + "identical"] += match
                t[name + "same_verdict"] += same
    combined = {k: sum(t[k] for t in totals) for k in totals[0]}
    require(len(totals) == 10 and combined["records"] == 5882, "incomplete corpus")
    return {"corpus_sha256": CORPUS, "rows_sha256": hashlib.sha256(raw).hexdigest(),
            "combined": combined, "conversations": totals}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--corpus", type=Path, required=True)
    parser.add_argument("--reader", type=Path, help="omit to verify a saved replay")
    parser.add_argument("--rows", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    data = inputs(args.corpus.read_bytes())
    if args.reader:
        with args.rows.open("xb") as out:
            subprocess.run([args.reader.resolve()], input=json.dumps(data).encode(),
                           stdout=out, check=True)
    result = summarize(args.rows.read_bytes(), data)
    args.output.write_text(json.dumps(result, sort_keys=True, indent=2) + "\n")
    print(result["combined"])


if __name__ == "__main__":
    main()
