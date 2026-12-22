# Which notes did the agent use last time?

An export stops at row 219. Two manuals have the same track record across
four sessions. Each was used twice, rejected once and ignored once. The
search text and the final alert were identical in all four sessions.

The earlier steps tell the two histories apart. Here is what the
[example](../crates/spectral/examples/situation_outcomes.rs) finds after
closing and reopening the brain.

| Source | Monthly ledger → staging → alert | Annual archive → remote storage → alert |
|---|---|---|
| Staging notes | Used twice | Rejected once, ignored once |
| Storage notes | Rejected once, ignored once | Used twice |
| Legacy notes | Used once, rejected once | Ignored twice |

An agent can now say “Both prior ledger sessions used the staging notes.
The reports disagree about the legacy notes.” It still needs evidence of
the actual repair before it can claim the export succeeded.

The caller retained a label for each receipt. Matching the legacy receipts
against those labels locates the use in January and the rejection in
February. The brain returns neither the run labels nor the session IDs.

Run the example in a temporary brain. It submits every report twice,
restarts, then reads both histories without issuing another search.

```sh
cargo run -p spectral --example situation_outcomes
cargo test -p spectral --test situation_outcomes
```

## Use it in an agent

1. Capture the steps the agent observed. Keep the search query, retrieved
   passages and predictions separate from the observations.
2. Give the run a stable session ID. Reuse it across retries and turns in
   the same run. A new ID for each retry would inflate the session count.
3. Inspect earlier reports. If there are none, leave the question open.
   Use [episode comparison](EPISODES.md) to ask what happened next.
4. Opt in when delivering sources. Report only the outcomes you observed.

```rust
use spectral::{Brain, MemoryOutcome, RecognitionContext, TurnRequest, Visibility};

let home = tempfile::tempdir()?;
let brain = Brain::open(home.path())?;
let steps = ["Opened monthly ledger", "Wrote to staging", "Export stopped at row 219"];
let context = RecognitionContext::empty().with_session("ledger-run-123");
let scope = Visibility::Team;
brain.remember("staging", "Export recovery notes for a stale staging lock", scope)?;

for row in brain.situation_outcomes(&steps, scope, &context)? {
    println!("{}  {:?}  {:?}", row.memory.key, row.verdict(), row.memory.source);
    println!("Evidence  {:?}", row.witnesses);
}

let turn = brain.turn_in_situation(
    &TurnRequest::query("export recovery notes", scope)
        .with_observations(&steps)
        .with_context(context),
)?;
// Here the agent explicitly quotes one record in its answer.
if let Some(note) = turn.hits.iter().find(|hit| hit.key == "staging") {
    println!("From the staging manual — {}", note.content);
    brain.record_turn_outcome(&turn.receipt, &[("staging", MemoryOutcome::Used)])?;
}
# Ok::<(), anyhow::Error>(())
```

Ordinary `turn` calls continue to work without linking observations.
Keep the receipt with the agent's run record. Feedback for a source absent
from the receipt is rejected. Leave a source unreported if its use is unknown.
Reviewing history creates no delivery, changes no ranking and reinforces
no memory. The result is ordered by source key. Each row includes the
current memory, its provenance and four session counts.

## Read the counts

Each eligible session contributes once per source. Multiple turns and
retries within a session cannot make one session look like two.

| Reports about this source in one session | Count incremented |
|---|---|
| Used, with no rejection | `used_sessions` |
| Wrong, with no use | `wrong_sessions` |
| Both used and wrong | `mixed_sessions` |
| Only ignored | `ignored_sessions` |
| No explicit report | None |

Any mixed session, or use and rejection in separate sessions, gives
`Contested` regardless of the majority. Otherwise the verdict is
`Rejected` for any rejection, `RepeatedUse` for at least two sessions
with use, `SingleUse` for one, or `IgnoredOnly` for explicit non-use alone.
An empty result means there is no eligible report. It implies no judgment
about the sources.

