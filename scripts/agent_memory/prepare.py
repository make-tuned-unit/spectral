#!/usr/bin/env python3
"""Build blinded, deterministic public replays. Scoring labels go elsewhere."""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
import gzip
import hashlib
import json
import os
import re
from pathlib import Path
import unicodedata

DIGESTS = {
    "agentinstruct_trajectories.json": "4aee80a266220cd8b7a17bc6341345589536182f263c56b86e27008d1876243c",
    "mem2act-full-corpus.jsonl": "8ab30dfb7b2a7455bd5b84250c03b48ebe5cc377a2b5ca03a196bf471c9bdca2",
    "mem2act-full-qa.jsonl": "0ef0ea153463df23443b5e7f23d2af642f8ae49c1450174ba5918bcc451c77e4",
    "mem2act-qa.jsonl": "c5e3f47799d850b607d0ff56829335f843e208ad4d3b1eae89a814eae1974b09",
    "abcd_v1.1.json.gz": "2bdf53ac359543dcdc38d55bc6513e78df120363f8f44870716e909f4606de15",
}


def sha(path):
    h = hashlib.sha256()
    with path.open("rb") as src:
        for chunk in iter(lambda: src.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def pack(obj):
    return json.dumps(obj, ensure_ascii=False, sort_keys=True, separators=(",", ":"), allow_nan=False)


def opaque(*values):
    return hashlib.sha256(pack(values).encode()).hexdigest()[:32]


def verify(root, name):
    path = root / name
    if sha(path) != DIGESTS[name]:
        raise ValueError(f"wrong version of {name}")
    return path


def read_lines(path):
    with path.open(encoding="utf-8") as src:
        for line in src:
            if line.strip():
                yield json.loads(line)


def save(path, records):
    """Replace only a fully written file. Reject duplicate blinded keys."""
    seen = set()
    dest = path.with_suffix(path.suffix + ".pending")
    try:
        with dest.open("w", encoding="utf-8", newline="\n") as target:
            for row in records:
                if row["key"] in seen:
                    raise ValueError("duplicate row key")
                seen.add(row["key"])
                target.write(pack(row) + "\n")
        dest.replace(path)
    finally:
        dest.unlink(missing_ok=True)
    return {"name": path.name, "sha256": sha(path), "rows": len(seen)}


def normalized(text):
    return " ".join(unicodedata.normalize("NFKC", text).casefold().split())


def transcript_text(turn):
    """Retain literal content and tool payloads. Drop opaque tool and source IDs."""
    role = {"user": "User", "assistant": "Assistant", "tool": "Tool", "tool_calls": "Tool call"}[turn["role"]]
    body = turn.get("content") or ""
    extras = {k: turn[k] for k in ("name", "arguments", "function") if k in turn}
    if turn.get("tool_calls"):
        extras["tool_calls"] = [call["function"] for call in turn["tool_calls"]]
    if extras:
        body += ("\n" if body else "") + pack(extras)
    return f"{role}: {body}"


def development(rows, reserved, groups):
    # qa_id is local to each release. IDs alone would discard unrelated questions.
    blocked = {normalized(q["query"]) for q in reserved}
    sources = {s for q in reserved for s in q["source_conversation_ids"]}
    sessions = {groups[s] for s in sources if s in groups}
    for q in rows:
        if normalized(q["query"]) in blocked:
            continue
        if any(s in sources or groups.get(s) in sessions for s in q["source_conversation_ids"]):
            continue
        yield q


def mem2act_labels(q, key, by_source, groups):
    """Only the scoring process sees acceptable keys and dependency groups."""
    if Counter(q["source_conversation_ids"]) != Counter(r["source_id"] for r in q["evolution_chain"]):
        raise ValueError("source list and reference chain disagree")
    refs = []
    for link in q["evolution_chain"]:
        source = link["source_id"]
        excerpt = link["source_text"]
        turns = by_source.get(source, ())
        refs.append({
            "source": opaque("source", source),
            "episode": groups.get(source),
            "turns": [k for k, _ in turns],
            "verbatim": [k for k, text in turns if excerpt and excerpt in text],
        })
    return {"key": key, "references": refs, "duplicate": opaque("query", normalized(q["query"]))}


def operation_events(schema):
    """Thin catalog view. Never pass argument values, defaults, descriptions or examples."""
    name = schema["name"]
    required = schema["parameters"].get("required") or schema.get("required") or []
    if not isinstance(name, str) or not any(c.isalnum() for c in name):
        raise ValueError("missing operation name")
    if not isinstance(required, list) or not all(isinstance(k, str) and k.strip() for k in required):
        raise ValueError("invalid required inputs")
    return [("operation", name), *(("input", k) for k in sorted(set(required)))]


def prepare_operations(root, split, inputs, labels):
    return prepare_mem2act(root, split, inputs, labels, operations=True)


def prepare_mem2act(root, split, inputs, labels, operations=False):
    groups = {}
    by_source = defaultdict(list)
    corpus = verify(root, "mem2act-full-corpus.jsonl")

    def messages():
        for e, session in enumerate(read_lines(corpus)):
            episode = opaque("mem-session", e)
            for i, turn in enumerate(session["turns"]):
                key = opaque("mem-turn", e, i)
                source = turn["source_id"]
                if groups.setdefault(source, episode) != episode:
                    raise ValueError("source spans sessions")
                by_source[source].append((key, turn.get("content") or ""))
                yield {"key": key, "episode": episode, "step": i, "role": turn["role"], "text": transcript_text(turn)}

    files = [save(inputs / "history.jsonl", messages())]
    reserved = list(read_lines(verify(root, "mem2act-qa.jsonl")))
    rows = reserved if split == "test" else development(
        read_lines(verify(root, "mem2act-full-qa.jsonl")), reserved, groups
    )
    queries, gold = [], []
    for i, q in enumerate(rows):
        key = opaque("mem-query", split, i)
        probe = {"key": key, "text": q["query"]}
        if operations:
            probe["events"] = operation_events(q["target_tool_schema"])
        queries.append(probe)
        gold.append(mem2act_labels(q, key, by_source, groups))
    files.append(save(inputs / "queries.jsonl", queries))
    return files, save(labels, gold)


def abcd_event(turn):
    role = turn["speaker"]
    if role == "action":
        # Actual logged action name. Never include its arguments, resulting
        # message, ground-truth scenario, flow label or candidate responses.
        name = turn["targets"][2]
        if not isinstance(name, str) or not name.strip():
            raise ValueError("missing observed action")
        return ("action", name)
    prefix = {"customer": "User", "agent": "Assistant"}[role]
    return ("observation", f"{prefix}: {turn['text']}")


def abcd_queries(sessions, split):
    for e, session in enumerate(sessions):
        prior = []
        for i, turn in enumerate(session["delexed"]):
            kind, text = abcd_event(turn)
            if kind == "action":
                # Produce the query before adding the current action. This is
                # teacher-forced replay of observed history, never a rollout.
                key = opaque("action-query", split, e, i)
                query = {"key": key, "events": prior.copy(), "text": observation_text(prior)}
                gold = {"key": key, "episode": opaque("action-group", split, e),
                        "expected": text, "depth": sum(k == "action" for k, _ in prior)}
                yield query, gold
            prior.append((kind, text))


def observation_text(events):
    return "\n".join(text for kind, text in events if kind == "observation")


def prepare_abcd(root, split, inputs, labels):
    with gzip.open(verify(root, "abcd_v1.1.json.gz"), "rt", encoding="utf-8") as src:
        data = json.load(src)
    train_ids = {s["convo_id"] for s in data["train"]}
    if any(s["convo_id"] in train_ids for s in data[split]):
        raise ValueError("training session in evaluation")
    decisions = []

    def messages():
        for e, session in enumerate(data["train"]):
            episode = opaque("action-history", e)
            prior = []
            for i, turn in enumerate(session["delexed"]):
                kind, text = abcd_event(turn)
                key = opaque("action-step", e, i)
                if kind == "action":
                    decisions.append({"key": key, "text": observation_text(prior)})
                prior.append((kind, text))
                yield {"key": key, "episode": episode, "step": i, "role": kind, "text": text}

    files = [save(inputs / "history.jsonl", messages())]
    files.append(save(inputs / "decisions.jsonl", decisions))
    pairs = sorted(abcd_queries(data[split], split), key=lambda pair: pair[0]["key"])
    files.append(save(inputs / "queries.jsonl", (q for q, _ in pairs)))
    return files, save(labels, (g for _, g in pairs))


def reentry_group(row):
    # Group the repeated descriptions before separating the two collections.
    task = " ".join(row["task_description"].casefold().split())
    return hashlib.sha256(("reentry-v1\0" + task).encode()).hexdigest()


def reentry_split(rows, split):
    groups = sorted({reentry_group(r) for r in rows})
    dev = set(groups[:len(groups) // 5])
    return [r for r in rows if (reentry_group(r) in dev) == (split == "dev")]


def reentry_rows(rows, split):
    """Three state observations, zero to two missing states, plus order checks."""
    history, windows, probes = [], [], []
    for e, run in enumerate(rows):
        group = reentry_group(run)
        episode = opaque("trace", split, e)
        pairs = run["state_action_pairs"]
        if len(pairs) != run["total_steps"] or len(pairs) < 3:
            raise ValueError("bad trace length")
        states = []
        for i, pair in enumerate(pairs):
            if pair["step_id"] != i + 1 or not pair["state"].strip() or not pair["action"].strip():
                raise ValueError("bad step")
            end = opaque("state", episode, i)
            states.append("Observation: " + pair["state"])
            history.append({"episode": episode, "step": i * 2, "key": end,
                            "role": "observation", "text": states[-1]})
            history.append({"episode": episode, "step": i * 2 + 1, "key": opaque("then", episode, i),
                            "role": "action", "text": "Action: " + pair["action"]})
            if i < 2:
                continue
            windows.append({"key": end, "text": "\n".join(states[-5:])})
            for skipped in range(min(i - 2, 2) + 1):
                first = i - 2 - skipped
                middle = first + 1 + int(opaque("middle", end, skipped), 16) % (skipped + 1)
                for rotated in [False, True]:
                    if rotated and states[first] == states[middle]:
                        continue
                    positions = [middle, first, i] if rotated else [first, middle, i]
                    cues = [states[j] for j in positions]
                    query = opaque("reentry", episode, i, skipped, rotated)
                    probes.append((
                        {"key": query, "events": [("observation", c) for c in cues], "text": "\n".join(cues)},
                        {"key": query, "episode": episode, "group": group, "skipped": skipped,
                         "rotated": rotated, "origin": end, "steps": positions},
                    ))
    probes.sort(key=lambda pair: pair[0]["key"])
    return history, windows, probes


def renumbered(events):
    """Replace integer names by order of first mention, globally within a probe.

    A second probe changes the first integer shared across two steps in
    its later step only. Within-step co-reference is always preserved.
    """
    names, rows = {}, []
    first_repeat = None
    for i, (kind, text) in enumerate(events):
        if kind != "observation":
            raise ValueError("unexpected event")
        earlier = set(names)
        for token in re.findall(r"\b[0-9]+\b", text):
            if int(token) >= 900_000:
                raise ValueError("source identifier inside replacement range")
            if token in earlier and first_repeat is None:
                first_repeat = i, token
            names.setdefault(token, str(900_001 + len(names)))
        rows.append(text)

    def replace(break_link):
        def label(m):
            if break_link and (i, m[0]) == first_repeat:
                return "900000"
            return names[m[0]]
        out = []
        for i, text in enumerate(rows):
            out.append(("observation", re.sub(r"\b[0-9]+\b", label, text)))
        return out

    yield "consistent", replace(False)
    if first_repeat is not None:
        yield "changed", replace(True)


def relabel_probes(probes):
    result = []
    for q, label in probes:
        if label["rotated"]:
            continue  # order swaps have their own separate evaluation
        for variant, events in renumbered(q["events"]):
            key = opaque("relabel", q["key"], variant)
            result.append((
                {"key": key, "events": events, "text": observation_text(events)},
                {**label, "key": key, "variant": variant},
            ))
    return sorted(result, key=lambda pair: pair[0]["key"])


def prepare_relabel(root, split, inputs, labels):
    return prepare_reentry(root, split, inputs, labels, relabel=True)


def prepare_reentry(root, split, inputs, labels, *, relabel=False):
    source = verify(root, "agentinstruct_trajectories.json")
    rows = reentry_split(json.loads(source.read_text(encoding="utf-8"))["trajectories"], split)
    history, windows, probes = reentry_rows(rows, split)
    if relabel:
        probes = relabel_probes(probes)
    files = [
        save(inputs / "history.jsonl", history),
        save(inputs / "decisions.jsonl", windows),
        save(inputs / "queries.jsonl", (q for q, _ in probes)),
    ]
    return files, save(labels, (g for _, g in probes))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dataset", choices=["abcd", "mem2act", "operations", "reentry", "relabel"])
    parser.add_argument("split", choices=["dev", "test"])
    parser.add_argument("sources", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    output = args.output / f"{args.dataset}-{args.split}"
    inputs, labels = output / "inputs", output / "scoring" / "labels.jsonl"
    for folder in [inputs, labels.parent]:
        folder.mkdir(exist_ok=True, parents=True)
    prepare = {"mem2act": prepare_mem2act, "operations": prepare_operations,
               "abcd": prepare_abcd, "reentry": prepare_reentry, "relabel": prepare_relabel}[args.dataset]
    files, score = prepare(args.sources, args.split, inputs, labels)
    manifest = {"dataset": args.dataset, "split": args.split, "inputs": files, "scoring": score}
    (output / "manifest.json").write_text(pack(manifest) + "\n", encoding="utf-8")
    print(pack(manifest))


if __name__ == "__main__":
    main()
