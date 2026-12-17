"""Independently check all reported BEIR test means with NIST trec_eval."""
import argparse
import json
import subprocess
import tempfile
import zipfile
from pathlib import Path

from beir_replay import DATA, METHODS, digest, require


def verify(program, qrels, run, args):
    output = subprocess.check_output([program, "-c", *args, qrels, run], text=True)
    rows = [line.split() for line in output.splitlines()]
    return {metric: float(value) for metric, topic, value in rows if topic == "all"}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--trec-eval", required=True, help="path to trec_eval executable")
    parser.add_argument("--data", type=Path, required=True)
    parser.add_argument("--runs", type=Path, required=True)
    parser.add_argument("--report", type=Path, required=True)
    args = parser.parse_args()
    report = json.loads(args.report.read_text())["collections"]
    require(set(report) == set(DATA), "expected the complete test report")
    with tempfile.TemporaryDirectory() as tmp:
        for name, (sha, _, count) in DATA.items():
            archive = args.data / f"{name}.zip"
            require(digest(archive) == sha, "unexpected archive")
            require(report[name]["split"] == "test", "wrong split")
            with zipfile.ZipFile(archive) as z:
                lines = z.read(f"{name}/qrels/test.tsv").decode().splitlines()[1:]
            qrels = Path(tmp) / f"{name}.qrels"
            with qrels.open("w") as f:
                for line in lines:
                    q, d, grade = line.split()
                    print(q, 0, d, grade, file=f)
            for method in METHODS:
                run = args.runs / f"{name}-test.{method}.trec"
                stats = verify(args.trec_eval, qrels, run, [
                    "-m", "num_q", "-m", "ndcg_cut.10", "-m", "recall.100"])
                # The run files are already ordered by descending ordinal score.
                rr = verify(args.trec_eval, qrels, run, ["-M", "10", "-m", "recip_rank"])
                require(stats["num_q"] == count, "trec_eval omitted queries")
                observed = {"ndcg@10": stats["ndcg_cut_10"], "recall@100": stats["recall_100"],
                            "mrr@10": rr["recip_rank"]}
                for metric, value in observed.items():
                    reference = report[name]["means"][method][metric]
                    require(abs(reference - value) <= 0.0000501,
                            f"{name} {method} {metric} expected {reference}, got {value}")
                print(name, method, count, *(f"{x:.4f}" for x in observed.values()))


if __name__ == "__main__":
    main()
