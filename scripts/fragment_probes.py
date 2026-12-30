"""Make deterministic, unlabeled-text probes for the fragment_replay example.

Input is one JSON object per history as in the conversation replay fixtures.
Only sessions[].texts is used. Keep generated files outside the checkout.
"""

import argparse
import json
import random
from pathlib import Path


def fixtures(sessions):
    rng = random.Random(610)
    windows = [
        (i, j)
        for i, session in enumerate(sessions)
        for j in range(len(session) - 3)
        if all(t.strip() for t in session[j : j + 4])
    ]
    rng.shuffle(windows)

    def shorten(text):
        tokens = text.split()
        drop = set(rng.sample(range(len(tokens)), round(len(tokens) * 0.30)))
        return " ".join(w for n, w in enumerate(tokens) if n not in drop)

    for i, j in windows[:96]:
        a, b, _, d = sessions[i][j : j + 4]
        cues = [shorten(t) for t in (a, b, d)]
        clipped = cues[:2] + [" ".join(d.split()[-2:])]
        other = [
            t
            for ep, session in enumerate(sessions)
            if ep != i
            for t in session
            if t.strip() and t != b
        ]
        if not other:
            raise ValueError("Need another session for the splice control")
        for _ in range(100):
            replacement = shorten(rng.choice(other))
            if replacement not in (cues[1], b):
                break
        else:
            raise ValueError("No distinct splice control")
        yield {
            "target": f"{i}/{j + 3}",
            "dropped": cues,
            "clipped": clipped,
            "splice": [clipped[0], replacement, clipped[2]],
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--histories", type=int, default=3)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    with args.archive.open(encoding="utf-8") as source:
        for index in range(args.histories):
            line = source.readline()
            if not line:
                raise ValueError("Fewer histories than requested")
            sessions = [s["texts"] for s in json.loads(line)["sessions"]]
            probes = list(fixtures(sessions))
            if not probes or any(not t.strip() for s in sessions for t in s):
                raise ValueError("Expected nonblank records and a four-record window")
            path = args.output / f"{args.archive.stem}-{index}.json"
            with path.open("x", encoding="utf-8") as out:
                json.dump({"sessions": sessions, "probes": probes}, out)


if __name__ == "__main__":
    main()
