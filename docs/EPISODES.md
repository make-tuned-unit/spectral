# When several histories fit

[Working example](../crates/spectral/examples/compare_episodes.rs) · [Test results](episode-results.json) · [Replay protocol](internal/EPISODE_REPLAY_PROTOCOL.md)

An agent sees the same export alert as last week. Seven runs contained it.
Four were followed by a credentials change. But today's agent was working on
a monthly ledger in staging. Only three runs share those earlier steps.

| Visible history in the example | Credentials renewed | Staging lock cleared | Folder rebuilt |
|---|---:|---:|---:|
| Export stopped at row 219 | 4 | 2 | 1 |
| Monthly ledger → draft in staging → same alert | 0 | 2 | 1 |

Now suppose someone rebuilds the folder. The action differs from the
majority. Spectral can still produce the earlier record, `day-7-step-4`,
and the three observations that preceded it. It has no evidence that the
action solved the problem.

```sh
cargo run -p spectral --example compare_episodes
```

## Ask two questions in order

First compare past runs using independent observations from this session.
Then, if another event happens, inspect that event against the **same**
histories. This prevents the outcome from influencing which records count
as a precedent.

```rust
use spectral::{Brain, RecognitionContext, Visibility};

let brain = Brain::open("./my-brain")?;
let context = RecognitionContext::empty().with_session("today");
let history = brain.episode_index(Visibility::Team, &context)?;
let steps = ["Opened the monthly ledger", "Wrote a draft to staging", "Export stopped at row 219"];
if let Some(comparison) = history.compare(&steps) {
    if let Some(prior) = comparison.sequence {
        println!("{} steps, {} episodes", prior.matched_steps, prior.episodes());
        if let Some(event) = prior.check_follow_up("Rebuilt the staging folder") {
            println!("{:?} in {} episodes", event.basis, event.seen_in);
            println!("Source {}", event.witness.next.key);
        }
    }
}
```

- `cue` covers the last observation alone. `sequence` uses the longest
  trailing sequence of at least two steps shared by at least two eligible
  episodes. It can match fewer steps than supplied. Inspect `matched_steps`.
  The result stays split even if a shorter history would give a clear majority.
- A repeated loop has one vote per episode. Two different successors in one
  episode give it no vote. If the last occurrence has no visible successor,
  the episode also cannot vote. Both remain in the denominator. A majority
  requires at least two votes and strictly more than half the episodes.
- Each branch includes one witness per voting episode. A witness has
  `matched` records and the immediate visible `next` record. The comparison
  also includes a pair of conflicting witnesses per divided episode and the
  incomplete matches. No episode or session identifiers are returned.
- `check_follow_up` uses exact bytes. `seen_in` counts episodes with a record
  of the event, including conflicting loops. `votes` counts only unambiguous
  support. A returned witness prefers a voting episode.

| Follow-up result | What the agent may say |
|---|---|
| `Majority` | Most matching episodes were followed by this event. |
| `Exception` | Another event was more common, and I can cite an episode that took this path. |
| `NoMajority` | There is unambiguous support for this event, but no majority. |
| `UnresolvedOnly` | I found the event only in episodes with conflicts or incomplete repeats. |
| `None` | I found no record of this immediate successor in these visible histories. |

A single ongoing case can include many episodes. Counts are per stored episode. Multiple episodes can come from one person or session. Use stable episode
boundaries and a distinct key per observation. Use `recognize_sequence` when
a claim requires one unique earlier run.

### Scope and limits

The snapshot lives in memory, grows with visible history and does not refresh
itself. Build it once for repeated comparisons at one clearance, clock and
active session. Drop it on edits, deletions, permission or session changes.
Read before recording the current run, and provide its session ID.
The snapshot uses current stored contents and their observation times.
It cannot restore overwritten versions.

