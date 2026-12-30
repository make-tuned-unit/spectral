# Find an interrupted run after clipping and renumbering

The agent saw `queue job 42` and later `job 42 renewed`. The archive contains
`queue job 7 for transfer`, an intervening check and `job 7 was not renewed`.
The same job number occurs twice on both sides. Another run that queued 7
and renewed 8 fails this test. **Read the original before acting.** Dropping
one word reversed the conclusion.

Use this lookup when the recorder can omit words and whole records while
retaining every parameter in each surviving record. If the identifiers
are stable, use [literal fragments](FRAGMENT_LOCATIONS.md) for a stricter
search with conflict checks. Use [complete patterns](EPISODES.md) when
you have every word.

## Inspect a live turn

Give the turn the agent's observations, independent of retrieved text.
Include `with_history()` or situated Harmony and a verified routine tracker.
The turn uses the closed episodes available to this reader at delivery.

```rust
use spectral::FragmentLocation;

let cues = ["queue job 42", "job 42 renewed"];
let req = TurnRequest::query("transfer handbook", Public)
    .with_context(ctx.clone())
    .with_observations(&cues);
let tracker = brain.routine_tracker(Public, &ctx)?;
let turn = brain.prepare_turn(&req)
    .with_history()
    .with_routine(&tracker, 2, 1)
    .deliver()?;

match turn.pattern_fragment_location(1) {
    Some(FragmentLocation::Unique(found)) => {
        if let Some(path) = found.unique_path() {
            for record in path.matched() {
                println!("{} — {}", record.key, record.content);
            }
            println!("Changed steps and values {:?}", path.variations);
        } else {
            println!("Several paths reach the same final record");
        }
    }
    Some(FragmentLocation::Ambiguous([a, b])) => {
        println!("At least two endings fit, including {} and {}", a.key, b.key);
    }
    None => println!("No verified location available"),
}
```

Call `turn.replay_pattern_fragments(1)` for every compatible ending.
The argument allows one skipped record across the entire window. Each
ending exposes `paths()`. Check the matched records, omitted steps,
parameter differences and what followed. Multiple paths through a loop
can reach one ending. An earlier action says nothing about whether it
worked. The lookup supplies no majority vote, workflow decision, ranking
change or feedback credit. A missing catalogue, invalid input or no match
returns `None`. Refresh the tracker after edits or forgetting.
See the [restart test](../crates/spectral/tests/bound_fragments.rs) and
[reader isolation test](../crates/spectral/tests/shared_state.rs).

## What constitutes a match

