# Did an earlier run come back to this action?

30 December 2026 · [Live runs](LIVE_RUNS.md) · [Aggregate results](assets/workflow-returns.json)

An agent read a record, checked an invoice and is considering reading the
record again. Three earlier runs contain those same actions. One continued
by reading the record again. The other issued a refund. A third stopped
after checking the invoice. The agent can inspect all three histories
without changing its current position or giving any record use credit.

Use **return evidence to check a specific precedent**. In the development
replay a rule requiring such a precedent missed five correct suggestions
on net at a fixed review budget. The feature is opt-in. The live workflow
ranking, automatic evidence pack and feedback rules stay unchanged.

## Inspect the sources

Start with a workflow index built for the same audience, clock and session
using `WorkflowConfig::latest_action()`, `projected()` or `labeled()`.
Feed it only actions and observations the agent actually experienced.

```rust
use spectral::WorkflowEvent::Action;

let mut cursor = index.cursor();
cursor.extend(&[Action("read record"), Action("check invoice")])?;
if let Some(report) = cursor.return_path("read record") {
    let other = report.episodes() - report.returning() - report.unfinished();
    println!("{} returned, {other} continued differently, {} unfinished",
             report.returning(), report.unfinished());
    for case in report.witnesses() {
        let start = &case.prior[0].memory.key;
        let next_key = case.next.map(|step| step.memory.key.as_str());
        println!("{start} led to {next_key:?}");
    }
}
```

`cursor.snapshot().return_path(action)` freezes the live run. On a delivered
turn prepared with that cursor, call `turn.workflow_return(action)`. An
inspection creates no receipt. Discard snapshots when the underlying
records, time, session or permission change.

* Start at the **most recent** visit to the proposed action. Match every
  action from there through the current one in order, byte for byte.
  The current action itself would be an immediate repeat. It is ineligible.
* Select the **first complete match** in each eligible historical episode
  before looking at the outcome. A loop cannot add votes. This can find
  a later position than `compare()`, which anchors at the first occurrence
  of the latest action. Keep the two counts separate.
* Observations do not need to match. Each `prior` slice includes the
  original observations from the earlier action up to the next action
  or the end of the episode. `next` exposes the next recorded action,
  including alternatives. Unfinished runs stay in the denominator.
* `None` means the comparison is unavailable. This includes an invalid
  cursor, an unobserved target, the current action and the default
  from-start index. A valid comparison with zero episodes means no
  matching path was found. A matched path with zero returns is different.

## What failed on real conversations

