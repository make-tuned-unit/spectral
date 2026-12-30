# Locate a run from shortened observations

A worker printed `lease was not renewed`. The agent only retained
`lease was renewed`. The words still point to the earlier record.
Treating the fragment as equivalent to the original could cause the agent
to proceed with an expired lease.

Spectral can locate **possible sources** of partial observations.
Inspect the full records and conflict flags before acting. A source can
be unique even when its meaning contradicts the fragment.

If your recorder also renumbers identifiers and preserves every parameter,
use [clipping with consistent renaming](BOUND_FRAGMENTS.md). That lookup
checks the same correspondence across all steps. It returns original
records and changed values for manual review, without conflict flags.

## On a live turn

Use the tracker already listening to the [live run](LIVE_RUNS.md). Give
the turn the independent fragments in their observed order. The tracker
and the turn may have seen different inputs.

```rust
let fragments = ["worker transfer", "lease was renewed"];
let req = TurnRequest::query("transfer handbook", Team)
    .with_context(ctx.clone())
    .with_observations(&fragments);
let turn = brain.prepare_turn(&req)
    .with_situated_harmony(None, HarmonyConfig::full(), 4, 2048)
    .with_routine(&tracker, 2, 1)
    .deliver()?;

if let Some(map) = turn.fragment_map(1) {
    for point in &map.observations {
        if let Some(source) = point.position.fixed {
            println!("{:?} in {} — {:?}", point.relation, source.key, source.content);
        }
    }
    if let Some(path) = map.replay.unique_path() {
        for (before, record) in path.omitted() {
            println!("The earlier run included {} before input {before}", record.key);
        }
    }
}
```

The map requires both history and a verified routine at delivery. It
keeps the verified catalogue even if an application moves or replaces
the public routine report afterward. Situated Harmony includes history.
Other retrieval policies can use `with_history()`. The
argument to `fragment_map` limits skipped historical records in total,
independently of the tracker window. Calling the map does no retrieval,
registration or feedback. It does not change exact replay, rankings,
the tracker's live position or any verdict.

| Relation | Evidence at this observation |
|---|---|
| `Ambiguous` | More than one historical position fits. Inspect the alternatives. |
| `Verbatim` | Every placement uses the same record and its entire content equals the observation. |
| `Partial` | Every placement uses the same record. The words match in order. Meaning still needs review. |
| `Conflict(reason)` | The fixed record passed the word check but triggered an existing polarity, value or direction warning. |

Only a fixed observation can link to `position.delivered`, and only if its
record was already in the receipt. A missing warning does not establish
agreement. Ambiguous positions have no single record to check. Inspect
all alternatives in `map.replay.episodes` and consult an independent log
if it matters which one occurred. The [live integration tests](../crates/spectral/tests/fragment_locations.rs)
include the missing negation, session exclusion, clearance, expiry of a
tracker at a time boundary and a fresh read after forgetting.

## When one ending matters

An agent deciding whether to resume a run can first ask whether a single
historical record fits the final observation. Two witnesses are enough to
rule that out. If exactly one ending fits, the same call returns the whole
map, including conflicts and alternative ways to reach that ending.

```rust
use spectral::FragmentLocation;

match turn.fragment_location(1) {
    Some(FragmentLocation::Unique(map)) => {
        for point in &map.observations {
            println!("{:?}", point.relation);
        }
    }
    Some(FragmentLocation::Ambiguous([a, b])) => {
        println!("Check the log. Both {} and {} fit.", a.key, b.key);
    }
    None => println!("No location established."),
}
```

Two positions inside one loop count as two different endings even if the
text is identical. Several paths to the same final record count as one.
The witnesses are the first two in snapshot order. They say nothing about
which path is more likely or whether all possible successors agree. Use
`fragment_map` when the agent needs the full set. Both calls require the
same history and verified routine. A missing prerequisite, an invalid
query or no compatible placement gives `None`.

## Without delivery

```rust
let history = brain.episode_index(Team, &ctx)?;
let decision = history.fragment_location(&fragments, 1);
let possible = history.replay_fragments(&fragments, 1);
```

Use a **complete, closed-episode** catalogue. A cue-filtered index can
omit a prior record containing only a longer version of the cue.
The tracker checks closed runs too. A prefix visible to exact turn
history need not be eligible here. Keep the snapshot at its original
clearance and rebuild after a change of brain, data, session, clock
eligibility or permission. This low-level lookup returns possible
records only. Its `Unique` variant holds a `FragmentReplay`. The turn
variant holds a `FragmentMap` with conflict checks on fixed sources.

Each of 2–16 nonblank observations must match a different historical
record in the same episode, in order. Each word must occur byte for byte
in order, including repetitions, punctuation and case. Unicode whitespace
separates words. The engine can skip extra words inside a record and
0–16 whole historical records across the match. It cannot ignore an
unmatched live observation. There is no paraphrase or typo correction.

