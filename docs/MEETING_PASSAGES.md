# Finding supporting passages in meetings

**16 December 2026.** With the same limits of 40 messages and 6,000 source
bytes, Spectral recovered **1,512 of 13,443 annotated turns** on QMSum
validation. The previous Dialogue selector found 1,367. Questions with
no evidence fell from 27 to 15. On the previously examined test set,
coverage rose from 1,602 to 1,765 of 13,322 turns.

The largest clear contributions came from reading nearby turns together
and using Spectral's recognition keys. The choice of initial search
engine remains unresolved. The new selector uses fewer bytes and more
messages on average and takes longer to run. It stays opt-in.

[Protocol and hashes](internal/MEETING_PASSAGES_PROTOCOL.md) ·
[Validation](meeting-passages-val.json) · [Test](meeting-passages-test.json) ·
[Weights and replay data](assets/meeting-passages.zip)

## What the experiment measures

Use the [QMSum release](https://github.com/Yale-LILY/QMSum/tree/83d7768c1f2b4dfeb091385d3dc7e239b8e5bb7e/data/ALL/jsonl)
and every specific question in each split. The [original task](https://aclanthology.org/2021.naacl-main.472/)
asks for a summary. Here we measure the supporting material delivered to
a reader. These results establish neither summary quality nor leaderboard rank.

Train on 1,095 questions from 162 meetings. Choose the features and packing
rule inside that split. Freeze the code, rankings and models before running
the selectors on validation and test. No exact transcript repeats across
splits. Validation is the first check on new meetings. Earlier experiments
used the test set, including [choosing one citation from six](CITATION_CHOICE.md).
The two experiments use different candidate lists.

For each question, count both endpoints of every annotated span and merge
overlaps when counting turns. **Coverage** divides total annotated turns
found by total annotated turns required across questions. **Reached** counts
annotated spans with at least one selected turn. **Misses** counts questions
with no annotated turn selected. Each speaker label and a newline count
towards the UTF-8 source budget. Citation numbers and calendar hints are extra.

## Results at 40 messages

Validation has 237 questions, 248 spans and 35 meetings.

| Selection | Found | Coverage | Reached | Misses | Mean turns | Mean bytes |
|---|---:|---:|---:|---:|---:|---:|
| `balanced` | 1,048 | 7.80% | 227 | 18 | 26.2 | 5,443.5 |
| `bm25` | 1,078 | 8.02% | 229 | 16 | 26.9 | 5,391.1 |
| `bm25_window` | 1,360 | 10.12% | 216 | 28 | 31.8 | 4,809.7 |
| `dialogue` | 1,367 | 10.17% | 218 | 27 | 31.0 | 4,875.1 |
| `individual` | 1,389 | 10.33% | 228 | 18 | 34.5 | 4,472.6 |
| `literal` | 1,400 | 10.41% | 221 | 25 | 31.2 | 4,871.9 |
| `ranked` | 1,801 | 13.40% | 203 | 41 | 34.8 | 3,845.8 |
| `bm25_neighborhood` | 1,506 | 11.20% | 229 | 17 | 34.1 | 4,146.1 |
| `neighborhood` | 1,512 | 11.25% | 232 | 15 | 34.2 | 4,160.9 |
| `capped` | 1,413 | 10.51% | 229 | 18 | 30.1 | 3,718.7 |

Test has 244 questions, 286 spans and 35 meetings.

| Selection | Found | Coverage | Reached | Misses | Mean turns | Mean bytes |
|---|---:|---:|---:|---:|---:|---:|
| `balanced` | 1,199 | 9.00% | 259 | 17 | 28.6 | 5,601.0 |
| `bm25` | 1,197 | 8.99% | 257 | 19 | 29.4 | 5,543.9 |
| `bm25_window` | 1,593 | 11.96% | 242 | 27 | 33.0 | 4,838.8 |
| `dialogue` | 1,602 | 12.03% | 249 | 23 | 32.7 | 4,941.6 |
| `individual` | 1,585 | 11.90% | 258 | 16 | 35.1 | 4,464.5 |
| `literal` | 1,679 | 12.60% | 253 | 19 | 32.9 | 4,838.8 |
| `ranked` | 2,238 | 16.80% | 235 | 29 | 35.3 | 3,740.9 |
| `bm25_neighborhood` | 1,796 | 13.48% | 255 | 18 | 34.7 | 3,994.5 |
| `neighborhood` | 1,765 | 13.25% | 257 | 18 | 34.7 | 4,044.0 |
| `capped` | 1,685 | 12.65% | 252 | 22 | 32.1 | 3,748.9 |

Dialogue interleaves Balanced hits with immediate neighbors. `bm25_window`
does the same with BM25 hits. `neighborhood` uses the learned model with
Spread. `ranked` uses the same scores without encouraging breadth. It
recovers more turns but misses all evidence on 41 validation questions.
On test, plain Balanced reaches 259 spans, two more than Spread.

### Which parts helped?

Differences below are percentage points of turn coverage at 40 messages,
with paired 95% percentile intervals. Sample whole meetings with replacement
10,000 times using seed 421. Only the first comparison was the primary
outcome. The other comparisons are diagnostic and have no adjustment for
multiple testing.

| Change | Validation | Test |
|---|---:|---:|
| Dialogue to neighborhood | +1.079 [+0.435, +1.867] | +1.224 [+0.315, +2.249] |
| Add nearby evidence to individual features | +0.915 [+0.340, +1.639] | +1.351 [+0.609, +2.284] |
| Replace literal tokens with recognition keys | +0.833 [+0.287, +1.460] | +0.646 [+0.139, +1.274] |
| Replace BM25 anchors with Balanced for the same model | +0.045 [−0.299, +0.403] | −0.233 [−0.593, +0.078] |
| Dialogue to neighborhood capped at actual usage | +0.342 [−0.201, +0.890] | +0.623 [−0.248, +1.507] |

Coverage improved in 24 of 35 meetings on each split. On validation,
107 questions gained turns and 67 lost turns. On test, 109 gained and
80 lost. The proportion of spans reached rose by 5.645 points on
validation [+2.024, +9.362] and 2.797 on test [−0.784, +6.050].

The `capped` check uses each question's actual Dialogue message count
and byte usage as ceilings. It skips records that no longer fit, without
searching beyond the original selection. Neither interval rules out zero
under these tighter constraints. The contribution of extra messages matters
when interpreting the common-budget result.

### A reader with room for six messages

| Split | Selection | Found | Reached | Misses | First source relevant |
|---|---|---:|---:|---:|---:|
| Validation | Dialogue | 370 | 144 | 96 | 76 |
| Validation | Neighborhood | 408 | 175 | 66 | 86 |
| Test | Dialogue | 436 | 181 | 74 | 90 |
| Test | Neighborhood | 497 | 201 | 55 | 113 |

Both use the same 6,000-byte ceiling. A separate live six-message request
agreed with the prefix of each longer neighborhood delivery. On test,
BM25 anchors with the same selector found 500 turns and reached 205 spans.

## Use the selector

Extract `models/neighborhood.model` from the [archive](assets/meeting-passages.zip)
and load its bytes once with `PassageModel::from_bytes`. The 249-byte model
stores a version, feature choice and 44 quantized coefficients. It requires
no external inference service.

```rust
use spectral::{
    turn::passages::{PassageModel, PassagePacking},
    Brain, CalendarMode, CitedContext, TurnRequest, Visibility,
};

pub fn meeting(
    brain: &Brain,
    query: &str,
    model: &PassageModel,
) -> Result<CitedContext, spectral::Error> {
    let request = TurnRequest::query(query, Visibility::Public);
    let (_, block) = brain.prepare_turn(&request)
        .with_passages(model, PassagePacking::Spread)
        .deliver_cited_dialogue(40, 6000, CalendarMode::WithHints)?;
    Ok(block)
}
```

The last reply or passage selector configured on the plan wins. The default
delivery is unchanged. For a live [agent turn](AGENT_TURN.md), the store
rechecks up to 40 direct hits and reads at most eight visible turns on each
side in the same episode. Ambiguous timestamps stop expansion. Undated or
truncated episodes supply no inferred adjacency. An overlapping source
appears once. Its own direct hit takes precedence, then the closest anchor,
breaking ties by rank. A neighbor retains its source ID and `via`, with
no feedback credit. Rebuild a delivery if visibility changes.

The individual model scores source rank, distance, speaker, word matches
and local rarity. The neighborhood model also uses matching terms and
direct hits within two and eight linked positions. The literal control
uses lowercase alphanumeric tokens. Each model trains on all candidate
turns with equal total weight per question. The target is membership in
an annotated span. Predictions receive no annotations, topic lists or
reference answers.

Spread favors direct hits by a factor of 1.5 on picks one and three of
each group of three. On those picks each previous selection discounts
nearby scores by 40% at distance one down to 5% at distance eight.
The second pick uses the original scores. Records exceeding the remaining
budget are skipped.

## Faster passage delivery

The model, candidate rules and byte budgets are unchanged. Recognition
now passes keys to the ranker as it reads each turn. It borrows unchanged
stems, skips stemming discarded stopwords and keeps the full token stream
for fingerprinting. The database still checks visibility and validity
inside the same transaction. It avoids extracting fractional seconds from
whole-second timestamps and converts the open-ended expiration time once
per snapshot.

On an Apple M4, median time for the full cited delivery fell **32% on
validation and 30% on test**. All 1,924 deliveries matched the archived
source positions and anchor links. A fresh fit reproduced every coefficient
for all three models. Independent batch predictions matched all five learned
orders for every question, including the literal and BM25 controls.

Two checks covered the shared paths. The original and revised recognition
code agreed on normalized tokens, content keys, landmark positions and
anchor flags, pair hashes, run hashes and their labels across 130,753
QMSum messages and queries plus 100,000 generated Unicode and suffix
cases (2,835,509 tokens). A fresh [reply replay](REPLY_RANKING.md) also
reproduced all seven archived files and the results report byte for byte
across 1,438 LoCoMo and 244 QMSum questions.

| Split | Measurement | Median before → after (ms) | p95 before → after (ms) | Median paired saving (ms) | Faster pairs |
|---|---|---:|---:|---:|---:|
| Validation | Delivery | 3.87 → 2.64 | 7.66 → 6.09 | 1.025 | 423 / 474 |
| Validation | Windows | 1.10 → 0.75 | 2.51 → 1.86 | 0.309 | 413 / 474 |
| Validation | Ranking | 1.04 → 0.41 | 2.59 → 0.93 | 0.610 | 473 / 474 |
| Test | Delivery | 3.47 → 2.44 | 6.02 → 4.70 | 0.970 | 483 / 488 |
| Test | Windows | 1.06 → 0.74 | 1.59 → 1.22 | 0.312 | 473 / 488 |
| Test | Ranking | 1.02 → 0.40 | 2.55 → 0.83 | 0.610 | 488 / 488 |

Each executable built its own local brain from identical unlabelled input.
For every question we timed plan creation through numbered delivery,
including retrieval. The benchmark ran the two builds consecutively,
alternated which went first and reversed that order for a second pass.
It checked all sources, direct feedback keys and links after the timer.
Windows and ranking are separate warm repeats on the same hits. They
help locate the gains and should not be summed. Indexing and process
startup are outside the timer.

The median of the paired savings differs from subtracting the two medians.
Resampling 35 whole meetings per split, preserving both passes, gave
95% intervals of 0.905–1.244 ms on validation and 0.853–1.074 ms on test
(10,000 draws, seed 421). These intervals describe meeting variation on
this machine. They do not capture differences in hardware or other load.

[Raw pairs, summaries and baseline patch](assets/meeting-latency.zip)
include a manifest with the source hashes. Each line of the measurement
files gives the question ID and two passes, each with before and after
arrays of delivery, window and ranking times in nanoseconds.

### Repeat the timing comparison

Use two separate source directories at the version named by the manifest.
Apply `baseline.patch` with `git apply` **only in a disposable copy** for
the earlier version. It restores the original four implementation files,
including the two named by the frozen protocol. Both trees use the same
`passage_timing` example and the same `models/neighborhood.model`.
Build in each tree with separate target directories. The local run used
Rust 1.97.1, an offline workspace of nine core crates, and the following
release settings.

```sh
CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
CARGO_PROFILE_RELEASE_OPT_LEVEL=2 CARGO_INCREMENTAL=0 \
cargo build --release --locked --no-default-features -p spectral --example passage_timing
```

Set `BEFORE` and `AFTER` to the two executable paths and `MODEL` to
the extracted model. Use an empty output path for each run.

```sh
for split in val test
do
    python3 -B scripts/meeting_timing.py --corpus "bench-output/$split.jsonl" \
        --before "$BEFORE" --after "$AFTER" --model "$MODEL" \
        --out "bench-output/$split-timings.jsonl"
done
```

### What extra time does the selector cost?

In the optimized build, selecting meeting passages adds **about 1 ms**
over ordinary Dialogue on this workload. These two runs compare modes
within each build. System load differed between runs. Use the paired
build comparison above to estimate the optimization's effect.

On the test meetings, time from plan creation through numbered delivery,
including retrieval. Models and brains were already open. Each question
ran twice in each mode, switching which mode went first by question and
reversing order for the second pair. In each run all 976 source lists
matched their scored orders. Other work was running on this Mac.

| Pass | Dialogue median / p95 | Neighborhood median / p95 | Median paired increase |
|---|---:|---:|---:|
| Original first | 2.64 / 5.42 ms | 5.93 / 10.58 ms | 3.08 ms |
| Original second | 2.45 / 6.68 ms | 5.72 / 10.04 ms | 3.02 ms |
| Optimized first | 1.51 / 3.51 ms | 2.59 / 5.45 ms | 0.99 ms |
| Optimized second | 1.41 / 3.07 ms | 2.46 / 5.07 ms | 1.02 ms |

The [original](meeting-passages-time.json) and
[optimized](meeting-passages-current.json) measurements record execution
order and nanoseconds. The p95 is the nearest rank among 244 queries per pass.

## Reproduce the results

With Python 3.10 or newer, run `python3 -B scripts/test_meeting_passages.py`
from the repository root to check the archive and recompute both reports
offline. The archive contains positions, costs, span endpoints, rankings
and models. It omits transcript text.

For a new fit and live replay, put the three original files named
`train.jsonl`, `val.jsonl` and `test.jsonl` in `bench-output`. Each
meeting uses one public episode with a synthetic clock in transcript
order. The scorer compares an independent reconstruction with live
delivery before applying the evidence annotations.

```sh
set -e
cargo build --release --locked --no-default-features -p spectral \
    --example evidence_replay --example meeting_passages
bin="${CARGO_TARGET_DIR:-target}/release/examples"
d="$(mktemp -d)"
python3 -B scripts/meeting_inputs.py --corpus bench-output/train.jsonl \
    --ranks "$d/train.ranks" --replay "$bin/evidence_replay" \
    --binary "$bin/meeting_passages" --out "$d/models"
for s in val tst
do
    label=val
    if [ "$s" = tst ]
    then
        label=test
    fi
    corpus="bench-output/$label.jsonl"
    python3 -B scripts/meeting_inputs.py --corpus "$corpus" --ranks "$d/$s.ranks" \
        --replay "$bin/evidence_replay" --binary "$bin/meeting_passages" \
        --models "$d/models" --out "$d/$s"
    python3 -B scripts/meeting_score.py --corpus "$corpus" --ranks "$d/$s.ranks" \
        --models "$d/models" --run "$d/$s"
    cmp "$d/$s/report.json" "docs/meeting-passages-$label.json"
done
```

To reuse the recorded anchor lists, extract `*.ranks` from the archive
into the fresh temporary directory and omit both `--replay` options.
The test list matches the [earlier reply study](REPLY_RANKING.md)
byte for byte. A second fit and replay with the same anchors reproduced
all three models, the selected positions, live deliveries and both reports.
