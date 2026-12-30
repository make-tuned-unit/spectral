"""Make five episode-disjoint ABCD replays from the training history alone."""
import argparse
import json
from pathlib import Path

from prepare import opaque, pack, read_lines, save, sha
from score import check

FOLDS = 5


def partition(history):
    episodes = {}
    for row in history:
        episode = row["episode"]
        if row["step"] == 0:
            check(episode not in episodes, "repeated episode")
            episodes[episode] = []
        check(episode in episodes and row["step"] == len(episodes[episode]), "gap in episode")
        check(row["role"] in ("action", "observation"), "bad role")
        episodes[episode].append(row)
    return [(int(key, 16) % FOLDS, rows) for key, rows in episodes.items()]


def decisions(episodes, held):
    for episode in episodes:
        events, text = [], []
        depth = 0
        for row in episode:
            role, value = row["role"], row["text"]
            if role == "action":
                if held:
                    key = opaque("fold", row["key"])
                    query = dict(key=key, text="\n".join(text), events=events.copy())
                    label = dict(key=key, episode=row["episode"], depth=depth, expected=value)
                    yield query, label
                else:
                    yield dict(key=row["key"], text="\n".join(text))
                depth += 1
            else:
                text.append(value)
            events.append((role, value))


def build(data, output):
    manifest = json.loads((data / "manifest.json").read_text())
    check((manifest["dataset"], manifest["split"]) == ("abcd", "dev"), "requires ABCD dev")
    history = data / "inputs" / "history.jsonl"
    digest = sha(history)
    check([x["sha256"] for x in manifest["inputs"] if x["name"] == history.name] == [digest],
          "training history changed")
    groups = partition(read_lines(history))
    for i in range(FOLDS):
        train = [rows for fold, rows in groups if i != fold]
        held = [rows for fold, rows in groups if i == fold]
        dest = output / str(i)
        inputs = dest / "inputs"
        scoring = dest / "scoring"
        inputs.mkdir(parents=True)
        scoring.mkdir()
        queries, labels = zip(*decisions(held, True))
        files = [save(inputs / "history.jsonl", (row for rows in train for row in rows)),
                 save(inputs / "decisions.jsonl", decisions(train, False)),
                 save(inputs / "queries.jsonl", queries)]
        gold = save(scoring / "labels.jsonl", labels)
        spec = dict(dataset="abcd", split="train", fold=i, history_sha256=digest,
                    inputs=files, scoring=gold)
        (dest / "manifest.json").write_text(pack(spec) + "\n")
        print(i, len(train), len(held), len(queries), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("data", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    build(args.data, args.output)
