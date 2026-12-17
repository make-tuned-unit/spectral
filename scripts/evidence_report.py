#!/usr/bin/env python3
"""Refresh the local, standalone report from two verified --rows files."""
import argparse
import hashlib
import json
from pathlib import Path

DOCS = Path(__file__).resolve().parents[1] / "docs"
METHODS = ["balanced", "dialogue", "bm25", "bm25_window"]


def bundle(dataset, rows_path):
    summary = json.loads((DOCS / f"{dataset}-evidence.json").read_text())
    raw = rows_path.read_bytes()
    if hashlib.sha256(raw).hexdigest() != summary["rows_sha256"]:
        raise ValueError(f"{dataset} rows differ from the published run")
    cases = []
    for line in raw.splitlines():
        row = json.loads(line)
        # Four bits per reference show which methods retrieved it.
        found = [set(row["arms"][key]["selected"]) for key in METHODS]
        refs = row["evidence"]
        masks = [sum(1 << i for i, hits in enumerate(found) if ref in hits) for ref in refs]
        cases.append([row["id"], row["category"], refs, masks])
    return {"summary": summary, "cases": cases}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("locomo", type=Path)
    parser.add_argument("qmsum", type=Path)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    target = DOCS / "assets" / "evidence.html"
    original = target.read_text()
    prefix, rest = original.split('<script type="application/json" id="proof">')
    _, suffix = rest.split("</script>", 1)
    data = [bundle("locomo", args.locomo), bundle("qmsum", args.qmsum)]
    payload = json.dumps(data, separators=(",", ":"), sort_keys=True).replace("<", r"\u003c")
    updated = prefix + '<script type="application/json" id="proof">' + payload + "</script>" + suffix
    if args.check:
        if original != updated:
            raise SystemExit("Embedded report differs from the verified rows.")
    else:
        target.write_text(updated)


if __name__ == "__main__":
    main()
