# Locate a run from shortened observations

A worker printed `lease was not renewed`. The agent only retained
`lease was renewed`. The words still point to the earlier record.
Treating the fragment as equivalent to the original could cause the agent
to proceed with an expired lease.

Spectral can now locate **possible sources** of partial observations.
Inspect the full records and conflict flags before acting. A source can
be unique even when its meaning contradicts the fragment.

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

## Without delivery

```rust
let history = brain.episode_index(Team, &ctx)?;
let possible = history.replay_fragments(&fragments, 1);
```

Use a **complete, closed-episode** catalogue. A cue-filtered index can
omit a prior record containing only a longer version of the cue.
The tracker checks closed runs too. A prefix visible to exact turn
history need not be eligible here. Keep the snapshot at its original
clearance and rebuild after a change of brain, data, session, clock
eligibility or permission. This low-level lookup returns possible
records only. The turn map adds conflict checks on fixed sources.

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
hashed word postings and record coordinates, with no additional copy
of the source text. Memory grows with the number of distinct words per
record. There is no new persistent table or model. Skipping the feature
avoids building its index.

A required word from **any** observation can anchor the search. Spectral
chooses the shortest posting list. An anchor before the final observation
bounds the possible endpoints by the number of remaining steps and the
gap budget. Overlapping ranges are visited once. Hash collisions only
widen the candidate set. The original text must pass the ordered check.

This uses the principle of checking [fingerprints for a consistent location](https://www.princeton.edu/~cuff/ele301/files/Wang03-shazam.pdf)
and [aligning sequences to place an observation](https://publications.ri.cmu.edu/visual-place-recognition-using-hmm-sequence-matching).
Spectral keeps all compatible endings. The same bounded walk serves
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
tenant. The measurements below are from one local Apple M4 release run.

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

## Reproduce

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
table's order. It fails if any endpoint set differs from the exhaustive
scan. The release measurements ran locally on an Apple M4.