Visibility filtering happens before ordering or counting. A successor is the
next **visible** observation. Hidden events might have happened between the
two. An active session, missing timestamp, tied order anywhere in the visible
episode or a visible event at or after the cutoff excludes that episode.
The index accepts 1–16 nonblank, exact observations. Free-form paraphrases
may fail to match. Reading creates no delivery, use event or reinforcement.
This API is separate from default recall and fingerprint recognition.

## Recover a run with a gap

After a restart the agent has three independent observations. It knows
that at most one record between them went missing. Three earlier runs fit.
Two continued by clearing a lock. One requested storage. A separate log
can tell us where the draft was written.

```sh
cargo run -p spectral --example resume_run
```

The [example](../crates/spectral/examples/resume_run.rs) checks the
record **two steps before the stall**. The log says `Archive`. That leaves
the minority case and its source, `export-3-4`. The agent still has no
evidence that requesting storage fixed the export.

```rust
let cues = ["Opened ledger", "Wrote draft", "Export stalled"];
let snapshot = brain.inspect_episodes(&cues, Visibility::Team, &context)?;
if let Some(matches) = snapshot.replay(1) {
    for line in matches.common_following() {
        println!("Every possible history continued with {line:?}");
    }
    if let Some(check) = matches.next_check() {
        println!("Check {} records back in the original log", check.steps_back);
    }
}
```

`EpisodeIndex::replay(&cues, max_skipped)` accepts **2 to 16** ordered
nonblank records. It requires every cue to match the original bytes.
The allowance of **0 to 16** skipped visible records applies across
the whole span, including any intervening actions. Gaps outside the
first and last cue cost nothing. A failed match returns `None`. Calling
`replay(max_skipped)` on episode evidence or a turn with history
reuses its snapshot and the supplied observations.

| Question | What to read |
|---|---|
| Where did the last cue occur? | `unique_ending()` requires one historical location. |
| Which steps were missing? | `unique_path()` requires one placement of every cue. Inspect `matched()`, `omitted()` and `records()` on that path. |
| Do possible histories agree? | `common_following()` stops at the first difference or missing record across every possible ending. Each ending exposes the original records via `following()`. |
| How many runs support each alternative? | `branches` counts at most one vote per episode. Conflicting and unfinished runs remain in `episodes`. `majority()` requires two or more votes and more than half the episodes. |
| What could distinguish the alternatives? | `next_check()` returns a position and source for each possible answer, or `None` if no single check guarantees fewer possible next records. |

A check counts backward from the final cue, one record at a time. Spectral
chooses a position within **every** placement. It minimizes the largest
number of next records that could remain, then the largest number of
remaining locations, then the distance. An absent successor is its own
possibility. An offset containing blank text is ineligible.

Only use `confirm_prior(steps_back, text)` with an **independent** log
using the same record boundaries, visibility and order. The answer must be
exact. A missing, contradictory or out-of-range answer supplies no
confirmation. Keep the original comparison if a check cannot be made.
The narrowed view lists its `checks` and recounts episodes, including any
loop that became unambiguous. Neither view changes the stored history,
the live observations, the delivery receipt or source credit.

Every ending retains the earliest and latest possible placements. This
lets the agent test uniqueness without listing every combination. Each
ending's `paths()` enumerates alternatives lazily. Limit that iterator
before displaying a long loop.

For a continuous stream, [freeze the current window](LIVE_RUNS.md)
with `with_routine(&tracker, steps, max_skipped)`. A tentative topic match
cannot break an exact tie. If only the last location matters, call
`replay_location` to stop as soon as two distinct endings establish ambiguity.

## When the values change

An export can fail again on a different host or at a different row.
For a read-only check, keep the same snapshot until the next observation
arrives. This creates no delivery or feedback.

```rust
let steps = ["Opened ledger 44", "Export failed on prod-7"];
let evidence = brain.inspect_episodes(&steps, Visibility::Team, &context)?;
let exact = evidence.exact();
let structural = evidence.patterns();
if let Some(sequence) = structural.as_ref().and_then(|c| c.sequence.as_ref()) {
    println!("{} episodes, {} unfinished", sequence.episodes(), sequence.unfinished.len());
}
```