`unique_ending()` identifies one possible final record. `unique_path()`
requires a single placement of **all** records. Each ending also exposes
lazy `paths()` for a loop, `fixed_records()` for positions shared by those
paths and `following()` for what happened afterward. Different placements
of the same words *within* a record count as one record placement.

## How it works

The first valid query indexes the words in that snapshot. It retains
hashed word postings, record coordinates and two word offsets per hash.
Memory grows with the number of distinct words per record. There is no
additional copy of the source text, persistent table or model. Skipping
the feature avoids building its index.

In a [positional index](https://www-nlp.stanford.edu/IR-book/html/htmledition/positional-indexes-1.html),
positions describe where terms occur. Spectral keeps only the smallest
and largest word offsets across the snapshot for each word hash. If
`Worker` only ever starts a message, `export Worker` is impossible.
For each word in a fragment, advance the earliest possible offset by at
least one. If that would pass a word's last possible occurrence, stop.
The bounds restart for each message and can only rule a match out.

A required word from **any** observation can anchor the search. Spectral
chooses the shortest posting list. An anchor before the final observation
bounds the possible endpoints by the number of remaining steps and the
gap budget. Overlapping ranges are visited once. Hash collisions only
widen the candidate set. The original text must pass the ordered check.
On long lists, each observation remembers the last matching and the last
nonmatching literal ID during this query. These IDs already identify
byte-identical text in the episode index. Reusing the result preserves
each occurrence, its own source and its own successors.

This uses the principle of checking [fingerprints for a consistent location](https://www.princeton.edu/~cuff/ele301/files/Wang03-shazam.pdf)
and [aligning sequences to place an observation](https://publications.ri.cmu.edu/visual-place-recognition-using-hmm-sequence-matching).
Full replay keeps all compatible endings. The same bounded walk serves
exact, template and partial replay. The earliest and latest feasible
positions bound a compact set of choices, so a caller can check for
ambiguity without enumerating the paths.

## Dialogue experiment

**29 December 2026.** These are simulated omissions in existing LoCoMo,
REALTALK and ConvoMem dialogue fixtures. The task was to identify the
historical **record**. We did not score QA or semantic truth.
For each collection we used the first history for development and the
next two for confirmation. These are previously used retrieval fixtures.
No QA scores or answer labels went into this test.

For each history we sampled 96 four-record windows with seed 610. Keep
records one, two and four and allow one missing historical record.
Delete about 30% of the words in each message. In the clipped condition
the last observation instead consists of the final two words, or one
if the record was shorter. A method that finds several endings abstains.
The individual fingerprint control takes its first trace, including
when a fingerprint verdict alone would withhold identity.

### Clipped endings on the six confirmation histories

| Method | Correct location | Wrong | Abstained |
|---|---:|---:|---:|
| First fingerprint trace of the last observation | 369 | 206 | 1 |
| Byte-exact three-step replay | 0 | 0 | 576 |
| Last fragment alone, word order required | 391 | 0 | 185 |
| Three steps, unordered word membership within each | 574 | 0 | 2 |
| Three steps, ordered fragments | **574** | **0** | **2** |

The gain over the last fragment alone was 183 records, or **31.8 percentage
points**. The simpler three-step method tied this result. When all three
messages lost about 30% of their words, both three-step methods located
574 of 576 endings, against 560 for the last fragment alone.

### Where a plausible location can mislead

| Altered probe | Unordered joint locations | Ordered joint locations |
|---|---:|---:|
| Middle message spliced in from a different episode | 2 / 576 | 2 / 576 |
| Two distinct neighboring words exchanged | 573 / 575 | 1 / 575 |

We count **any** unique location on altered input as a false location,
even if repeated language permits a genuine textual match. The swap
check was added after development to test the difference between the
two tied methods. It swapped the first unequal adjacent pair in one of
the first two shortened observations. One probe had no such pair. This
stress test measures sensitivity to word order.

The earlier development pass located 284 of 288 clipped endings versus
195 for the last fragment alone. One of 288 splices gave a location.
The planned thresholds were a gain of at least five points over the
last fragment and at most 2% unique locations on splices. Windows can
overlap within a history. These six histories give no population estimate.

Across all nine histories, the indexed answer matched the complete
set of endpoints from a separate exhaustive scan on **3,455 probes**.
On the six confirmation histories (369–3,465 records each), the median
warm clipped lookup ranged from **4.25 to 6.13 microseconds** and p95
from **6.67 to 19.50 microseconds**. The first lookup including word
index construction took **0.44–4.45 ms**. This times the locator on an
existing episode snapshot through the uniqueness check. It excludes
ingestion, loading the episode snapshot, retrieval, turn delivery,
conflict review and model inference. The study did not compare audio services.

## How much a distinctive word matters

The [scale example](../crates/spectral/examples/fragment_scale.rs) needs
no downloaded data. It constructs 20,000 five-record export runs. Three
shortened messages skip a step. Only the first message can identify a
tenant. The first measurements below are from a local Apple M4 release
run on 29 December 2026, before the location shortcut.

| First message | Expected result | Warm median | Warm p95 |
|---|---|---:|---:|
| `Worker export T42` (tenant varies) | One ending | 0.83 µs | 1.29 µs |
| `Worker export` | All 20,000 alternatives | 7.22 ms | 9.20 ms |
| `export Worker` | No match | 6.22 ms | 10.03 ms |

The episode snapshot took 60.64 ms to load after bulk insertion. The
first lookup took another 10.64 ms to build the word index and locate
one ending. The warm timings include checking uniqueness and exclude
dropping the result. We measured 512 distinct-tenant probes and 32
probes of each common case after four warm-ups per case. Common words
can force a check of every run even when nothing fits. An earlier run
under different load had a median of 10.82 ms for all alternatives. These figures describe a synthetic workload.

```sh
CARGO_PROFILE_RELEASE_OPT_LEVEL=2 cargo run --locked --release -p spectral --example fragment_scale -- 20000
```

### Full replay and early ambiguity checks

**30 December 2026.** The updated example alternates the order of full
replay and the location check. It compares the entire unique result or
the first two witnesses after timing. A fourth case asks for `Read mounted`.
Both words have plausible offsets, but they occur in separate messages.
The index must check the candidates before returning no result. Two
witnesses save work only when the second ending actually exists.

The [measurement rows](fragment-performance.json) separate two comparisons.
Both use the same full-replay driver from `1c6b8e3` with the parent and
updated libraries. The first five pairs ran alongside builds and tests.
Median full replay for all 20,000 endings fell from 14.11 to 4.56 ms.
One distinct-tenant pair was slower. The median across the five pairs
fell from 1.13 to 0.75 µs. Absolute times varied substantially with load.

After the builds and tests finished we repeated three pairs, alternating
which library went first. The table gives the median of the three runs'
medians and the median of their p95 values. The first lookup includes
building the word index on an existing snapshot.

| Full replay, unchanged driver | Parent | Updated |
|---|---:|---:|
| First lookup | 9.50 ms | 7.14 ms |
| Distinct tenant, warm median | 0.750 µs | 0.708 µs |
| Distinct tenant, warm p95 | 1.167 µs | 1.625 µs |
| All 20,000 endings, warm median | 4.46 ms | 1.62 ms |
| All 20,000 endings, warm p95 | 7.94 ms | 4.26 ms |

The full search improved in all three common-case pairs. The distinct
tenant's p95 got worse in this repeat. The reversed query was rejected
within a few clock ticks because `Worker` always comes first. This best
case tells us little about the cost of a typical unsuccessful search.

We also ran the updated example after each pair. It measures the two
APIs side by side on the updated library. These are warm medians.

| Query | All placements | Location check |
|---|---:|---:|
| Distinct tenant | 0.375 µs | 0.416 µs |
| 20,000 compatible endings | 1.54 ms | 0.50 µs |
| Words split across messages | 1.71 ms | 1.81 ms |

The first two common-case candidates both fit. A later second match
costs more. Prefer full replay if you need every run anyway. The release
drivers ran in a separate Cargo package with the public Spectral crate,
optimization level 2 and Cargo's default release settings for LTO and
code generation. The JSON uses `baseline` and `candidate` for the
unchanged driver, and `verify` for the updated one.

The word index retained an additional 256 KiB on this fixture. The full
20,000-ending result held 3,390,720 bytes of heap allocations, down from
9,630,720 bytes. The two-witness result borrowed existing records and held
no heap allocation. A separate run counted requested Rust heap bytes live
after each call, excluding temporary buffers, allocator overhead, stack
and SQLite. These counts do not measure peak memory.

All nine dialogue histories reproduced the original counts. Across
3,455 probes the full endpoint sets matched exhaustive search, and each
shortcut agreed with the full replay. With builds and tests in progress,
the median of the six confirmation histories' clipped lookup medians
fell from 8.83 to 6.90 µs. Five improved. LoCoMo history 2 took 6.46 µs,
up from 5.83 µs. Each history ran once per version in alternating order.
The JSON dialogue rows give parent and updated times in that order.

## Reproduce the dialogue comparison

The [per-history results](fragment-results.json) include input digests,
timings and counts. Each input JSONL line contains one history with
`sessions`, an array of objects with a `texts` array of messages in
chronological order. Only that field is used. The
[conversation loaders](../scripts/conversation_search.py) provide this
shape. Keep the generated data outside the repository.

```sh
out=$(mktemp -d)
python3 -I scripts/fragment_probes.py /path/to/locomo.jsonl "$out"
CARGO_PROFILE_RELEASE_OPT_LEVEL=2 cargo build --locked --release -p spectral --example fragment_replay
for fixture in "$out"/*.json; do
  target/release/examples/fragment_replay "$fixture"
done
```

Repeat with each collection in the same order as the original fixtures.
The [runner](../crates/spectral/examples/fragment_replay.rs) reports
correct, incorrect and abstained counts for the five methods in the
table's order. It checks the location decision against full replay and
fails if any endpoint set differs from the exhaustive scan. The release
measurements ran locally on an Apple M4.
