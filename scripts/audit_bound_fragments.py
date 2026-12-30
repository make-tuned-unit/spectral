"""Recount the public decision table, or rebuild it and check the frozen run."""
import argparse
from collections import Counter
from pathlib import Path
import hashlib
import json
import math
import subprocess

import check_bound_fragments as study

ASSETS = Path(__file__).resolve().parents[1] / "docs/assets/bound-fragments"
HEADER = "present,clean,clipped,renamed,both,swap,split"
ARMS = ("old_union", "independent", "bound")


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def classify(hits, target):
    if not hits:
        return "N"
    if len(hits) > 1:
        return "A"
    return "C" if hits[0] == target else "W"


def rebuild(files, binary, expected):
    fixture, labels, total = study.prepare(study.dialogues(files))
    encoded = json.dumps(fixture, separators=(",", ":")).encode()
    require(hashlib.sha256(encoded).hexdigest() == expected["input_sha256"], "input changed")
    require(total == expected["dialogues"] and len(fixture["history"]) == expected["memory"]
            and sum(map(len, fixture["history"])) == expected["records"], "archive changed")
    raw = subprocess.run([binary], input=encoded, stdout=subprocess.PIPE, check=True).stdout
    require(hashlib.sha256(raw).hexdigest() == expected["output_sha256"], "answers changed")
    rows = []
    modes = HEADER.split(",")
    for (mode, target), line in zip(labels, raw.splitlines(), strict=True):
        if mode == "clean":
            rows.append([str(int(target is not None))])
        row = rows[-1]
        require(modes[len(row)] == mode, "unexpected probe order")
        row.append("".join(classify(hits, target) for hits in json.loads(line)))
    return HEADER + "\n" + "".join(",".join(row + [""] * (len(modes) - len(row))) + "\n"
                                    for row in rows)


def recount(table, expected):
    header, *rows = table.splitlines()
    require(header == HEADER, "wrong column order")
    modes = header.split(",")[1:]
    counts = {mode: Counter() for mode in modes}
    paired = []
    probes = 0
    for n, row in enumerate(rows, 2):
        present, *cells = row.split(",")
        require(present in ("0", "1"), f"bad presence flag on row {n}")
        for mode, cell in zip(modes, cells, strict=True):
            if mode == "split" and not cell:
                continue
            require(len(cell) == 3 and set(cell) <= set("CNWA"), f"bad decision on row {n}")
            probes += 1
            c = counts[mode]
            if present == "0":
                require("C" not in cell, f"absent source marked correct on row {n}")
                c["absent"] += 1
                for arm, answer in zip(ARMS, cell):
                    c[arm + "_absent_unique"] += answer == "W"
                continue
            c["enrolled"] += 1
            if mode in ("split", "swap"):
                c["unsupported"] += cell[2] == "N"
                c["different_source"] += cell[2] == "W"
                for arm, answer in zip(ARMS, cell):
                    c[arm + "_unsupported_unique"] += cell[2] == "N" and answer in "CW"
            else:
                require(cell[2] in "CA", f"valid source lost on row {n}")
            for arm, answer in zip(ARMS, cell):
                c[arm + "_correct"] += answer == "C"
                c[arm + "_wrong"] += answer == "W"
                c[arm + "_ambiguous"] += answer == "A"
            if mode == "both":
                paired.append(int(cell[2] == "C") - int(cell[0] == "C"))
    require(probes == expected["probes"], "probe count differs")
    for mode, count in counts.items():
        require(dict(count) == expected["counts"][mode], f"{mode} counts differ")
    require((paired.count(1), paired.count(-1)) == (expected["wins"], expected["losses"]),
            "paired comparison differs")
    require(study.paired_interval(paired) == expected["gain_pp_and_95_interval"],
            "bootstrap interval differs")
    gain = sum(paired) / len(paired)
    radius = math.sqrt(2 * math.log(40) / len(paired))
    bounds = [round(100 * max(-1, gain - radius), 3), round(100 * min(1, gain + radius), 3)]
    require(bounds == expected["hoeffding_95_pp"], "Hoeffding interval differs")
    print(f"Verified {len(rows)} eligible dialogues, {probes} probes, "
          f"{paired.count(1)} paired wins, {paired.count(-1)} losses")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("files", nargs="*", type=Path)
    args = parser.parse_args()
    expected = json.loads((ASSETS / "replication.json").read_text())
    table = (ASSETS / "decisions.csv").read_text()
    if args.binary or args.files:
        if not (args.binary and args.files):
            parser.error("supply both --binary and the input files for replay")
        require(rebuild(args.files, args.binary.resolve(), expected) == table, "decisions differ")
    recount(table, expected)


if __name__ == "__main__":
    main()
