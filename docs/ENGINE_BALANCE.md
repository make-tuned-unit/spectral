# What each layer contributes to Harmony

30 December 2026 · [Replayed measurements](assets/engine-balance.json) ·
[Design principles](VISION.md)

At six messages and 6,000 UTF-8 bytes, full Harmony recovered **702 of 886**
annotated messages on the development replay, compared with **667** using its
lexical control. Turning off any one of five layers reduced coverage. Some
questions still favored the simpler search.

The optimization preserved all **3,500** query and configuration results from
`eb58eb7e63012f9bd28355b7b53b8b46ea51502a`. The comparison checks delivered
keys, their order and text, match explanations including scores and witnesses,
and search telemetry. The improvement over that commit was in repeated lookup
time. The quality difference below compares settings available in **both** builds.

## Which evidence made it into the budget?

Each row uses the same 470 answerable histories. “First” counts questions with a
labeled message at rank one. “Complete” counts questions with every annotated
message in the delivery. The last two columns count questions where full
Harmony retrieved more or fewer annotated messages than the setting in that row.

| Setting | Messages / 886 | First / 470 | Complete / 470 | Full won | Full lost |
|---|---:|---:|---:|---:|---:|
| Full | 702 | 297 | 354 | — | — |
| Without spectrogram scoring | 688 | 283 | 345 | 17 | 3 |
| Without constellation pairs | 698 | 293 | 351 | 11 | 8 |
| Without ACR | 693 | 290 | 349 | 11 | 2 |
| Without concept bridges | 697 | 293 | 350 | 8 | 3 |
| Without episode diversity and facet coverage | 700 | 294 | 352 | 3 | 1 |
| Lexical control | 667 | 277 | 335 | 40 | 6 |

Full Harmony added 42 labeled messages and lost seven relative to the lexical
control. Among those 42, 14 survived every single switch, 16 depended on one
switch and **12 disappeared under two or more separate switches**. Four of the
12 disappeared when disabling either ACR or spectrogram scoring alone. Counting
each lost message once per layer would give duplicate credit. These are effects
on the selected set, which can include a competing message moving up.
Disabling spectrogram scoring leaves profile features used in ACR seed selection
available.

### What changed in the engine

- Resolve a candidate against the visible conversation index once. Reuse its
  profile, time, speaker, episode, evidence digest and byte cost through ranking
  and packing. A borrowed view ties those values to one snapshot.
- ACR keeps one table of borrowed terms. Count a term once per seed. Rare terms
  and adjacent pairs use the first five seeds. Pointwise mutual information
  still uses the larger pool, including later seeds.
- Constellation matching borrows distinct query stems and cached variants and
  copies the landmark names for selected pairs. Scoring weights, evidence
  thresholds and persistent storage are unchanged.

## How fast was the same search?

Each pair used every 25th history from offset zero, 20 prepared indexes and 51
repeated full searches per index. The order alternated, starting with the parent.
The timing criterion set before the pairs was a lower warm median in all five
pairs and a median paired reduction of at least 10%. Each row pools 1,020 calls
per build. The reduction is the median of five percentages computed before
rounding.

| Pair | Parent median, µs | New median, µs | Parent p95, µs | New p95, µs |
|---|---:|---:|---:|---:|
| 1 | 317.9 | 271.2 | 1,119.5 | 1,312.8 |
| 2 | 243.0 | 193.1 | 1,091.2 | 1,092.6 |
| 3 | 243.7 | 204.0 | 1,503.5 | 1,144.9 |
| 4 | 223.1 | 182.7 | 1,164.3 | 1,011.5 |
| 5 | 217.9 | 190.3 | 983.9 | 769.1 |

Median warm time fell in all five pairs, by **16.30%** across pairs. The p95
fell in three pairs and rose in two, with a median reduction of 13.12%.
Index construction took **18.05% longer** and the first query on a prepared
index took **6.77% longer** by the same statistic. These wall times include
scheduling delays on a shared Apple M4. They exclude database population and
output checks. This measures repeated search for the same query. A first
lookup or a complete agent turn can have very different costs.

