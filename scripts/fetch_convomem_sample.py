#!/usr/bin/env python3
"""Download the ConvoMem samples used in docs/CONVERSATION_SEARCH.md.

The first 20 users by default, about 212 MB. With --rest, the other 27. The
data is CC BY-NC 4.0. Run with -I and give a new, empty folder.
"""
import hashlib
import json
import pathlib
import re
import sys
import urllib.request

SITE = "https://huggingface.co"
DATASET = "Salesforce/ConvoMem"
REVISION = "e3e9b39115b02346824c70d349350de738f8be41"
GROUPS = ["user_evidence/1_evidence", "assistant_facts_evidence/1_evidence",
          "changing_evidence/2_evidence", "preference_evidence/1_evidence",
          "implicit_connection_evidence/1_evidence"]
# Opened to learn the format, so it was never part of the sample.
OPENED = "0050e213-5032-42a0-8041-b5eef2f8ab91_Telemarketer.json"
DIGESTS = ["39496aa9fd44d93d7b0f572a33825e0c859149cbbe7a6f02a77f4693ba011517",
           "b40b9ff6b6ab8f9328f8d9509c0f7fe5eb692093e11e14c4ba920a0dc6eeb0da"]


def listing(folder):
    url, names = f"{SITE}/api/datasets/{DATASET}/tree/{REVISION}/core_benchmark/{folder}", set()
    while url:
        with urllib.request.urlopen(url, timeout=60) as r:
            names |= {f["path"].split("/")[-1] for f in json.load(r) if f["type"] == "file"}
            following = re.search(r'<([^>]+)>; rel="next"', r.headers.get("Link") or "")
        url = following and following[1]
    return names


def main():
    rest = sys.argv[2:] == ["--rest"]
    if len(sys.argv) != 2 + rest:
        raise SystemExit("usage: fetch_convomem_sample.py FOLDER [--rest]")
    root = pathlib.Path(sys.argv[1])
    sources = {"filler": "filler_conversations"} | {g: "evidence_questions/" + g for g in GROUPS}
    shared = set.intersection(*(listing(s) for s in sources.values())) - {OPENED}
    order = sorted(shared, key=lambda n: hashlib.sha256(n.encode()).hexdigest())
    chosen = order[20:] if rest else order[:20]
    for name in chosen:
        for folder, source in sources.items():
            file = root / folder / name
            if not file.exists():
                url = f"{SITE}/datasets/{DATASET}/resolve/{REVISION}/core_benchmark/{source}/{name}"
                with urllib.request.urlopen(url, timeout=180) as r:
                    data = r.read()
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_bytes(data)
    total = hashlib.sha256()
    for file in sorted(root.rglob("*.json")):
        total.update(file.relative_to(root).as_posix().encode()
                     + hashlib.sha256(file.read_bytes()).digest())
    if total.hexdigest() != DIGESTS[rest]:
        raise SystemExit(f"the sample differs from the one scored: {total.hexdigest()}")
    print("the sample matches the one scored")


if __name__ == "__main__":
    main()
