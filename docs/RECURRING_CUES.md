# Finding more sources without training judgments

**16 December 2026.** On the NFCorpus BEIR test set, recurring cues
raised mean recall@100 from **26.90% to 30.25%** over direct response
search. Spectral found 383 additional relevant question–source pairs
and lost 171, a net gain of 212. The second search cost about four
milliseconds at the median on this machine. Top-ten gains remain
uncertain. Use this option when coverage at depth matters and reliable
[explicit reviews](SCALED_REVIEWS.md) are unavailable.

[Decision record](internal/RECURRING_CUES_PROTOCOL.md) ·
[Results](recurring-cues.json) · [Rankings and votes](assets/recurring-cues.zip) ·
[Engine comparison](ENGINE_LIFT.md)

## What changed

A user can know part of the vocabulary of a topic. Spectral uses
terms that recur in the first matches to search again. For example,
two records about quartz might also mention amber. A third record
about amber could be relevant even if it never mentions quartz.
Repetition is a reason to look. It does not establish relevance or
agreement.

Only unlabelled questions and documents reach the reader. There is no
fitted vocabulary or training index. The evaluation uses training
judgments to measure source overlap after prediction. The baseline
is [response search](RESPONSE_SEARCH.md). Both policies route longer
statements to the same TF-IDF reader. Active counts second lookups.

| Split | Questions | Active | Direct nDCG@10 | Direct recall@100 | Cue nDCG@10 | Cue recall@100 |
|---|---:|---:|---:|---:|---:|---:|
| scifact-dev | 216 | 214 | 0.7091 | 0.9583 | 0.7160 | 0.9630 |
| scifact-test | 300 | 296 | 0.7122 | 0.9387 | 0.7121 | 0.9453 |
| nfcorpus-dev | 324 | 318 | 0.3203 | 0.2600 | 0.3255 | 0.3052 |
| nfcorpus-test | 323 | 319 | 0.3386 | 0.2690 | 0.3421 | 0.3025 |

The primary outcome was the change in mean recall@100 for each
collection. We resampled questions with the same positive source set
together, using 10,000 paired draws. Both test collections were familiar
from earlier experiments. The intervals describe this local comparison.

| Test set | Metric | Change | Paired 95% interval | Wins / ties / losses |
|---|---|---:|---:|---:|
| NFCorpus | recall@100 | +0.0335 | +0.0212 to +0.0473 | 99 / 172 / 52 |
| SciFact | recall@100 | +0.0067 | −0.0099 to +0.0232 | 4 / 294 / 2 |
| NFCorpus | nDCG@10 | +0.0035 | −0.0004 to +0.0074 | 73 / 194 / 56 |
| SciFact | nDCG@10 | −0.0001 | −0.0068 to +0.0068 | 28 / 251 / 21 |

**Where recall improved.** On NFCorpus, 123 questions gained at least
one relevant source and 84 lost at least one. A question can do both.
Four sources from outside the original 100 reached the first ten.
SciFact gained four relevant sources and lost two at depth 100. None
of the newly discovered SciFact sources reached the first ten.

**Unfamiliar sources.** On the 104 SciFact questions without a source
previously judged relevant, recall rose from 0.9433 to 0.9625. Three
questions improved and one declined. The interval for the difference
was −0.0187 to +0.0594. Mean nDCG@10 rose from 0.7207 to 0.7249, with
interval −0.0091 to +0.0205 for the change. These results are too
uncertain to establish generalization to a new collection.

Across all SciFact questions, 123 relevant pairs involved a source
absent from training positives. Direct search found 98 at 10 and 115
at 100. Recurring cues found 99 and 117. On NFCorpus every test query
had a previously relevant source. Both policies found seven of the
13 unfamiliar pairs at either depth.

## What contributed

Recognition uses Spectral content keys. Literal uses lowercase
alphanumeric words. Single allows terms suggested by one source.
Body omits titles from voting and frequency estimation. Unprotected
uses the recognition search but lets the first two results move.

| Test set | Method | nDCG@10 | Recall@100 | MRR@10 |
|---|---|---:|---:|---:|
| scifact | direct | 0.7122 | 0.9387 | 0.6767 |
| scifact | literal | 0.7129 | 0.9487 | 0.6773 |
| scifact | single | 0.7135 | 0.9453 | 0.6776 |
| scifact | body | 0.7145 | 0.9420 | 0.6778 |
| scifact | unprotected | 0.6562 | 0.9453 | 0.6014 |
| scifact | recognition | 0.7121 | 0.9453 | 0.6766 |
| nfcorpus | direct | 0.3386 | 0.2690 | 0.5487 |
| nfcorpus | literal | 0.3439 | 0.3059 | 0.5486 |
| nfcorpus | single | 0.3416 | 0.3101 | 0.5482 |
| nfcorpus | body | 0.3424 | 0.2969 | 0.5479 |
| nfcorpus | unprotected | 0.3304 | 0.3025 | 0.5180 |
| nfcorpus | recognition | 0.3421 | 0.3025 | 0.5482 |

