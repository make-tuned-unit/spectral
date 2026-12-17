# Faster recognition keys for repeated searches

**16 December 2026.** The two cue readers now rank secondary keys before
reading additional memory records. With a valid snapshot this reduced
the number of secondary records needed across the two readers from
84,700 to 18,835, a 77.8% reduction. All original rankings, cue weights,
vetoes and receipt rules still apply.

[Results](cue-cost.json) · [Timings and deliveries](assets/cue-cost.zip) ·
[Standalone reader](RECURRING_CUES.md) · [Reviewed reader](REVIEWED_CUES.md) ·
[Engine comparison](ENGINE_LIFT.md)

## Using a prepared vocabulary

For repeated searches over known texts, borrow their title and body
fields at their original clearance. A memory without a newline uses an
empty title. The index can cover a subset of the collection.

```rust
use spectral::turn::recurring::CueIndex;

let terms = CueIndex::new(documents.iter().map(|(title, body)| {
    (title.as_str(), body.as_str())
}));
let result = brain.prepare_turn(&request)
    .with_recurring_cues(&index, 100)
    .with_cue_index(&terms)
    .deliver()?;
```

The same option works with `with_reviewed_cues` and
`with_prepared_reviewed_cues`. The caller owns the index and keeps
the underlying strings alive. It holds one copy of each recognition
key and one integer per key occurrence in each distinct text. Discard
it when permissions or retention requirements change.

The reader compares both fields exactly on every authorized hit.
Missing or edited text goes through ordinary recognition.
`indexed_cue_sources` counts reused source positions. The first eight
positions retain all repetitions and title boundaries for voting.
When all eight are indexed, later positions count document frequency
by integer key, once per position. Counters use at most 1 MiB of
scratch space per request. Terms outside that space and incomplete
seed sets use string lookup. The reader recomputes votes, duplicate
suppression, local rarity and feedback vetoes for every request.

Both readers defer secondary reads whenever the live document
snapshot is valid. They filter the secondary keys, combine ranks
and fetch only the promoted hits absent from the first list.
The database checks the revision, clearance and clock. Keys must
match the requested order. A stale snapshot uses fresh scoped search.
The index stores no delivery or outcome.

## Work per test collection

The first two counts describe queries with nonempty cue inputs and
their source positions. The last two columns count secondary rows
before and after selective reads, calculated from the archived second
lists and the final promotions. They exclude initial reads and any
earlier review promotions. Each policy is counted once per question.

| Collection | Reader | Queries with text | Texts | Full lookup | Selective lookup |
|---|---|---:|---:|---:|---:|
| scifact | recurring | 296 | 29600 | 29600 | 6368 |
| scifact | joint | 130 | 13000 | 13000 | 2768 |
| nfcorpus | recurring | 319 | 30986 | 31900 | 7952 |
| nfcorpus | joint | 102 | 9361 | 10200 | 1747 |

The prepared reader reused 82,929 of 82,947 positions. Ingestion
trimmed outer whitespace for three SciFact texts. The 13 standalone
and five reviewed visits to those texts used fresh extraction.
One NFCorpus Passage question returned no matches. The checker
distinguishes that case from the seven TF-IDF questions.

## Isolating term extraction

The timed reader used the same first 100 direct results for both
methods. On each Passage query it alternated four fresh and four
indexed extractions. It compared complete keys, weights, frequencies
and supporting votes after every call. The per-query time is the
median of four calls. This excludes search, preparation and SQLite.

| Collection | Queries | Fresh median ms | Indexed median ms | Fresh p95 ms | Indexed p95 ms |
|---|---:|---:|---:|---:|---:|
| SciFact | 296 | 2.1886 | 0.3469 | 3.2208 | 0.5813 |
| NFCorpus | 320 | 1.8196 | 0.2499 | 2.7743 | 0.4339 |

The first implementation reused recognition keys but still hashed
strings for every occurrence in the tail. Its indexed medians were
1.0582 and 0.7995 ms. The archive includes both runs. The comparison
between implementations spans separate runs under different loads.

## Full deliveries

Each of the 623 questions went through six SQLite deliveries. `direct`
uses response search. `recurring` adds standalone cue search. `v2` uses
scaled reviews. `joint` uses recurring cues when title confidence is
insufficient. Both review policies share a prepared review index.
Only methods starting with `indexed_` use the cue index. Visits rotate
through six orders that balance position and immediate predecessor.
Times include recording the delivery and exclude checking the ledger.