The [ABCD dataset](https://aclanthology.org/2021.naacl-main.239/) records
customer service conversations. We replayed all 29,190 decisions in five
episode-disjoint training folds and 3,684 decisions in 1,004 development
conversations. Each prefix uses the actual history. A return means the
next recorded action occurred earlier with a different action since.
The 92 immediate repeats on development are separate. No reserved split
or paid inference was used. Development had already informed earlier work.

| Development observation | Count |
|---|---:|
| Actual returns | 45 |
| Two-action paths with a witnessed return | 22 of 31 |
| Longer paths with a witnessed return | 3 of 14 |
| Actual returns outside the labeled top three | 22 |
| Of those, with a witnessed return | 9 |

Of the 20 missed returns, nine followed a path absent from the archive.
Eleven followed a known path that never led straight back to the earlier
action. For one of those eleven every matching record ended there.

Across 1,688 decisions with a possible return, agents could check 2,922
distinct earlier actions. Requiring one earlier example of the exact
return produced 25 correct suggestions and **991 wrong ones**. Even
requiring a return in at least 10% of matched episodes gave 15 correct
and 54 wrong. Just checking that this action once followed the latest
step gave 42 correct and 2,676 wrong. These are candidate counts. Several
can occur at the same decision.

This distinction matters when an agent says it has seen this before.
Of the 2,718 proposals supported by the latest action alone, **1,702 had
no example of the same action path followed by a return** under the
one-vote rule. The shorter comparison is still useful when labeled as such.

With one extra inspection beyond the existing top three, the highest
historical return rate recovered eight missing actions in 832 inspections.
The latest-action control recovered 12 in 1,532 inspections. On the same
832 decisions it recovered seven. Both rules break ties by count, then
recency, and abstain without support.

### What if review time is limited?

After seeing those results we compared five ways to choose one **different**
action from the live leader. Each rule may nominate one earlier action per
decision, then spend 5% of the decision count on the highest scoring
nominations. The same exercise at 1% checks a tighter budget. We break
ties within a decision by recency and across decisions by opaque key.
The existing [context reader](WORKFLOW_FIRST.md) uses a local encoder.
A witnessed return requires at least one matching source. The product
uses the context score times the exact historical return rate.

| Review rule | Correct in 1,460 training reviews | Correct in 184 dev reviews | Correct in 37 dev reviews | Correct leaders displaced if all 184 suggestions were taken |
|---|---:|---:|---:|---:|
| Frequency after latest action | 50 | 11 | 2 | 132 |
| Exact return rate | 50 | 8 | 3 | 137 |
| Context score | 79 | 14 | 8 | 93 |
| Context with witnessed return | 66 | 9 | 4 | 101 |
| Product | 63 | 9 | 4 | 112 |

Requiring a witnessed return found three development corrections the context
reader missed and lost eight it found. That leaves too little coverage
to justify a filter. A log can establish a precedent without telling us
whether the agent should follow it. The comparison measures recorded next
actions, with no judgment of task success.

## Recognition cost

The [index](../crates/spectral-ingest/src/sqlite_store/encounter/workflow/returns.rs)
uses adjacent action pairs as search keys. It builds once on the first
eligible request and shares that work across snapshots. For two actions it
borrows the counts and source locations directly. For longer paths it probes
the least frequent adjacent pair and verifies the complete path at each
candidate position. All occurrences remain searchable. A common pair by
itself cannot prove a longer match. Storage grows linearly with the indexed
actions and episodes. No live queries are cached.

On an Apple M4 each development run checked 2,922 candidates, including
1,635 two-action paths. Here are the first eligible call in milliseconds
and median / p95 warm latency in microseconds per candidate. The first
call includes the additional pair index. Preparing the ordinary workflow
index separately took 1.47 seconds on the first run.

| Run | Cold, ms | Counts, µs | With all sources, µs | Last-action control, µs |
|---|---:|---:|---:|---:|
| 1 | 2.65 | 0.500 / 22.250 | 3.625 / 27.209 | 14.146 / 96.500 |
| 2 | 2.43 | 0.583 / 30.166 | 4.125 / 34.667 | 16.291 / 100.875 |
| 3 | 2.41 | 0.500 / 23.667 | 3.625 / 27.292 | 14.271 / 91.250 |

The common two-action case drives the median. On the first run, counts
took 0.29 µs at the median for two actions and 4.46 µs for longer paths.
The p95 for those longer paths was 40.04 µs. Read the [separate timings](assets/workflow-returns.json)
before extrapolating to workflows with a different mix of path lengths.

The [Rust replay](../crates/spectral-bench-accuracy/examples/agent_memory/actions/returns.rs)
also indexes every occurrence of the last action independently. This control
starts with integer IDs and returns matching row positions. Spectral takes
an action string and returns counts and a source iterator. Materialization
collects that iterator into a list of borrowed record slices. The timer
stops before sorting, checking source identity or reading the text.
The control runs second. Timings exclude SQLite loading, index preparation,
cursor updates, model work and I/O. They describe one lookup on a prepared
index, with other local work running.

In every run the control compared the key of every intervening record
and the next key, or its absence. The [Python audit](../scripts/agent_memory/workflow_returns.py)
separately enumerated the action windows and checked all counts. The
25,590 lookups across training and development contained 8,567,085 episode
matches, counting each query separately. All checks agreed. Replaying
all 30 previous methods on the 3,684 development decisions reproduced
the earlier prediction file byte for byte, including source keys and scores.
The [public API tests](../crates/spectral/tests/workflow_evidence.rs)
also compare short loops exhaustively and cover edits and audience scope.

## Reproduce

Follow the [first-choice replay](WORKFLOW_FIRST.md#reproduce-the-comparison)
through creation of the five training folds, their predictions, development
predictions and context files `c-0.jsonl` through `c-4.jsonl` and
`dev.jsonl` in `$R`. Only the review comparison needs those context scores.
The Rust lookup itself takes plain local inputs. Use a fresh directory
and keep all case-level records and keys local.

```sh
set -eu
umask 077
T="$OUT/returns"
mkdir "$T"
for i in 0 1 2 3 4
do
  "$BIN" workflow-returns "$OUT/folds/$i/inputs" "$T/$i.jsonl"
done
for run in dev dev2 dev3
do
  "$BIN" workflow-returns "$DATA/inputs" "$T/$run.jsonl"
done
python3 -B "$S/workflow_returns.py" "$DATA" "$OUT/dev.jsonl" "$OUT/folds" \
  "$T" "$R" --repeat "$T/dev2.jsonl" --repeat "$T/dev3.jsonl" > "$T/report.json"
```
