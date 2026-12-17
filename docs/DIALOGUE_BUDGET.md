# How quickly can Spectral select a conversation excerpt?

**16 December 2026.** With a six-message limit and related messages
grouped into episodes, median selection time fell from 99.21 to 18.58 µs.
An independent repeat on the same Mac measured 84.71 to 17.08 µs. This
times the SQLite selection step **after** ranking. It excludes ranking,
delivery, rendering and inference.

The [selector](../crates/spectral-ingest/src/sqlite_store/encounter/dialogue.rs)
used to load and validate up to 40 hits before applying either budget.
It now reads the next two valid hits, then the previous and next messages
of the earliest pending anchor. It stops once the message or byte budget
is full. The queue holds anchor metadata, and owned text moves into the
result. A long message that would exceed the byte budget can still lead
to a short answer. A stale match cannot act as an anchor.

## Two runs on the same machine

Each time below is the median of four process medians in microseconds.
Reduction is the percentage decrease in time, calculated before rounding.

| Episodes | Limit | Before | After | Reduction | Repeat before | Repeat after | Reduction |
|---|---:|---:|---:|---:|---:|---:|---:|
| Isolated | 1 | 88.77 | 7.46 | 91.6% | 83.27 | 4.77 | 94.3% |
| Isolated | 6 | 92.88 | 14.65 | 84.2% | 120.92 | 15.75 | 87.0% |
| Isolated | 12 | 90.94 | 41.87 | 54.0% | 96.50 | 44.19 | 54.2% |
| Isolated | 40 | 145.52 | 99.21 | 31.8% | 143.88 | 137.54 | 4.4% |
| Grouped | 1 | 109.33 | 4.48 | 95.9% | 110.38 | 4.71 | 95.7% |
| Grouped | 6 | 99.21 | 18.58 | 81.3% | 84.71 | 17.08 | 79.8% |
| Grouped | 12 | 136.29 | 41.21 | 69.8% | 134.83 | 28.86 | 78.6% |
| Grouped | 40 | 139.06 | 98.79 | 29.0% | 137.44 | 96.98 | 29.4% |

The [fixture](../crates/spectral/examples/dialogue_budget.rs) stores
120 records. Every third record matches. All 40 ranked hits are available
before the timer starts. Isolated records have distinct episode IDs.
Grouped episodes contain 12 consecutive messages. The byte limit is
6,000. Each process checks one reference selection, warms up eight times
and measures 201 calls per case. Each call rechecks the live rows.
After timing, its full output must equal the reference.

One run starts eight processes sequentially in the order ABBA BAAB, where
A is the earlier implementation. The [comparison script](../scripts/compare_dialogue_budget.py)
independently computes the expected keys and anchor links for every case.
Both runs shared the machine with other work. When the limit is 40 and the
records are isolated, all 40 candidates still need validation. The size
of the timing change there was particularly sensitive to load.

## Check the evidence

The [first archive](assets/dialogue-budget.zip) and [repeat](assets/dialogue-budget-repeat.zip)
contain per-call nanoseconds, selected keys and anchor keys. Run from
the repository root with Python 3.10 or later.

```sh
python3 -B scripts/compare_dialogue_budget.py docs/assets/dialogue-budget.zip
python3 -B scripts/compare_dialogue_budget.py docs/assets/dialogue-budget-repeat.zip
```

The [source patch](assets/dialogue-budget.patch) records the change from
the measured baseline. For a fresh comparison use two disposable copies
of this revision. In the baseline copy only, run
`git apply -R docs/assets/dialogue-budget.patch`. Build both copies
with the same flags and separate target directories.

```sh
CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
CARGO_PROFILE_RELEASE_OPT_LEVEL=2 cargo build --release --locked \
  -p spectral --no-default-features --example dialogue_budget
python3 -B scripts/compare_dialogue_budget.py new-run.zip \
  --before ../baseline/target/release/examples/dialogue_budget \
  --after target/release/examples/dialogue_budget
```

Local builds used an offline nine-crate workspace with the two external
benchmark crates, Criterion and optional FastEmbed excluded. The edited
Rust sources matched the working tree. Neither run establishes a latency
guarantee on other machines.

## Checks on real conversations

Replaying [LoCoMo and QMSum](EVIDENCE.md) reproduced the complete saved
rows byte for byte for 1,438 and 244 questions respectively. A separate
live check delivered all 320 temporal LoCoMo questions through
[`deliver_cited_dialogue`](AGENT_TURN.md). The same 1,920 source positions
appeared in the same order. The rendered statements and dates matched the
original sessions. No use events were recorded. The
[delivery check](../scripts/check_dialogue_citations.py) uses a temporary
brain and requires no model. The [reader study](RETRIEVAL_ANSWERS.md#verify-the-live-path-or-generate-fresh-replies)
includes the command and the separate answer-quality results.
