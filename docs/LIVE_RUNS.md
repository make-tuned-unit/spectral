# Resume a live run

An export stalls after the agent reads its destination. During a restart
the agent loses one response from the worker. Two earlier runs continued
by inspecting a lease. A third checked a quota. A fourth ended at the
stall. Checking the original destination would change the answer.

Run the [complete example](../crates/spectral/examples/live_handoff.rs)
in a temporary local brain.

```sh
cargo run -p spectral --example live_handoff
```

The agent retrieves a manual and finds four compatible histories. It asks
for the record immediately before the stall. The independent audit log
says `Archive`. Only `run-3-4` fits, and it records a quota check.
The records cannot establish whether that action fixed the problem.
Only the manual receives feedback.

## Three questions for the same turn

| Question | Evidence | Limit |
|---|---|---|
| Does this feel like an earlier run? | `current_position()` gives a tentative historical record, a possible successor and the number of misses. | Similar topics can occur in different runs. A positive miss count means the earlier match is being held through an interruption. |
| Where could these exact observations have occurred? | `replay_location()` finds a unique ending, two witnesses to ambiguity, or no placement. `replay()` gives every compatible ending and lazily enumerates paths. | One ending can have several paths. Inspect `unique_path()` before describing an omitted record. |
| What actions followed under similar conditions? | `workflow()` exposes the eligible runs, observed actions, alternative next steps, witnesses and unfinished histories. | The best contextual match can disagree with the majority. Neither is proof of success. |

The caller supplies a clock, audience and active session. Build a tracker
and a workflow index from the same brain. Designate two separate wings for
observations and actions. Each historical workflow needs an unambiguous
order and must consist entirely of records in those wings. Keep an action's
label separate from its response. Labels compare by exact bytes.

```rust
let mut stream = brain.routine_tracker(Team, &ctx)?;
let index = brain.workflow_index_with(
    Team, &ctx, "observe", "act", WorkflowConfig::projected(),
)?;
let mut flow = index.cursor();
for (text, wing, event) in [
    (start, "observe", Observation(start)),
    (check, "act", Action(check)),
    (stop, "observe", Observation(stop)),
] {
    stream.observe(text, wing, ctx.now);
    flow.observe(event)?;
}
let seen = [start, check, stop];
let request = TurnRequest::query("checkpoint manual", Team)
    .with_context(ctx.clone())
    .with_observations(&seen);
let turn = brain.prepare_turn(&request)
    .with_harmony_kept(HarmonyConfig::full(), 1, 1024)
    .with_history()
    .with_routine(&stream, 3, 1)
    .with_workflow(&flow)
    .deliver()?;
```

The three channels get the same observations here because the caller
explicitly supplied them. The plan freezes both independent streams.
Retrieval, tentative predictions, prior episode text and proposed checks
never advance them. A caller can ask about a manual without presenting
its query as a live observation.

## Verify the live position

`with_routine(&stream, 3, 1)` checks the last **three nonblank inputs**.
At most **one historical record** can be skipped between them, in total.
Choose 2–16 observations and 0–16 missing historical records. A previously
unseen input breaks the exact run. Spectral will wait for enough new
observations to satisfy the original window. The tracker keeps up to 16
reference IDs and shares the immutable episode catalogue across snapshots.

```rust
if let Some(routine) = &turn.routine {
    if let Some(prior) = routine.replay() {
        for shared in prior.common_following() {
            println!("All placements continued with {shared:?}");
        }
        if let Some(question) = prior.next_check() {
            println!("Consult the original log {} records back", question.steps_back);
        }
    }
}
```

