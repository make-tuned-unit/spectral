# Checking workflow decisions against recorded experience

30 December 2026 · [Original replay](AGENT_MEMORY_REPLAY.md) · [Measured results](assets/workflow-replay)

On ABCD development conversations, Spectral now explains the evidence for
a named workflow record in [69–79 µs at the median](#inspecting-an-earlier-decision-faster).
An [optional selector](#how-to-recover-a-missing-alternative) kept the first
choice fixed and raised top-three recall for repeated actions from 68.61%
to 78.83%. Both experiments used the public workflow index.

With time to inspect 737 of 3,684 decisions, the new review queue **flagged
359 of the 523 wrong next actions**. Checking the closest calls between the
top two actions flagged 337. The queue caught 60 of 81 errors on repeated
actions, up from 51. It also sent 378 correct decisions for review.

Use this as an experimental way to allocate review time. The workflow engine
still offers its original actions, alternatives and witnesses. A reviewer
can inspect a source with `WorkflowCursor::explain` or use the frozen turn's
`WorkflowEvidence::explain`. Only a real observation may advance the cursor.

## What the same review budget bought

The queue reorders cases to inspect, leaving the proposed action unchanged.
This measures errors **remaining outside review**. We did not assume that
a reviewer would correct the cases they saw.

| Decisions reviewed | Left unreviewed | Errors left, close calls | Errors left, queue | Extra errors flagged | Extra repeat errors flagged |
|---:|---:|---:|---:|---:|---:|
| 737 | 2,947 | 186 | 164 | 22 | 9 |
| 368 | 3,316 | 304 | 291 | 13 | 3 |
| 184 | 3,500 | 406 | 399 | 7 | 8 |

At 368 reviews the queue caught 41 errors missed by the prior rule and
missed 28 that it caught. At 184 reviews one fewer new-action error was
flagged. The comparison uses the same number of reviews for both rules at
each cut, with ties settled by opaque query ID.

Results are encouraging but uncertain. Across the three review budgets, the
reductions in errors per 100 decisions were 0.60, 0.35 and 0.19 respectively.
Paired 95% intervals for those individual cuts were [0.22, 1.01],
[−0.11, 0.82] and [−0.36, 0.78]. After accounting for all three comparisons
the simultaneous intervals were [−0.01, 1.20], [−0.25, 0.96] and [−0.41, 0.79].
All include zero. We drew 10,000 paired samples of the 1,004 development
conversations with seed 20261220. These intervals condition on the fitted
scores and chosen review sets. They do not cover training variation.

## What still goes wrong

These are correct first actions. “Shortlist” counts a correct action anywhere
among the original top three. The rows overlap.

| Logged situation | Decisions | Labeled workflow | Logistic control | Experimental reranking | Shortlist |
|---|---:|---:|---:|---:|---:|
| All | 3,684 | 3,161 | 3,156 | 3,162 | 3,468 |
| New action | 3,547 | 3,105 | 3,099 | 3,107 | 3,374 |
| Any repeat | 137 | 56 | 57 | 55 | 94 |
| Same as latest | 92 | 43 | 41 | 45 | 71 |
| Return after a different action | 45 | 13 | 16 | 10 | 23 |
| Latest step had already repeated | 100 | 55 | 58 | 56 | 75 |
| No intervening observation | 678 | 526 | 516 | 528 | 616 |
| Unseen action prefix | 156 | 74 | 68 | 76 | 105 |

Reranking won 29 and lost 28 across all decisions. That is +0.03 points
with a paired 95% interval from −0.38 to +0.43. It **lost three returns**
on net and fell short of the repeat goal. We rejected it. For returns,
22 of 45 correct actions were absent from the shortlist entirely. Changing
the order of those three suggestions cannot recover these cases.

The same problem appears in training. Across five held-out folds the labeled
workflow got 25,173 of 29,190 decisions right (86.24%), including 522 of
1,257 repeats (41.53%). Logistic regression got 24,970 and 477 respectively.
The nearest BM25 match at the exact action prefix got 21,216 overall and
a last-action frequency control got 12,441. These are out-of-fold results
for the original readers. The review model was fitted on these folds, so
we report its comparison only on development.

## How to recover a missing alternative

Of the 216 decisions where the logged action was outside the three choices,
190 had a historical vote under the existing rules. There were multiple
supporting episodes for 178 and just one for 12. One more appeared only
after a later occurrence of the same step in a historical episode. The
remaining 25 transitions were absent. Of the 22 missing returns, 19 had a
vote, one appeared only later and two were absent. The training folds tell
a similar story, with 1,541 of 1,716 misses already supported.

This led to a follow-up experiment. Keep the labeled leader and its source.
Use the same two remaining slots to show other actions with recorded
evidence. The [experimental selector](../scripts/agent_memory/workflow_alternatives.py)
found the logged action in **3,499 of 3,684** shortlists (94.98%), up from
3,468 (94.14%). It recovered 61 and lost 30. It leaves first-choice accuracy
at 3,161 of 3,684.

| Logged situation | Decisions | Original top three | Rank fusion | Learned alternatives | Recovered | Lost |
|---|---:|---:|---:|---:|---:|---:|
| All | 3,684 | 3,468 | 3,484 | 3,499 | 61 | 30 |
| New action | 3,547 | 3,374 | 3,384 | 3,391 | 45 | 28 |
| Any repeat | 137 | 94 | 100 | 108 | 16 | 2 |
| Same as latest | 92 | 71 | 74 | 83 | 12 | 0 |
| Return after a different action | 45 | 23 | 26 | 25 | 4 | 2 |
| No intervening observation | 678 | 616 | 615 | 614 | 12 | 14 |
| Unseen action prefix | 156 | 105 | 106 | 112 | 13 | 6 |

The goal for this follow-up was at least five points more repeat recall,
no net loss on new actions and an overall increase. The observed repeat
gain was 10.22 points (68.61% to 78.83%). Most came from immediately
repeating the latest action. Returns remain hard. When no observation
separated two actions, the new list lost two on net.

Against the original list the overall difference was +0.84 percentage
points with a simultaneous 95% interval of [0.31, 1.38]. Against rank
fusion it was +0.41 [−0.13, 0.94]. For repeats the differences were
+10.22 [3.53, 16.91] and +5.84 [−0.85, 12.53]. Each interval accounts
for both comparisons within its row using the conversation bootstrap
described above. The rows overlap and the intervals do not adjust for
examining multiple subgroups or developing the method on this split.
The advantage over simple fusion remains uncertain. A fresh evaluation
is needed before changing the default.

### How nominations keep their evidence

The six workflow readers, logistic regression, BM25 and TF-IDF each nominate
up to three actions. Also consider actions already observed in the live
prefix. An action must have a historical continuation at the first occurrence
of the latest action in at least one episode. At the start it needs a
recorded first action. Multiple readers suggesting the same continuation
cannot add votes. A repeated action in the current query cannot provide its
own historical support.

The model trains on the 4,017 out-of-fold decisions where the original
leader was wrong. It uses the same optimization as the review model below.
Its inputs are positions in the nine lists, repeat and recency indicators,
whether an observation intervened and the historical vote count. The
[reciprocal rank fusion](https://cormack.uwaterloo.ca/cormack/cormacksigir09-rrf.pdf)
control sums `1 / (60 + rank)` over the same nine lists. Both use the same
eligible pool and break ties by order of nomination.

The `offer` command reads only inputs, predictions and a fit. It emits
opaque query IDs and source keys. A retained action keeps its original
source. A new action cites the first eligible example in archive order.
This establishes what followed the last action, without implying equal
context, a successful outcome or authorization to act. A separate pass
reconstructed eligibility directly from the action stream and verified
all 11,052 exported sources, the fixed leaders and the exact slot budgets.
[Detailed results](assets/workflow-replay/alternatives.json) include
the fit, file digests, wins, losses and intervals. The review queue and
this selector are separate offline experiments. Neither changes live turns.

## Inspecting an earlier decision faster

A successful `explain` took **69–79 µs at the median**, down from 237–366 µs
on this ABCD replay. The 95th percentile fell in each pair. These timings
measure the cost of inspecting the evidence for a named record after a
comparison. They do not measure an entire turn, initial recognition,
database load or model inference.

| Launch pair | Found, median µs | Found, p95 µs | Absent, median µs | Build, seconds | Process max RSS, MiB |
|---|---:|---:|---:|---:|---:|
| Original first | 358.1 → 78.5 | 3,887 → 365 | 74.6 → 3.7 | 18.01 → 14.24 | 272 → 293 |
| Candidate first | 366.3 → 75.0 | 2,013 → 343 | 74.8 → 3.4 | 14.45 → 10.60 | 385 → 302 |
| Original first | 237.1 → 68.9 | 1,477 → 309 | 45.9 → 3.0 | 8.40 → 10.57 | 464 → 369 |

Each measurement reads original → combined. Taking the median percentage reduction
across pairs gives **78.1%** for a found key, **83.0%** for its p95 and
**95.0%** for a miss at the median. This was a shared Apple M4 with other
work in progress. Build time increased in one pair and process memory
increased in another. These runs cannot establish a gain for either quantity.
Max RSS covers the entire process as reported by macOS `/usr/bin/time -l`.

### Where the time went

The first experiment sorted the positions of completed cases by source key
in states with at least 64 cases. A lookup can stop at the first equal key.
The original order still determines votes, ties and floating-point sums.
The new array uses four bytes per completed case plus a slice per state.
[This change alone](assets/workflow-replay/indexed.json) made misses much
faster, but the median reduction for hits was 14.89% with one slower pair.
Our threshold was 15%, improvement in at least two pairs, no repeated p95
regression over 10% and identical evidence.

Finding the case still left a scan of all episodes sharing each cue to say
how many took that branch. We now store that count for cues with at least
64 postings and at most one 32-bit counter per 32 postings. Each such cue
also needs a column offset and a slice. Rare cues and cues with many
branches retain the scan. Unfinished histories still count toward the
total and never vote for a named action. [The combined change](assets/workflow-replay/counted.json)
met the same threshold in a fresh set of pairs.

Each of the 12 launches produced the same digest across 11,052 explanations
and 3,684 misses. Separately, 29,472 workflow rankings and their support
records matched the parent revision byte for byte. The broader replay
also reproduced the 110,520 ranked lists from the 30 methods in the
[previous study](AGENT_MEMORY_REPLAY.md). See the
[verification record](assets/workflow-replay/verification.json).

## What counts as a repeat?

Use the actual actions in the observed prefix. If they were `open, check`
and the recorded next action was `open`, that decision is a **return**. If
it was `check`, it is a **same-action repeat**. Together these form the
repeat group. The label is used only after prediction. A different question
is what happened *after* a step had already repeated, when the prefix was
`open, check, open` and the next action was `close`. The earlier training diagnostic
with 895 decisions counted this observable prefix condition. The repeat
group instead depends on what happened next. The denominators differ.

The [ABCD conversations](https://aclanthology.org/2021.naacl-main.239/) supply
the observation and action sequence. We measure the next logged action given
the true prefix. This is a separate task from the paper's full action state
tracking and dialogue evaluation. Matching an action cannot establish that it
was authorized or that it worked.

## How a case gets flagged

Each of 8,034 training conversations belongs to one of five folds using the
opaque episode ID modulo five. Hold out the entire conversation. Build the
regular public workflow index on the other four folds. At each action in a
held-out conversation, submit only earlier observations and actions. In each
eligible historical episode the first matching position still has one vote.
The verifier reconstructs votes, unfinished runs and the cited action's
position independently. A predicted branch must have a historical witness.

For each supported top-three candidate, a small logistic model learns whether
its action matched the logged one. The 24 inputs describe rank, direct and
projected support, competing scores, case counts, path alignment, recent
observations and whether the proposed action already occurred. The model sees
no action vocabulary, conversation text, case identifiers or future events.
It uses eight deterministic passes of AdaGrad on the out-of-fold predictions.
Its outputs are relative scores. The evaluation checks two distinct uses.

- **Review.** Keep the original leaders. Sort the batch by their scores,
  putting unsupported cases first for review. Compare with prioritizing the
  closest runner-up scores. Hold the number of accepted decisions fixed.
- **Reranking.** Pick the highest-scoring candidate from the same shortlist.
  No new action can enter. The development goal was five points more on
  repeated targets, no net loss on new targets and higher overall accuracy.

The [fit](assets/workflow-replay/training.json) includes the training inventory,
five prediction digests, fold totals aggregated across the original readers,
and weights. The [evaluation](assets/workflow-replay/evaluation.json) includes
the full breakdown. The two uses share one fit. This is a development study
on a previously examined split. The reserved split stayed closed.

## How to reproduce it

Start from the [prepared development inputs](internal/AGENT_MEMORY_PROTOCOL.md)
and an empty output directory. No embeddings, model API or reserved data are
needed. Use the same release binary for all action comparisons.

```sh
set -eu
umask 077
S=scripts/agent_memory
DATA="$STUDY/data/abcd-dev"
OUT=$(mktemp -d "$STUDY/workflow.XXXXXXXX")
export CARGO_TARGET_DIR="$OUT/build" CARGO_INCREMENTAL=0
export CARGO_PROFILE_RELEASE_OPT_LEVEL=2 CARGO_PROFILE_RELEASE_LTO=false
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
cargo build --locked --offline --release -p spectral-bench-accuracy --example agent_memory
BIN="$CARGO_TARGET_DIR/release/examples/agent_memory"
python3 -B "$S/workflow_folds.py" "$DATA" "$OUT/folds"
for fold in 0 1 2 3 4
do
  DIR="$OUT/folds/$fold"
  "$BIN" abcd "$DIR/inputs" "$DIR/predictions.jsonl" --run both --no-vectors --action-margins
done
python3 -B "$S/workflow_confidence.py" train "$OUT/folds" > "$OUT/training.json"
"$BIN" abcd "$DATA/inputs" "$OUT/dev.jsonl" --run both --no-vectors --action-margins
python3 -B "$S/workflow_confidence.py" review "$DATA/inputs" "$OUT/dev.jsonl" \
  "$OUT/training.json" > "$OUT/review.json"
python3 -B "$S/workflow_confidence.py" evaluate "$DATA" "$OUT/dev.jsonl" \
  "$OUT/training.json" > "$OUT/evaluation.json"
python3 -B "$S/workflow_alternatives.py" train "$OUT/folds" > "$OUT/selector.json"
python3 -B "$S/workflow_alternatives.py" offer "$DATA/inputs" "$OUT/dev.jsonl" \
  "$OUT/selector.json" > "$OUT/offers.json"
python3 -B "$S/workflow_alternatives.py" evaluate "$DATA" "$OUT/dev.jsonl" \
  "$OUT/selector.json" "$OUT/offers.json" > "$OUT/alternatives.json"
```

The review command needs only the inputs, predictions and fit. It returns
opaque query IDs in review order. The history digest must match the fit.
Do not use the supplied weights on another archive. Keep all records, queues
and predictions local. To replay the selector without fitting it again,
use [the saved model](assets/workflow-replay/alternatives.json) as the
model argument to `offer`. The file contains the weights and reader order.
Only these fields and the training history digest are read at selection time.

### Timing protocol

Use Rust 1.97.1, Python 3.15.3 and the release settings above. For the original
lookup, build the same driver in a separate working copy with
`crates/spectral-ingest/src/sqlite_store/encounter/workflow.rs` and
`workflow/features.rs` from `7262c22c46823533b88bd9ba184721477861dd27`.
For the key-only comparison restore just `workflow/features.rs` from that
revision. Each process builds a fresh public index over 176,434 records.
For each observed prefix, the driver asks the live cursor to explain the
strongest witness for each of the first three supported branches, then
looks up a known absent key. Timing includes materializing the cues.
It excludes opening the database, building the index, comparing actions and
digesting explanations. Index build time is recorded separately.

Run three original and candidate pairs on identical inputs, original first
in pairs 1 and 3. Use a fresh directory for each comparison. With
`ORIGINAL` and `CANDIDATE` set to the two executable paths, use the following.

```sh
RUN=$(mktemp -d "$OUT/timing.XXXXXXXX")
for pair in 1 2 3
do
  order="original indexed"
  if [ "$pair" = 2 ]; then order="indexed original"; fi
  for arm in $order
  do
    exe=$ORIGINAL
    if [ "$arm" = indexed ]; then exe=$CANDIDATE; fi
    /usr/bin/time -l "$exe" workflow-cues "$DATA/inputs" "$RUN/$pair-$arm.jsonl"
  done
done
python3 -B "$S/workflow_speed.py" "$RUN"
```

The memory option `-l` is specific to macOS. Omit `/usr/bin/time -l` elsewhere.
The driver checks that cue contributions sum to each witness similarity.
The timing scorer requires identical digests of the ordered query IDs,
source IDs, support counts, complete cue lists and absent-key results. The
digests use Rust debug formatting within a fixed toolchain. They are a
comparison aid, with no long-term serialization guarantee.