### Check a claim against the receipts

`row.witnesses` comes from the same database read as the counts. Match the
IDs to `TurnReceipt.id` in the caller's records. The sample includes up to
two distinct sessions for use alone, one receipt each for rejection and
explicit non-use, and one paired use and rejection from the same disputed
session. Selection is deterministic by receipt ID. The sample stays small
even as the counts grow. A receipt identifies a delivery. A caller's report
can still be wrong.

## Boundaries and ownership

- Supply 2–16 nonblank observations with at least two distinct values.
  The entire sequence must match byte for byte, including order, case and
  whitespace. A shorter ending or a paraphrase does not inherit credit.
- The lookup excludes the live session. It considers reports committed
  strictly before the context clock. Create a fresh context for a later
  review. Delivery and commitment use the actual write times.
- Both the original delivery scope and current source visibility must allow
  the read. Spectral checks the source version and validity before counting.
  Changing the content breaks the association even if the old text returns.
  Voiding a turn or committing without reporting a member drops its link.
- The local ledger stores a length-delimited BLAKE3 fingerprint of the
  observations. People with database access can test guesses. Choose a
  scope that protects the observations and keep the database private.
- The owner can call `brain.unlink_situation(&steps)?` to clear matching
  links across **all scopes and sessions**. The return value counts delivery
  members. Source records, feedback and prior reinforcement remain intact.
  Future opted-in turns can create fresh links.

## When a parameter changes

Use `brain.situation_outcomes_by_template(&steps, scope, &context, true)?`
to inspect similar reports separately. For example, if the export stopped
on `prod-7`, this can find an earlier stop on `prod-4`. Passing `false`
includes exact reports too. A manual containing the literal text
`prod-<num>` belongs to a separate group. In the displayed template, a
doubled opening bracket marks a literal opening bracket.

Older releases used the same fingerprint for some literal tags and
substituted values. For those groups, Spectral can still retrieve earlier
reports by their exact observations. It omits ambiguous older reports
from cross-run comparisons when the observed text differs. Current
deliveries use separate fingerprints. Groups without an opening angle
bracket in their normalized template retain their original fingerprints.

`brain.unlink_situation_template(&steps)?` removes the structural link
across scopes and sessions, including the corresponding broader legacy
group. It keeps exact links and reported outcomes. See the
[restart and compatibility tests](../crates/spectral/tests/situation_outcomes.rs).

## Check the lookup under load

```sh
cargo run --release -p spectral --example situation_latency -- 50000 400
```

The [timing example](../crates/spectral/examples/situation_latency.rs)
creates two reports through the public API and checks that both count. It
then inserts 50,000 synthetic reports for the **same source** under unrelated
fingerprints. Each read must reproduce the complete original answer.
It discards eight warm-up reads per condition and reports median and p95
lookup time. This fixture tests isolation and local lookup cost. It cannot
measure whether agents make better decisions in real workflows.

### Local run on 15 December 2026

All 4,000 measured reads in five pairs of runs reproduced the full answer,
including the receipt IDs. The median of the five run medians was 23.0 µs
before insertion and 23.1 µs afterward. Individual medians varied between
22.4 and 51.3 µs on this shared machine. Treat this as a local check.

| Unrelated reports | Median lookup time by run (µs) | p95 by run (µs) |
|---|---|---|
| 0 | 50.1, 23.0, 30.0, 22.9, 22.4 | 78.3, 123.3, 106.8, 95.8, 61.1 |
| 50,000 | 23.3, 51.3, 23.1, 22.5, 23.0 | 122.0, 110.9, 86.2, 79.3, 70.5 |

These runs used an arm64 Mac, Rust 1.97 and an offline workspace with
the same changed Rust sources. The registry was unavailable. The build
excluded external benchmark crates, Criterion and optional embedding
dependencies. To match the timing profile, use `--no-default-features`
with release optimization level 2, 16 codegen units and LTO disabled.
