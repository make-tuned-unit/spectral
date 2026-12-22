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

## Read an action comparison

The default requires the full sequence of prior actions from the start.
`WorkflowConfig::latest_action()` instead anchors to the first occurrence
of the latest observed action in each earlier run. Additional matching
actions strengthen the comparison. A loop can contribute one vote.
`WorkflowConfig::projected()` uses the same anchor and adds a second score
that accounts for overlap among prior cases.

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