Use [the gap recovery rules](EPISODES.md#recover-a-run-with-a-gap) for
`confirm_prior`. Keep the alternatives open if a separate log is missing,
contradictory or uses different record boundaries. A routine comparison
has no effect on retrieval scores, delivery membership or learned credit.

## Locate the recognized records

Suppose a worker printed “waiting” three times and then “expired”.
The agent saw two waits and the expiry. With one gap allowed, three
placements fit. The expiry has one certain source. Either wait could
correspond to the middle record, but the same occurrence cannot count
for both. A strong fingerprint for each wait alone cannot settle this.

Call `recognition_map` on a turn with history. It uses only the turn's
observations. The tracker may have been listening to a different stream.

```rust
if let Some(map) = turn.recognition_map(1) {
    for (i, point) in map.observations.iter().enumerate() {
        if let Some(record) = point.fixed {
            println!("Every path matches observation {i} to {}", record.key);
        }
        if let Some(hit) = point.delivered {
            println!("The turn also delivered it at rank {}", hit.rank + 1);
        }
    }
    println!("Fingerprint agreement {:?}", map.agreement);
    println!("Compatible runs {}", map.replay.episodes.len());
}
```

`fixed` requires the same record ID across **every path in every matching
episode**. Repeated text alone is insufficient. `delivered` links that
record to its receipt entry if it was independently retrieved. Nothing
in the map awards credit, changes ranks or adds a live observation.
When there is no full exact replay, the map is absent. The individual
verdicts, template comparisons and routine position remain available.

| WinnerAgreement | What an agent can conclude |
|---|---|
| `NoWinners` | Fingerprints identified no individual occurrence. The exact replay can still identify records. |
| `Incompatible` | No single path contains all the recognized IDs in observation order. Keep the competing evidence. |
| `SomePaths(path)` | This path fits all the IDs. Other placements disagree. Inspect `map.replay` before acting. |
| `EveryPath` | Every compatible placement has all the recognized IDs at their positions. Other observations may remain ambiguous. |

Only `Verdict::Recognized` constrains a position. To check a particular
combination of IDs separately, call `ending.path_through(&ids)`, using
one optional ID per observation. It walks the span once, choosing the
earliest legal match and keeping the final record fixed. Choosing an
earlier match only leaves more room for later constraints. The earliest
and latest alignments also bound each individual position. Where those
bounds agree, every alignment uses that occurrence. This works even in
the [loop test](../crates/spectral-ingest/src/sqlite_store/encounter/continuations/replay.rs)
with 300,540,195 possible paths and a 32-record span.

The design draws on [Wang's fingerprint alignment](https://www.princeton.edu/~cuff/ele301/files/Wang03-shazam.pdf)
and [research on when sequence matching helps](https://arxiv.org/abs/2503.06840).
Here an alignment is an ordered placement with bounded gaps. The check
leaves the original verdicts and alternatives intact. A matching path
alone cannot establish which action worked.

When a log retained only some words of each observation, try the
[fragment map](FRAGMENT_LOCATIONS.md). It keeps possible locations separate
from byte-exact occurrences and flags conflicts on fixed records.

## Check the entire window before a decision

The repeated ending “read destination, transfer paused” might usually lead
to a lease check. The only earlier **archive** export might have continued
with a quota check. A restarted agent needs both pieces of evidence.

```rust
if let Some(window) = turn.workflow_replay(1) {
    println!("{} of {} runs fit", window.episodes(), window.considered);
    for branch in &window.branches {
        for case in &branch.witnesses {
            println!("{:?} followed at {:?}", branch.action, case.next.memory.key);
        }
    }
    if window.majority().is_none() {
        println!("No majority among the matching runs");
    }
}
if let Some(pack) = turn.render_handoff(&Default::default(), 1) {
    println!("{pack}");
}
```

Use history and a workflow cursor for `workflow_replay`. Each run keeps the
decision point selected by the workflow. Match the **turn's** 2–16 record
texts byte for byte, in order, ending immediately before the action or at
the end of an unfinished run. The gap budget of 0–16 is shared across all
internal gaps. Nothing after the last input can be skipped. The text can
come from either wing. The cursor supplies the action history independently.

An empty report means the workflow state exists and no window fits.
`None` means an invalid window, unavailable history or no workflow comparison.
The evidence pack keeps the tentative routine position separate. It shows
where the entire turn fits, warns if a shorter majority contradicts a sole
ending and shows differences from the workflow's contextual leader and
unweighted majority. A [possible fragment match](FRAGMENT_LOCATIONS.md)
after an exact miss requires a verified routine. Check any omitted words.
Partial matches never supply votes.

Read `window.windows` from the last observation alone up to the entire
sequence. Each entry gives its length, total and unfinished runs, and any
strict majority with its vote count and an example record. The renderer
shows the final cue and changes in the majority along the way. One reverse
scan finds the longest matching suffix per run. Every shorter suffix
fits that run too.

Each matching run still counts once. A majority requires two witnesses
and more than half the matches, including unfinished runs. A witness's
weight describes the original comparison. The two views share runs, so
adding counts or weights would count evidence twice. The
[work log comparison](WORKFLOW_WINDOWS.md) shows where these views disagreed.

If an independent audit later recovers the destination, call
`recorded.replay(&audit, 0)` on the original `turn.workflow()` comparison
with the verified four records. This checks the same decisions without
another delivery. Only records on the original receipt can receive credit.

## Sharing the ordered history

When `with_routine` accompanies `with_history`, `with_pattern_history` or
`with_situated_harmony`, the turn checks the tracker against the brain,
audience, session, clock interval and current revision. An eligible tracker
can share one immutable catalogue across successive turns, even when their
observations differ. The first template comparison builds the structural
index for that catalogue. Later comparisons reuse it.

A tracker needs closed runs of at least two steps. A turn may also see a
single record or a prefix of an unfinished run. The tracker keeps template
hashes for single-record episodes so that a possible match triggers a fresh
store lookup. An uncertain interval or session exclusion can also cause a
fallback. A stale tracker still fails verification. The caller must discard
old snapshots after edits, deletions or changes of permission.

## Read an action comparison

The default requires the full sequence of prior actions from the start.
`WorkflowConfig::latest_action()` instead anchors to the first occurrence
of the latest observed action in each earlier run. Additional matching
actions strengthen the comparison. A loop can contribute one vote.
`WorkflowConfig::projected()` uses the same anchor and adds a second score
that accounts for overlap among prior cases.

To check a proposed return to an earlier action, use
[`turn.workflow_return(action)`](WORKFLOW_RETURNS.md). It checks the whole
action sequence since the most recent visit and exposes the original
records for every match, including differing outcomes and unfinished runs.

For a stream of readings, choose `WorkflowConfig::labeled()`. It adds
`WorkflowField::LastPerLabel` to the projected comparison. After
`pump: hot`, `pump: cool`, an action and `fan: off`, this field still
contains the cool pump and the stopped fan. The full history retains both
pump readings. The extra field pools words and pairs of consecutive words
from the latest record per label. Pairs stay within a record.

A label starts at the first byte with a letter and continues with letters,
numbers, hyphens or underscores up to 64 bytes. A colon, whitespace and
nonblank content must follow. Labels are case sensitive. A fresh reading
replaces the previous one even if none of its words are familiar.
This text convention supplies a ranking clue only. Authenticate the
source separately.

* `majority()` requires at least two independent runs and more than half
  of all eligible runs. Unfinished runs stay in the denominator.
* `leading()` requires a unique supported leader. A tie, or no overlapping
  observations at the start, leaves it empty. Read `counts_only` before
  attributing a match to text.
* `turn.workflow.as_ref().unwrap().explain(key)` gives the terms, fields,
  counts and contributions for a cited continuation. With a projection,
  `influences()` exposes each case's signed coefficient. Negative values
  offset overlapping evidence. They say nothing about failure.
* The direct score uses normalized observation similarity to the fourth
  power times squared action alignment. The projected rank combines one
  part direct share with two parts positive projected support relative to
  the strongest supported branch. Zero direct support cannot earn a boost.
  These scores are useful for ordering. They are uncalibrated.

The optional projection uses sparse regularized least squares over
historical cases at a single decision point. It fits indicators for actual
next steps and the unfinished group. It caches up to 32 columns, may use
two extra threads while preparing large indexes and solves a single system
on demand for wider inventories. The solver never stores a dense
cases-by-cases matrix. [Implementation and independent numerical
checks](../crates/spectral-ingest/src/sqlite_store/encounter/workflow/projection.rs)
show the equation and the residual tolerance.

## Timing a live turn

Run the [paired example](../crates/spectral/examples/recognition_map.rs)
with a run count and a sample count. These local measurements used the
release profile with optimization level 2 on a Mac mini running other jobs.

```sh
CARGO_PROFILE_RELEASE_OPT_LEVEL=2 cargo run --release -p spectral --example recognition_map -- 1024 96
```

Each synthetic export has five records. Three observations arrive with
one intervening destination missing. Every run has the same final
observation template, but the exact bytes identify one historical run.
Both arms use the same brain, time, session, inputs, full situated Harmony,
graph, dialogue, analogies, ledger rules and workflow comparison.
The control verifies and reads the routine separately. The integrated arm
attaches it to the plan. Both include synchronous delivery, inspection of
exact and pattern comparisons, the recognition map and routine location.

| Visible records | Tracker + workflow setup | Separate median / p95 | Shared median / p95 |
|---:|---:|---:|---:|
| 160 | 3.90 ms | 4.50 / 8.37 ms | 3.76 / 8.01 ms |
| 1,200 | 17.50 ms | 7.71 / 30.23 ms | 6.19 / 25.68 ms |
| 5,120 | 40.64 ms | 17.84 / 43.34 ms | 9.36 / 16.26 ms |

The example alternates which arm goes first and excludes eight warm-up
pairs. The timed interval starts after feeding the common observations to
the tracker and workflow cursor. Setup, ingestion, startup, equality checks
and any agent model are outside the interval. Across 288 measured pairs,
delivery digests, Harmony scores and attribution, fingerprint results,
episode comparisons, exact replays, winner agreement and workflows matched.
The loop and scope tests exercise disagreements and fallback separately.

A second run wrapped the same timed intervals with local process
instruction counts from macOS `proc_pid_rusage`. All 384 further pairs
matched. The median instruction counts fell from 41.5 to 39.2 million,
58.7 to 42.3 million and 124.3 to 52.5 million respectively. At 5,120
records the median fell from 15.01 to 7.14 ms and p95 from 97.52 to
36.22 ms. Setup took 290.14 ms on that repeat. The spread between runs
is one reason to compare the two arms on the same machine in alternation.

These timings describe warm turns with a frequent template. A new tracker,
a sparse template, an open episode or a different machine can change the
trade-off. The measurement establishes neither higher retrieval accuracy
nor speed relative to an audio recognition service.

## When to rebuild

A tracker or cursor remains a snapshot of its original clearance.
Rebuild and replay the independently observed events after a change to
membership, source data, audience, session, brain or clock eligibility.
Use `brain.verify_routine` before reusing the standalone tracker.
For delivery, Spectral also checks chronological order, the earliest
observation's eligibility interval and the turn cutoff. A stale plan
fails before issuing a receipt. A blank observation or an unknown action
breaks a workflow cursor. Start a fresh one for a new run.

Only `turn.turn.receipt` identifies sources eligible for
[explicit feedback](AGENT_TURN.md). The [restart integration test](../crates/spectral/tests/library_turn.rs)
combines a live routine, workflow, conversation search, recognition,
earlier outcome reports, graph facts and a read-only maintenance review.
It checks the private and active-session exclusions and the single receipt.
