"""Rebuild the offline comparison from the published rankings and BEIR archives."""
import argparse
import hashlib
import json
import zipfile
from pathlib import Path

from beir_replay import DATA, METHODS, decode, extract, metrics, require

DOCS = Path(__file__).resolve().parents[1] / "docs"


def report(data):
    results = json.loads((DOCS / "beir-results.json").read_text())
    cases = {}
    with zipfile.ZipFile(DOCS / "assets/beir-ranks.zip") as archive:
        for name, (_, _, count) in DATA.items():
            docs, _, labels = extract(data, name, "test", count)
            raw = archive.read(f"{name}-test.jsonl")
            expected = results["collections"][name]["rankings_sha256"]
            require(hashlib.sha256(raw).hexdigest() == expected, "wrong run")
            runs = decode(raw.splitlines(), sorted(docs), labels)
            cases[name] = []
            for q, methods in runs.items():
                gold = {d for d, g in labels[q].items() if g > 0}
                row = [q, len(gold)]
                for m in METHODS:
                    ranks = [i for i, d in enumerate(methods[m], 1) if d in gold]
                    row.append([metrics(methods[m], labels[q])["ndcg@10"],
                                ranks[0] if ranks else 0, len(ranks)])
                cases[name].append(row)
    bundle = json.dumps([results, cases], separators=(",", ":")).replace("<", "\\u003c")
    template = Path(__file__).with_name("beir_report.html").read_text()
    return template.replace("/*DATA*/", bundle)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--data", type=Path, required=True)
    args = parser.parse_args()
    (DOCS / "assets/beir.html").write_text(report(args.data), encoding="utf8")
