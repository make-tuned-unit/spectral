# Harmony retrieval performance

The first retrieval built the index and returned memories faster on all
16 test histories in three paired runs. Median speedup was **3.25×** in
the first run, **3.64×** when we reversed which build went first and
**3.36×** after system load dropped. Median warm retrieval speedups were
**1.51×**, **1.43×** and **1.48×** respectively. Individual histories
showed more variation under load.

[Per-history timings and delivery digests](harmony-latency.csv) ·
[Runner and comparison instructions](../BENCHMARKING.md#offline-harmony-latency-and-delivery-checks)

## Paired latency

| Histories | Warm calls per history | First call, before → after | Warm call, before → after | Faster warm histories |
|---|---:|---:|---:|---:|
| 12 LongMemEval-S | 31 | 622 → 178 ms | 0.918 → 0.617 ms | 9/12 |
| 4 LongMemEval-M | 31 | 5,782 → 1,982 ms | 2.822 → 2.127 ms | 3/4 |
| Same 12 S, reversed order | 201 | 535 → 137 ms | 0.980 → 0.901 ms | 7/12 |
| Same 4 M, reversed order | 201 | 6,238 → 1,849 ms | 4.417 → 3.011 ms | 3/4 |
| Same 12 S, lower load | 101 | 132 → 40 ms | 0.685 → 0.462 ms | 12/12 |
| Same 4 M, lower load | 101 | 1,410 → 384 ms | 1.646 → 0.831 ms | 4/4 |

The table gives medians across histories. For each history, warm latency
is the median of repeated calls. The headline speedups take the median
of the individual before/after ratios across the 16 histories. Both
builds ran on the same busy Apple M4 using Rust 1.97.1 in release mode.
These are local wall-clock measurements. The sample is small and system
load varied considerably.

We took the first 12 S and four M histories from the first round-robin
shard of each [QA cohort](HARMONY_QA.md). Each build ran in its own process
for each history. We alternated the order between histories, then reversed
it for the longer run. The lower-load pass used the original order.
Both builds used full Harmony, the same blinded
turn fixtures, 40 results and a 200,000-byte limit. No reader, judge,
query expansion or embedding model ran. Timers exclude writing fixtures,
rendering text and comparing outputs.

We also checked a six-turn, 6,000-byte budget on four S histories and one M
history. Ordered deliveries matched in both runs. First retrieval improved
on all five. Warm results were mixed, with two of five faster in the short
run and five of five in the longer one.

## What changed

- Cognitive Spectrography matches the 19 groups of profile cues together
  using Aho–Corasick. Each phrase still counts once per group. Tests compare
  the matcher with individual phrase searches for Unicode word boundaries,
  repeated phrases and overlapping terms.
- Lexical search, constellation matching, persistent landmark lookup, ACR,
  the concept bridge and facet coverage reuse the same query tokens.
  The shared object holds no memory contents, scores or visibility decisions.
- The packer uses lexical rank and compact episode numbers to look up scores
  and diversity counts. Even an unlimited request allocates baseline flags
  only for actual candidates.
- Concept contributions accumulate in stem order. This fixes rounding
  variation and gives equal contributions a repeatable winning witness.
  The scoring weights, visibility checks, time cutoffs and ledger rules
  are unchanged.

## Replay of the QA histories

We saved the pre-change Harmony build from the working tree and compared
it with the optimized build on the same 500 S and 100 M inputs as the
[QA evaluation](HARMONY_QA.md). Both used the same release runner.
The M sample shares question IDs with S and has different histories.

| Check | S | M sample |
|---|---:|---:|
| Input turns across histories | 246,750 | 489,925 |
| Retrieved turns with identical ordered keys and text | 20,000 / 20,000 | 4,000 / 4,000 |
| Warm calls per build | 1,900 | 380 |
| Histories with varying baseline traces in the initial replay | 49 | 6 |
| Histories with varying optimized traces | 0 | 0 |

Each history got a first retrieval, then 11 repeats on the first shard
and three on each remaining shard. We compared a digest of the ordered
keys and raw text, plus a second digest that includes scores, attributions,
witnesses and telemetry. Changing machine load between the two complete
replays makes their wall times unsuitable for comparison.

For 12 histories, the optimized trace was absent from the initial baseline
samples. We reran only the old engine on those histories with 201 repeats
and checked the last two with 2,001 repeats. Every optimized trace was
observed in the old engine. These extra checks revealed four more histories
with variable baseline traces. The original paired counts above exclude
these targeted reruns.

## Reader context

The shared renderer now orders numbered turns numerically within a session
in both chronological and rank-ordered views. Sessions with mixed or opaque
keys retain lexical ordering. The earlier formatter could put turn 10
before turn 2. We confirmed at least one such inversion in 498 of 500 S
prompts and all 100 M prompts by matching archived session text back to
the retrieved turns. We excluded 12 session blocks that could not be
reconstructed exactly from the archived keys and source text.
On four S histories we also compared normal ingestion with the batch
fixture loader. Both paths produced the same corrected prompt and kept
the original retrieval order on all four.

The [existing QA grades](HARMONY_QA.md) describe the earlier prompts.
The effect of the corrected sequence on answer accuracy remains unmeasured.
The evaluator versions checkpoints for runs that can render numbered
turns. Use a fresh work directory to keep archived grades available.