For a retrieval turn, use
`brain.prepare_turn(&request).with_pattern_history().deliver()?` with a
session ID and independent observations. Inspect `episodes()` for exact
matches and `pattern_episodes()` for matches by structure. The latter
keeps the actual records and the differing values at each step.
`with_history()` alone cannot establish a structural majority and returns
`None` from `pattern_episodes()`.

A literal placeholder in a manual cannot stand in for an observed value.
For example, `prod-<num>` in the input appears as `prod-<<num>` in its
template. See [earlier feedback and template compatibility](SITUATION_OUTCOMES.md#when-a-parameter-changes).

In the [disagreement test](../crates/spectral/tests/recognition_apex.rs),
both byte-identical runs were followed by renewing credentials. Three of
five runs with the same structure were followed by clearing a lock. The
agent sees both counts and a warning that the majorities disagree. The two
exact runs are already among the five. A sixth unfinished run removes the
structural majority. Neither comparison establishes which action worked.

The first structural lookup on a store handle builds an in-memory map
from template digests to visible memory keys. On later calls, local edits
refresh the affected keys. A visibility change, external commit, deletion
or gap in the change log forces a rebuild. Each lookup reads complete
candidate episodes from SQLite and rechecks the clock, session, order and
visibility in one snapshot. Only primary records supply evidence.

Memory scales with visible keys and distinct templates. The first lookup
scans visible records on the primary connection. A cue shared across most
episodes can still require reading most of the history. For many unrelated
questions at a single fixed clock, a caller can reuse `episode_index()`.

### When one name has to stay the same

An agent sees `Claimed worker-17` followed by `Released worker-17`.
A restart may have cost it one intervening record. Two past histories
have the right templates.

| Earlier observations | Next record |
|---|---|
| Claimed worker-8 → leased worker-11 → Released worker-8 | check lease 8 |
| Claimed worker-9 → Released worker-10 | check quota |

The first run is consistent with the same worker at both ends. The
second switched workers. If the agent observed `Released worker-28`
instead, the second run would be the only one that fit.

```rust
use spectral::ParameterRule::{Independent, OneToOne};

let seen = ["Claimed worker-17", "Released worker-17"];
let snapshot = brain.inspect_episodes(&seen, Visibility::Public, &ctx)?;
let either = snapshot.replay_patterns(1, Independent).unwrap();
assert_eq!(either.episodes.len(), 2);
let consistent = snapshot.replay_patterns(1, OneToOne).unwrap();
let path = consistent.unique_path().unwrap();
assert!(!path.exact);
assert_eq!(path.variations.len(), 2);
assert_eq!(path.following()[0].content, "check lease 8");
```

The [restart test](../crates/spectral/tests/episode_replay.rs) builds
these histories. It also checks that the original action remains
unchanged. The agent has no evidence yet that lease 17 needs attention.

Use `OneToOne` only if equality among parameter values should survive a
change of labels. For all extracted values in the observed window, equal
values must remain equal and different values must stay different.
This rule compares parameter bytes across the entire sequence. It treats
the `7` in `worker-7` and `row 7` as the same value. Use `Independent` if
that assumption is inappropriate. Neither rule verifies object identity.
An omitted record contributes no constraint. Consult `replay()` for an
exact byte match.

Both rules accept 2–16 observations and up to 16 skipped historical
records in total. Every compatible ending has a lazy `paths()` iterator.
Check `unique_path()` before reporting what was omitted, even with one
ending. The majority compares the original next records byte for byte.
Each episode can vote once. Incomplete and conflicting runs remain in
the denominator. An exact run also fits both structural comparisons.
Count that evidence once.

The same method is available on an `EpisodeIndex` and on turns prepared
with `with_pattern_history()`. The first one-to-one search with parameters
can build a table of local equality symbols. It stays in the snapshot.
The search groups placements sharing the same substitution and discards
impossible orderings. Long loops with many different consistent
substitutions can still require substantial work. Limit the gap to the
number of records that could actually be missing.

### Selective lookup timings

The [paired benchmark](../crates/spectral/examples/pattern_lookup.rs) times
SQLite history loading plus both comparisons. The baseline rebuilds the full
index for each window, as the earlier pattern turn did. Both paths use the
same current parser. This measures one stage of a turn. It excludes retrieval,
delivery, feedback, write time and dropping the returned index.

| Unrelated rows | First lookup speedup | Warm full scan | Warm selective | Warm speedup | Speedup after one local write |
|---:|---:|---:|---:|---:|---:|
| 1,000 | 0.9–1.1× | 0.85–1.27 ms | 58–70 µs | 14.5–18.1× | 13.2–14.7× |
| 10,000 | 1.3–1.4× | 10.57–12.42 ms | 104–105 µs | 101.9–118.3× | 100.5–116.8× |
| 50,000 | 1.5–2.0× | 64.06–66.70 ms | 133–148 µs | 449.3–481.2× | 369.0–609.4× |

Ranges span two local release runs on a busy Apple M4 with Rust 1.97.1.
Each run measured one first lookup, 33 warm pairs and 33 pairs with a fresh
local write before each pair. Speedups divide the full median by the
selective median within each run. The first lookup builds the projection
and can cost more than scanning a small history. At 50,000 unrelated rows,
warm selective p95 was 235–332 µs and post-write p95 was 386–657 µs.

The fixture alternates two export workflows and changes the observed values.
Each has eight eligible episodes, including a conflicting loop and an
unfinished run. Private and active-session rows cannot vote. All 402 pairs
matched on both tiers, including witnesses and parameter differences.
Real gains depend on how many episodes share the final cue.

```sh
cargo build --release --locked -p spectral --example pattern_lookup
for n in 1000 10000 50000 50000 10000 1000; do
    target/release/examples/pattern_lookup "$n" 33
done
```

## Public event-log replay

The [Helpdesk and BPI 2012 W logs](https://github.com/verenich/ProcessSequencePrediction/tree/master/data)
come from [Tax et al.'s next-activity study](https://arxiv.org/pdf/1612.02130#page=8).
We used a custom temporal split with a strict cutoff, dropped ties and cases
crossing the cutoff, and allowed the brain to abstain. These numbers are
specific to this replay. A recorded transition says what followed, without
telling us what an agent should do.

| Log | Earlier cases | Test cases | Cases with eligible prefixes | Prefixes | Distinct windows |
|---|---:|---:|---:|---:|---:|
| Helpdesk | 2,446 | 1,230 | 1,146 | 1,537 | 49 |
| BPI 2012 W | 5,626 | 3,220 | 2,270 | 17,484 | 3,039 |

### Does a majority predict the next step?

**No advantage on matched prefixes.** Helpdesk gave identical choices on
all 1,444 shared answers. On BPI, using the sequence majority instead of
the most frequent transition after the final cue improved 49 answers and
hurt 110. The paired difference was −0.51 percentage points
(95% case bootstrap interval −0.72 to −0.31). Both methods were wrong on
three additional changes. Counting every transition after the same ordered
steps gave the same choices as the sequence majority wherever it answered.

| Log | Method | Answered | Coverage | Accuracy when answered | Correct / all probes |
|---|---|---:|---:|---:|---:|
| Helpdesk | Most frequent transition from last cue | 1,523 | 99.09% | 63.76% | 63.18% |
| | Episode majority from last cue | 1,455 | 94.66% | 66.05% | 62.52% |
| | Most frequent transition from ordered steps | 1,515 | 98.57% | 65.08% | 64.15% |
| | Episode majority from ordered steps | 1,444 | 93.95% | 66.14% | 62.13% |
| BPI 2012 W | Most frequent transition from last cue | 17,484 | 100.00% | 78.73% | 78.73% |
| | Episode majority from last cue | 0 | 0.00% | — | 0.00% |
| | Most frequent transition from ordered steps | 17,432 | 99.70% | 78.00% | 77.77% |
| | Episode majority from ordered steps | 11,962 | 68.42% | 81.39% | 55.69% |

The conditional percentages use different subsets. In particular, the
81.39% and 78.73% figures on BPI cannot be compared directly. A stricter
rule selected easier cases. This is why the comparison remains evidence for
inspection and never chooses the agent's next action.

### Can the brain cite an exception after the fact?

**Exploratory follow-up.** After seeing the prediction results, we added
a separate check for precedents. We kept the original histories, windows,
votes and test split. The reader enumerated every recorded successor before
the evaluator looked up the actual next event.

Across the logs, **2,715 observed events differed from a sequence majority**.
For 2,395 of those, an earlier episode unambiguously supported that alternative.
One more had a record only in an unresolved episode. The remaining 319 had
no visible record after the matched steps. That gives **2,396 citable
precedents (88.25%)**. This percentage describes retrospective coverage among
the disagreements. It does not measure prediction accuracy or usefulness.

| Log | Majority differed | Alternative with a vote | Only unresolved evidence | No record |
|---|---:|---:|---:|---:|
| Helpdesk | 489 | 473 | 1 | 15 |
| BPI 2012 W | 2,226 | 1,922 | 0 | 304 |

Counting across **all** BPI prefixes, 2,839 actual successors were present
only in conflicting or unfinished episodes. Treating those as votes would
overstate agreement. Discarding the episodes would lose real observations.
The [follow-up audit](episode-followups.json) separates the two.

### Check the evidence locally

The [saved evidence](assets/episode-evidence.zip) contains counts, activity
codes and offsets of supporting records. No source CSVs, user memories or
executables are included. Python 3.10+ can check the results without Rust.
Download the two original files from the [study repository](https://github.com/verenich/ProcessSequencePrediction).
The evaluator verifies SHA-256 before loading them.

```sh
mkdir -p episode-data
for log in helpdesk bpi_12_w
do
  curl -fL "https://raw.githubusercontent.com/verenich/ProcessSequencePrediction/master/data/$log.csv" \
    -o "episode-data/$log.csv"
done

python3 -m zipfile -e docs/assets/episode-evidence.zip episode-saved
python3 -B scripts/episode_replay.py --data episode-data --rescore \
  --runs episode-saved --output episode-saved/results.json
diff -u docs/episode-results.json episode-saved/results.json
python3 -B scripts/check_episode_followups.py --data episode-data --rescore \
  --runs episode-saved --output episode-saved/followups.json
diff -u docs/episode-followups.json episode-saved/followups.json
```

To rebuild the reader, use the repository commands below. The public replay
bulk-loads the original activity codes into a temporary brain's primary event
table, using one key per event. It tests the same `Brain::episode_index` API
as the example. It bypasses ingestion, fingerprint enrollment and feedback.
The example and integration tests separately exercise regular memory writes.

```sh
cargo test --locked -p spectral --test episode_comparison
cargo build --release --locked --no-default-features -p spectral --example episode_replay
reader=target/release/examples/episode_replay
python3 -B scripts/episode_replay.py --data episode-data --reader "$reader" \
  --runs episode-fresh --output episode-fresh/results.json
python3 -B scripts/check_episode_followups.py --data episode-data --reader "$reader" \
  --runs episode-fresh --output episode-fresh/followups.json
diff -u docs/episode-results.json episode-fresh/results.json
diff -u docs/episode-followups.json episode-fresh/followups.json
```

The recorded run used a temporary offline workspace with cached dependencies.
Crates.io was unreachable. The build excluded two external benchmark crates,
Criterion and optional fastembed dependencies. The source files were shared
with the repository and the repository manifests were unchanged.