The catalogue accepts 2 to 16 observations and a total gap budget from 0
to 16. Within each record, the normalized words must occur in order.
All parameter slots must be present, in order, with compatible normalized
types and stems. Repeated values map to the same value everywhere in a
placement and distinct values must stay distinct. This extends the
[one-to-one rule for parameterized matching](https://www.sciencedirect.com/science/article/pii/S0022000096900033)
to incomplete observations. Quantities, dates and error codes can look
like identifiers. The matcher cannot tell which changes are meaningful.

`EpisodeIndex` offers the same two lookups with the observations as
the first argument. They search the catalogue you supply. For a live
session prefer the turn, which checks scope and excludes linked and active
runs. The catalogue lazily indexes each normalized word with the number
of parameter slots in its record. The least common such pair narrows the
search. Every candidate still has to pass order, gap and value checks.

For batch inspection, `index.visit_pattern_fragment_paths(&cues, 1, visit)`
streams the original records without building an explanation for each path.
Return `false` from the callback to stop. Stopping after two paths can hide
the fact that both reach the same endpoint. Use `pattern_fragment_location`
for that decision. It stops at the second distinct verified ending.

## Recovery test on 1,280 fresh dialogues

The [freeze commit](https://github.com/make-tuned-unit/spectral/commit/bda75a3708104659da4355e663f611517ffcf392)
records the [protocol](assets/bound-fragments/protocol.md),
[analysis plan](assets/bound-fragments/analysis-plan.md),
[source hashes](assets/bound-fragments/frozen.sha256) and
[build](assets/bound-fragments/build.json) before downloading files 100–109
of the [Schema-Guided Dialogue training set](https://github.com/google-research-datasets/dstc8-schema-guided-dialogue/tree/e852981ae34990f4358979625854259302feaa78/train).
These files were fresh for this experiment. This is a custom source
location test on public training data. It uses synthetic interruptions
and renamings. It does not measure the dataset's original task.

Every fifth dialogue stayed outside memory. The archive held 22,224
records in 1,024 dialogues. In each eligible dialogue, select three
observations spanning four consecutive records and containing at least
one decimal number. Preserve all numbers, randomly keep half the words
in each record rounded up, and replace equal decimal strings with equal
fresh labels. Use the same triple in all conditions. Fifteen dialogues
had no eligible triple, leaving 1,014 stored and 251 absent sources.

**Correct unique final records out of 1,014 stored sources**

| Observation | Earlier lookups combined | Substitute each number freely | Require consistent renaming |
|---|---:|---:|---:|
| Unchanged | 1,014 | 1,014 | 1,014 |
| Clipped only | **1,012** | 1,008 | 1,009 |
| Renamed only | 1,014 | 1,014 | 1,014 |
| Both changes | 0 | 1,008 | **1,009** |

All three methods abstained on multiple endpoints. None returned a
wrong single endpoint on these stored, valid cases. The earlier lookup
takes the union of literal fragments and complete one-to-one patterns.
Each handles one transformation. Combining the transformations in a
single search accounts for nearly all the gain. Enforcing consistency
resolved just **one** more valid combined case than free substitution.
With clipping alone the earlier method did better.

Against the earlier union, the combined condition had 1,009 wins, five
ties and zero losses. The gain was **99.51 percentage points**. The paired
95% bootstrap interval was 99.01 to 99.90 points. The conservative
Hoeffding interval was 90.98 to 100 points. Both cleared the planned
lower bound of zero and the gain exceeded five points. These intervals
assume independent dialogues. Shared scripts and vocabulary can reduce
independence. The comparison says little about how often both changes
occur in practice.

### When the source is missing or the observations disagree

- **Missing source.** One of 251 absent dialogues mapped to a single
  stored record under both changes, also under clipping alone. It had
  only eight retained tokens, including a single number. There was no
  repeated number to check. Free substitution made the same mistake.
  The earlier union gave no unique match. See line 306 of the
  [decision table](assets/bound-fragments/decisions.csv).
- **Broken identifier.** In 191 stored cases a number repeated. Changing
  its second occurrence to a different label left 190 cases with no valid
  placement. Free substitution still picked a single record in 189 of
  those 190. Spectral rejected all 190. In the remaining case a different
  source really did fit the new pattern. Spectral returned that wrong
  source and free substitution abstained (line 259). None of the 40
  absent cases yielded a single source.
- **Swapped observations.** Exchanging the first two clipped and renamed
  records left no legal placement in 1,008 of 1,014 stored cases. The
  remaining six still fit the original ending. Free substitution gave
  one additional wrong answer. All three methods declined all 251 absent
  cases.

The [development agent traces](assets/bound-fragments/development-agents.json)
use the [AgentInstruct preparation](internal/AGENT_MEMORY_PROTOCOL.md).
On 46 stored combined cases, consistent renaming recovered 42 and withheld
four. Free substitution recovered 38. Splitting a repeated number led to
zero single answers versus 38. Among 12 absent traces, the strict matcher
also gave a wrong single answer once under splitting and once under
swapping. This development sample and [dialogue file 001](assets/bound-fragments/development-sgd.json)
helped design the implementation. Neither enters the 1,280-dialogue result.

### Cost and verification

Every one of the 6,556 probes passed the same cross-check in each of
five runs. The [independent scan and index](../crates/spectral/examples/bound_fragments/reference.rs)
work on plain decimal tokens. The scan enumerates every legal placement.
The index specializes in three observations with at most one skipped
record. Full replay, streaming and the independent index agreed with the
scan on **every path**. The capped call also returned the correct first
one or two distinct endpoints. The five output hashes were identical.

| Warm lookup, all probe types | Median | 95th percentile |
|---|---:|---:|
| Spectral, stream paths | **1.917 µs** | **11.875 µs** |
| Dedicated three-record index | 3.750 µs | 15.125 µs |
| Spectral, full paths with differences | 4.375 µs | 15.000 µs |
| Exhaustive scan, both substitution rules | 313.125 µs | 865.292 µs |

Each column reports the median of [five measurements](assets/bound-fragments/timings.json).
Streaming won at both percentiles in all five runs. Full explanations
lost at the median in all five. Preparing the catalogue from SQLite with
the first full query took 63.29 ms against 19.92 ms for building the
control from strings. These preparations start with different inputs.
The timing excludes inserts, a live turn, downstream reasoning and model
latency. The machine was shared. The scan also collected the loose matches.
The optimized path targets simple lowercase words and isolated numbers.
Other grammars and ambiguous alignments can take more work.

This test establishes recovery and latency for one workload. The indexed
verifier achieved equal recovery. Whether a remembered episode improves
an agent's later decisions needs a separate outcome test, such as the
multi-session tasks in [MemoryArena](https://proceedings.mlr.press/v306/he26am.html).

## Reproduce the result

The [CSV](assets/bound-fragments/decisions.csv) has one row per eligible
dialogue in input order. A 1 in the first column means the dialogue was
stored. Each cell lists the three methods in the recovery table's order.
`C` means a correct single ending, `W` a wrong single ending, `A` more
than one ending and `N` no ending. A blank split cell means no number
repeated. Recount the [published scores](assets/bound-fragments/replication.json)
offline from the repository root with Python 3.10 or later.

```sh
python3 -B scripts/audit_bound_fragments.py
```

For a full replay, use the checkout containing this result. Get the
[pinned training files](assets/bound-fragments/inputs.json) in a separate
directory. The example loads only the primary rows needed by the catalogue
into a temporary database. Only the dialogue utterances enter the generator.
The Rust executable receives the archive and queries without target labels.

```bash
set -e
shasum -a 256 -c docs/assets/bound-fragments/frozen.sha256
data=$(mktemp -d)
git clone --filter=blob:none --no-checkout https://github.com/google-research-datasets/dstc8-schema-guided-dialogue.git "$data"
git -C "$data" checkout e852981ae34990f4358979625854259302feaa78 -- train/dialogues_10{0..9}.json
export CARGO_PROFILE_RELEASE_OPT_LEVEL=2
cargo build --locked --release -p spectral --example bound_fragments
bin="${CARGO_TARGET_DIR:-target}/release/examples/bound_fragments"
files=("$data"/train/dialogues_10{0..9}.json)
python3 -B scripts/audit_bound_fragments.py --binary "$bin" "${files[@]}"
for run in {1..5}; do
    python3 -B scripts/check_bound_fragments.py --binary "$bin" "${files[@]}" > "$data/run-$run.json"
    cmp "$data/run-$run.json" docs/assets/bound-fragments/replication.json
done
```

The [audit script](../scripts/audit_bound_fragments.py) was added after
the freeze. With the original files it checks the generated input and
answer hashes, rebuilds the decision table and recounts the scores.
Without them it checks the table and scores only. The frozen
[generator](../scripts/check_bound_fragments.py) and [driver](../crates/spectral/examples/bound_fragments.rs)
define the study. The workspace release profile uses thin LTO. The timed
binary used a separate Cargo workspace with the same driver and local
library. Expect build and timing differences.