| Collection | Policy | Median ms | p95 ms |
|---|---|---:|---:|
| scifact | direct | 2.417 | 8.405 |
| scifact | recurring | 4.787 | 14.203 |
| scifact | indexed_recurring | 3.550 | 8.372 |
| scifact | v2 | 3.584 | 13.568 |
| scifact | joint | 5.053 | 11.837 |
| scifact | indexed_joint | 4.297 | 13.979 |
| nfcorpus | direct | 2.194 | 11.475 |
| nfcorpus | recurring | 4.545 | 14.802 |
| nfcorpus | indexed_recurring | 3.167 | 13.244 |
| nfcorpus | v2 | 3.320 | 13.149 |
| nfcorpus | joint | 3.977 | 11.461 |
| nfcorpus | indexed_joint | 3.611 | 14.089 |

## When preparation helps

The table below subtracts each indexed delivery time from its paired
unindexed time. Positive values mean time saved. The median of the
paired differences can differ from the difference between medians.
The 95% intervals for the mean use 10,000 paired draws grouped by
positive source set. They describe this run and do not control for
changes in machine load over time.

| Collection | Reader | Faster queries | Median saved ms | Mean saved ms | 95% interval ms |
|---|---|---:|---:|---:|---:|
| SciFact | Standalone | 254/300 | 1.265 | 2.075 | 1.607 to 2.532 |
| NFCorpus | Standalone | 255/323 | 1.283 | 1.296 | 0.435 to 2.422 |
| SciFact | Combined | 183/300 | 0.339 | −2.082 | −5.329 to 0.176 |
| NFCorpus | Combined | 200/323 | 0.264 | −3.513 | −11.140 to 0.526 |

**Use the index for repeated standalone cue searches.** Preparing it
took 87.51 ms on SciFact and 57.05 ms on NFCorpus. At the observed
average savings, the preparation cost would be recovered after about
43 and 45 standalone queries respectively. Subtracting this cost once
left 535 ms and 362 ms saved over the two full standalone runs.

**The combined policy remains workload dependent.** Its median paired
saving when it consulted the texts was 1.194 ms on SciFact and
1.183 ms on NFCorpus. Across all queries, both p95 and total elapsed
time increased. SciFact queries 783 and 784 took 270 and 349 ms in
the indexed arm. NFCorpus query PLAIN-3053 took 1,182 ms. Two of those
three visits skipped term extraction entirely. Later stage timings
[found such delays mostly in the ledger write](TURN_TIMING.md), usually
during a SQLite checkpoint. These three visits were not retraced. All measurements remain in the results.

The initial implementation and the earlier reader ran separately.
For example, the earlier NFCorpus direct median was 1.825 ms and the
initial run's direct median was 3.003 ms. Use comparisons within each
run for timing. The selective fetch counts establish how much work
was removed. They do not isolate its latency contribution.

## Verification

The first and final versions each produced 3,738 deliveries and
369,544 saved members. A separate run of the previous direct and
standalone readers contributed 1,246 deliveries with 123,486 members.
The checker compares every ordered list against the prior controls.
The live runner also checks trace equality within each reader pair,
member identity, position, policy, unreported outcomes and the absence
of automatic use credit. The ranking metrics are unchanged.

The [offline test](../scripts/test_cue_cost.py) verifies the archive
hash and reconstructs the tables from offsets, timings and recorded
text mismatches. A full replay additionally recomputes those mismatches
from the pinned BEIR inputs and checks cue terms against source text.
Absolute times depend on machine load. We ran in the offline nine-crate
workspace at release optimization level 2 with 16 codegen units and
LTO disabled. Other work, including compilation, ran concurrently.

```sh
set -e
python3 -B scripts/test_cue_cost.py
cargo build --locked --release --no-default-features -p spectral \
  --example association_replay --example response_replay --example recurring_replay
d="$(mktemp -d)"
bin="${CARGO_TARGET_DIR:-target}/release/examples"
python3 -B scripts/title_run.py --stage cue-cost --data bench-output \
  --bin "$bin" --previous docs/association-search.json --out "$d/runs"
python3 -B scripts/recurring_run.py --stage keys --data bench-output \
  --bin "$bin" --out "$d/runs"
python3 -B scripts/cue_cost.py --data bench-output --runs "$d/runs" \
  --assets docs/assets --out "$d/report"
```

The [scorer](../scripts/cue_cost.py) reads the two earlier measurements
from the archive by default. Supply `--initial` and `--before` to use
separate historical runs. Fresh timing samples change the archive hash.