A separate diagnostic sampled every tenth history, 50 in all. A counting
allocator around Rust's system allocator showed an identical number of
allocation and reallocation calls per build for all 50 indexes. Median calls
per first search fell from 2,575 to 1,822 and per warm search from 1,917.5 to
1,251 (three repeats per history). This counts calls, excluding allocations
inside SQLite. It does not measure peak bytes.

With process CPU time in a separate run (new, parent, parent, new), the warm
median fell from 329 to 249 µs across 3,100 calls per build. The median first
search went from 2.413 to 2.489 ms, and construction from 16.261 to 15.581 ms.
These follow-up probes replaced the driver's timer locally. The checked-in
driver and JSON report use wall time only. All diagnostic deliveries matched.

## Scope

The [LongMemEval](https://github.com/xiaowu0162/LongMemEval) replay uses the
[cleaned S histories](https://huggingface.co/datasets/xiaowu0162/longmemeval-cleaned)
already exposed for development. The [adapter](../scripts/agent_memory/transfer.py)
assigns opaque message and episode IDs. The [driver](../crates/spectral/examples/engine_balance.rs)
sees only inputs. It loads 246,750 messages into 500 independent temporary
databases as public rows, in source order, one second apart from 1 January 2020
with a read clock 30 days later. The artificial dates support ordering only.
The [scorer](../scripts/compare_engine_balance.py) includes both speakers and
excludes 30 abstention questions from recall. All 500 enter the equality check.
The digest covers key and content bytes plus the Rust debug representations of
the matches and telemetry, so a formatting change can also trigger a mismatch.

This is an evidence retrieval test on familiar data. It measures neither
generated answers nor the value of an agent's next action. There is no live
observation stream, learned outcome history, focus wing, populated knowledge
graph or embedding model in the replay. The [combined turn test](../crates/spectral/tests/harmony_integration.rs)
separately exercises a known fingerprint and a novel observation alongside
a spectrogram match, a paired landmark and a cross-episode ACR witness.
It checks that private copies and a conflicting private hint leave public
matches and recognition intact. That fixture tests correctness. It gives no
estimate of recognition latency.

## Reproduce

Use Python 3.10+ and the same Rust toolchain for both builds. Run from the
checkout containing this report with `SOURCE` pointing to
`longmemeval_s_cleaned.json`. Use a temporary copy for the parent because it
predates this example. The recorded run used Rust 1.97.1, default Spectral
features and a standalone Cargo driver with release optimization level 2
and no explicit LTO. The commands below use the workspace example with
comparable profile settings. Build layout, machine load and compiler versions
can change the time measurements.

```bash
set -euo pipefail
work=$(mktemp -d)
mkdir -p "$work"/{parent,old,new}
git archive eb58eb7e63012f9bd28355b7b53b8b46ea51502a | tar -xf - -C "$work/parent"
cp crates/spectral/examples/engine_balance.rs "$work/parent/crates/spectral/examples/"
python3 -B scripts/agent_memory/transfer.py "$SOURCE" "$work"
data="$work/transfer-dev"
export CARGO_PROFILE_RELEASE_OPT_LEVEL=2 CARGO_PROFILE_RELEASE_LTO=false
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
for arm in old new; do
  repo="$PWD"
  if [[ "$arm" == old ]]; then repo="$work/parent"; fi
  cargo build --release --locked --manifest-path "$repo/Cargo.toml" \
    --target-dir "$work/$arm/target" -p spectral --example engine_balance
  cp "$work/$arm/target/release/examples/engine_balance" "$work/$arm/run"
  "$work/$arm/run" "$data/inputs" 9 1 > "$work/$arm/all.jsonl"
done
for i in 1 2 3 4 5; do
  if (( i % 2 )); then order=(old new); else order=(new old); fi
  for arm in "${order[@]}"; do
    "$work/$arm/run" "$data/inputs" 51 25 > "$work/$arm/pair-$i.jsonl"
  done
done
python3 -B scripts/test_engine_balance.py
python3 -B scripts/compare_engine_balance.py "$data" "$work/new" --old "$work/old" --paired
```

Compare the manifest and delivery digests, counts and settings with the
[stored report](assets/engine-balance.json). Interpret timings on the
machine that produced them.
