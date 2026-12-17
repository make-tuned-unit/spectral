"""Convert local reader replies to checkable byte ranges without reading answer keys."""
import hashlib
import json
from pathlib import Path
import re
import subprocess

import calendar_answers as reader
from calendar_answers import require
import scene_answers as study


def proposal(payload, prediction):
    # These fields are extracted during job construction, never by parsing
    # reader output or looking up an answer annotation.
    return {"content": payload["speaker"] + ": " + payload["text"],
            "reply": prediction["reply"], "finished": prediction["finish"] == "stop"}


def atoms(text):
    return [t.lower() for t in re.findall(r"\w+|[^\s\w]", text)]


def independent(item):
    """Check all candidate word windows independently of the Rust prefix search."""
    if not item["finished"]:
        return {"kind": "unfinished"}
    reply = item["reply"].strip()
    speaker, text = item["content"].split(": ", 1)
    if not reply or reply == "UNKNOWN":
        return {"kind": "abstained"}
    if reply in ("SPEAKER", speaker):
        return {"kind": "speaker", "span": {"start": 0, "end": len(speaker.encode())}}
    words = list(re.finditer(r"\S+", text))
    keys = [atoms(w.group()) for w in words]
    probe = atoms(reply)
    offset = len((speaker + ": ").encode())
    for i, word in enumerate(words):
        window = []
        for j in range(i, len(words)):
            window.extend(keys[j])
            if len(window) >= len(probe):
                if window == probe:
                    return {"kind": "statement", "span": {
                        "start": offset + len(text[:word.start()].encode()),
                        "end": offset + len(text[:words[j].end()].encode())}}
                break
    return {"kind": "unmatched"}


def positions(cases, predictions, binary):
    jobs = {}
    for c in cases:
        for i in dict.fromkeys(c["first"].values()):
            if i is not None:
                source = c["sources"][i]
                key = reader.fingerprint(study.request(c["question"], source))
                jobs[key] = proposal(source, predictions[key])
    receipts = check_quotes(jobs, predictions, binary)
    verify_delivery(cases, jobs, receipts, binary)
    return receipts


def check_quotes(jobs, predictions, binary):
    require(jobs.keys() == predictions.keys(), "wrong prediction set")
    batch = "".join(json.dumps(x) + "\n" for x in jobs.values())
    run = subprocess.run([binary.resolve()], text=True, input=batch, check=True, stdout=subprocess.PIPE)
    receipts = []
    for (key, obj), line in zip(jobs.items(), run.stdout.splitlines(), strict=True):
        check = json.loads(line)
        require(check == independent(obj), f"quotation disagrees at {key}")
        original = predictions[key]
        receipts.append({**check, "request": key, "model": original["model"],
                         "tokens": original["tokens"], "completion_tokens": original["completion_tokens"],
                         "reply_sha256": hashlib.sha256(obj["reply"].encode()).hexdigest()})
    return receipts


def verify_delivery(cases, jobs, receipts, binary):
    checks = {r["request"]: {k: r[k] for k in ("kind", "span") if k in r} for r in receipts}
    replay(cases, checks, [binary.resolve(), "--live"], jobs)


def replay(cases, checks, command, jobs=None):
    """Send scene text, questions and any reader replies. Compare only after delivery."""
    scenes, expected = [], []
    for case in cases:
        _, ci, qi = case["id"].split("_")
        if int(qi) == 0:
            texts = [s["speaker"] + ": " + s["text"] for s in case["sources"]]
            scenes.append({"start": "2025-01-01T12:00:00Z", "texts": texts, "questions": []})
            expected.append([])
        require(int(ci) == len(scenes) - 1, "broken scene boundary")
        replies, pair = [], []
        for arm in ("combined", "local_idf"):
            index = case["first"][arm]
            if index is None:
                replies.append(None)
                pair.append(None)
                continue
            key = reader.fingerprint(study.request(case["question"], case["sources"][index]))
            replies.append(None if jobs is None else {k: jobs[key][k] for k in ("reply", "finished")})
            pair.append([index, checks[key]])
        scenes[-1]["questions"].append({"question": case["question"], "replies": replies})
        expected[-1].append(pair)
    batch = "".join(json.dumps(s) + "\n" for s in scenes)
    run = subprocess.run(command, text=True, input=batch, check=True, stdout=subprocess.PIPE)
    require(list(map(json.loads, run.stdout.splitlines())) == expected, "live citation mismatch")
    print(len(scenes), "scenes and", 2 * len(cases), "first-message deliveries verified")


def main():
    parser = study.arguments(__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    require(len({p.resolve() for p in vars(args).values()}) == len(vars(args)), "path collision")
    cases = study.frozen(args.corpus, args.archive)
    rows = positions(cases, reader.load_cache(args.predictions), args.binary)
    args.output.write_text("".join(json.dumps(r, sort_keys=True) + "\n" for r in rows))
    print(len(rows), "independently checked responses")


if __name__ == "__main__":
    main()