Preserving the two strongest direct hits increased nDCG@10 by 0.0559
on SciFact and 0.0117 on NFCorpus against unprotected fusion. Both
paired intervals excluded zero. Literal terms had slightly higher
recall than recognition keys on both test sets. Allowing single-source
votes raised NFCorpus recall to 0.3101. We kept the rule chosen on
development data. Its two-text requirement makes each proposed term
independently inspectable, though two texts can still come from one
author or share a common source.

## Inspect a delivery

```rust
let index = brain.document_index(request.visibility)?;
let evidence = brain.prepare_turn(&request)
    .with_recurring_cues(&index, 100)
    .deliver()?;
if let Some(trace) = &evidence.recurring {
    for cue in &trace.cues {
        assert!(cue.votes.len() >= 2);
        assert!(cue.votes.iter().all(|v| v.direct_rank <= 8));
    }
    assert_eq!(trace.ranks.len(), evidence.turn.hits.len());
}
```

The [reader](../crates/spectral/src/turn/recurring.rs) collects votes
from the first eight direct positions and discounts terms common in
the first 100. A repeat of the same trimmed title and body cannot add
another vote. A title match contributes two points, and body matches
add the natural log of one plus their count. At zero-based rank i
multiply this sum by 4 / (4 + i). Weight the total by the square roots
of the number of supporting texts and local inverse document frequency.
The [decision record](internal/RECURRING_CUES_PROTOCOL.md) gives the
full formula.

The strongest 16 qualifying terms drive a second lookup at the same
clearance and turn clock. For zero-based positions i and j, direct and
secondary hits contribute 6 / (6 + i) and 3 / (6 + j) respectively.
Add the contributions for shared keys. Keep the first two direct
positions, then order the remaining results by score. Ties favor
earlier direct then secondary positions. Requests for at most two
Passage hits skip the second lookup. Larger requests read at least 100
positions per lookup. Only the first 100 direct positions inform cues.

Use `with_history()` and the relevant observations to apply prior
situation outcomes. A rejected or contested source cannot vote or
receive secondary credit. Its direct match remains eligible. Inferred
terms never enter the original query or observations. Only delivered
members appear on the single `recurring-cues-v1` receipt. Treat the
trace as sensitive at the source clearance. This selector is opt-in
and replaces the previous search selector.

## Live costs and verification

These measurements predate the [cue index and selective reads](CUE_COST.md).
For repeated requests, use `with_cue_index(&terms)` to reuse recognition
keys for unchanged, authorized texts.

The SQLite replay alternated the two policies for each question at
depth 100. It checked 1,246 deliveries and 123,486 stored members,
including rank, identity, policy, unreported outcome and the absence
of automatic feedback. Timings cover a single request through delivery.
The independent ledger check runs after the timer.

| Test set | Direct median ms | Direct p95 ms | Cue median ms | Cue p95 ms |
|---|---:|---:|---:|---:|
| scifact | 2.647 | 12.098 | 6.215 | 15.827 |
| nfcorpus | 2.195 | 10.750 | 6.213 | 14.738 |

These runs used the offline nine-crate workspace, release optimization
level 2, 16 codegen units and LTO disabled. Compilation and other tasks
ran concurrently. Absolute timings depend on machine load.

The [checker](../scripts/recurring_score.py) compared every direct list
with the prior control, checked the arithmetic of the retained votes
and rebuilt the fused order. All delivered offsets matched the scored
rankings. We checked 72 full-split means against NIST trec_eval 9.0.8.
The saved archive contains offsets, counts, weights and timing samples.
Checking which words occurred and which terms were omitted requires
the original text and a new replay.

Use `python3 -B scripts/test_recurring_cues.py` to check the saved
results. For a live run use the pinned SciFact and NFCorpus archives
from the [association experiment](ASSOCIATION_SEARCH.md#verification).
The [runner](../scripts/recurring_run.py) keeps the evaluation judgments
out of both readers.

```sh
set -e
cargo build --locked --release --no-default-features -p spectral \
  --example recurring_replay --example response_replay
d="$(mktemp -d)"
python3 -B scripts/recurring_run.py --data bench-output \
  --bin "${CARGO_TARGET_DIR:-target}/release/examples" --out "$d/runs"
python3 -B scripts/recurring_score.py --runs "$d/runs" --data bench-output \
  --assets docs/assets --trec-eval /path/to/trec_eval --out "$d/report"
```
