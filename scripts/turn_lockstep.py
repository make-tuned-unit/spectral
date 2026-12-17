"""Run several replay processes in lockstep so background load hits every pass alike.

The binaries need docs/assets/turn-timing-harness.patch. Build the old reader in a
separate target directory with turn-timing-old-read.patch applied as well.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time

from association_run import SIZES, predict, split, training
from beir_replay import payload, require

# Balanced for position and for which pass goes immediately before.
ORDERS = ((0, 1, 3, 2), (1, 2, 0, 3), (2, 3, 1, 0), (3, 0, 2, 1))
PASSES = {"before": ("old", "stages", {}), "after": ("new", "stages", {}),
          "worker": ("new", "checkpoints", {}), "noauto": ("new", "stages", {"PROBE_AUTOCKPT": "0"})}


def run(args, name, number):
    docs, queries, train, test = split(args.data, name, False)
    data = json.dumps(payload(docs, queries, test)).encode()
    pairs = training(docs, queries, train, False)
    bins = {"old": args.old, "new": args.new}
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        model = tmp / "model"
        model.write_bytes(predict([args.new / "association_replay", "--recognition"], pairs))
        source = tmp / "training.json"
        source.write_text(json.dumps(pairs["examples"]))
        seed = args.out.parent / "seeds" / name
        seed.parent.mkdir(exist_ok=True)
        if not seed.exists():
            subprocess.run([args.old / "response_replay", "--title-stages", model, source], input=data, check=True,
                           stdout=subprocess.DEVNULL, env=dict(os.environ, PROBE_SEED_OUT=str(seed.resolve())))
        procs, gates, feeds = [], [], []
        for p, (which, mode, extra) in PASSES.items():
            folder = args.out / f"{name}-{number}-{p}"
            gate = tmp / p
            for end in (".in", ".out"):
                os.mkfifo(str(gate) + end)
            env = dict(os.environ, PROBE_GATE=str(gate), PROBE_OUT=str(folder) + ".wal", PROBE_SEED=str(seed.resolve()), **extra)
            with open(str(folder) + ".jsonl", "wb") as out:
                proc = subprocess.Popen([bins[which] / "response_replay", "--title-" + mode, model, source],
                                        stdin=subprocess.PIPE, stdout=out, env=env)
            feed = threading.Thread(target=lambda x=proc: (x.stdin.write(data), x.stdin.close()))
            feed.start()
            procs.append(proc)
            feeds.append(feed)
        for p in PASSES:
            done = open(str(tmp / p) + ".out", "rb", buffering=0)
            go = open(str(tmp / p) + ".in", "wb", buffering=0)
            require(done.read(1) == b"r", p + " not ready")
            gates.append((go, done))
        start = time.time()
        first = os.getloadavg()[0]
        for i in range(len(test)):
            for k in ORDERS[(i + number) % 4]:
                go, done = gates[k]
                go.write(b"g")
                require(done.read(1) == b"d", "pass stopped early")
                time.sleep(.02)
        seconds = time.time() - start
        for proc, feed in zip(procs, feeds):
            feed.join()
            require(proc.wait() == 0, "replay failed")
    print(json.dumps({"name": name, "round": number, "seconds": round(seconds, 1),
                      "load": [round(first, 1), round(os.getloadavg()[0], 1)]}), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("data", "old", "new", "out"):
        parser.add_argument("--" + arg, type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=4)
    parser.add_argument("--start", type=int, default=0)
    args = parser.parse_args()
    require((args.old / "response_replay").read_bytes() != (args.new / "response_replay").read_bytes(),
            "both readers are the same build")
    for number in range(args.start, args.start + args.rounds):
        for name in SIZES:
            run(args, name, number)


if __name__ == "__main__":
    main()
