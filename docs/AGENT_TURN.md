# Follow one decision through Spectral

A monthly export stalls. Two earlier runs continued by clearing a lock.
Someone rebuilt a folder in a third run. The agent has a general manual,
a staging checklist and a nearby maintenance notice. Which source should
it cite, and how much should it infer from the earlier runs?

Run the [complete example](../crates/spectral/examples/agent_turn.rs)
in a temporary brain. It needs no API keys or model downloads.

```sh
cargo run -p spectral --example agent_turn
```

The example creates three past episodes and a graph fact. An earlier
session used the staging checklist and rejected the general manual. After
a restart, a reviewer marks the checklist relevant. It moves from second
to first. The agent can inspect the displaced manual, the notice and the
episode that went differently. Only the checklist goes into its prompt.
Replaying its use report still leaves two sessions of use after reopening.

For a continuing operation, [resume a live run](LIVE_RUNS.md) with a frozen
routine window and recorded workflow decisions alongside the same receipt.

For a dated answer, [render the receipt as numbered sources](CALENDAR_ANSWERS.md).
The agent can look up a citation by number and check whether it supports
the answer before reporting use. Calendar hints are optional.
For a “when” question, the reader can also [select a time by citation](SOURCE_TIMES.md#using-a-reading).
The offered value stays attached to the numbered statement in that turn.

For an [extracted answer](SCENE_ANSWERS.md#checking-a-quote), call
`block.quote(number, words)` on the same delivery. The result preserves
the source wording and UTF-8 offsets. Use `block.dialogue_line(number)`
when the reader must choose between the speaker and the statement.
An optional [learned reader](LEARNED_SPANS.md#using-a-delivered-citation)
can propose a range with `block.predict_span(question, number, &model)`.
To compare the visible messages, use [citation selection](CITATION_CHOICE.md#how-to-try-it)
and keep the returned number alongside its quotation.
Review the meaning before reporting use.

If the answer might be in the reply to a retrieved message, number the
selected dialogue at delivery time. This keeps the original speaker's
date on each message, including the adjacent ones.

```rust
use spectral::{CalendarMode, TurnRequest, Visibility};

let request = TurnRequest::query("When did the shipment arrive?", Visibility::Team);
let (evidence, context) = brain.prepare_turn(&request)
    .deliver_cited_dialogue(6, 6000, CalendarMode::WithHints)?;
let prompt_evidence = context.text();
```

Keep `context` with the reply. For a one-based citation `n`, inspect
`context.source(n)` for support. If `context.via(n)` gives an anchor ID,
the reader cited a neighboring message. It earns no feedback credit and
the anchor earns none by association. For a verified direct citation,
`context.feedback_key(n)` gives the key to report against
`evidence.turn.receipt`. This remains an explicit decision by the agent.

For an event question where a reader returned a precise calendar day,
`context.period_for_answer(question, n, day)` can flag a copied recording
date. Review the [suggested period](PERIOD_ANSWERS.md) against the
event in `context.source(n)`. This reads only that source. A missing
suggestion leaves the answer unverified. Only use this check when the
recorded day represents the day of the statement.

For an [event-specific review](EVENT_DATES.md), use
`context.review_event_date(question, n, day)`. Inspect the matching words,
the proposed precision and the cited sentence. A review may withhold a
date when the source describes a different event. The check also covers
exact offsets such as “yesterday”. It never changes the reply or awards
credit. A missing review leaves the proposed day unverified.

For a short transcript excerpt, add
`with_reply_ranking(spectral::turn::ReplyRanking::Combined)` before
`deliver_cited_dialogue`. It inspects a larger pool within the same
byte limit, then numbers the chosen messages. This helps a short
answer compete with a question that repeats the search terms.
The [comparison](REPLY_RANKING.md) reports both the selection cost
and the effect on the reader. A speaker prefix is a text hint only.

The two limits count messages and UTF-8 content bytes including one
newline each. Numbering, dates and hints add bytes. Calling
`deliver_cited_dialogue` replaces any earlier dialogue limits and delivers
once. It copies the selected records into a stable source table so that
reordering the public evidence cannot change a citation in flight. Treat
the whole result as a snapshot at the requested clearance and rebuild it
when records or permissions change. A receipt alone can reopen the direct
members with `brain.cited_context`. It cannot reconstruct neighboring
messages from an earlier snapshot.

## Make a delivery

Here `brain` is open and `earlier` is the first session's receipt. Supply
the actual query and a reviewer's explicit judgments.

```rust
use spectral::{RecognitionContext, RenderOptions, ReviewJudgment, TurnRequest, Visibility};

let query = "Cobalt export recovery";
let steps = ["Monthly ledger opened", "Staging write stalled"];
let scope = Visibility::Team;
let review = brain.review_turn(&earlier, query, scope, &[("staging", ReviewJudgment::Relevant)])?;
let request = TurnRequest::query(query, scope)
    .with_observations(&steps)
    .with_context(RecognitionContext::empty().with_session("second"));
let evidence = brain.prepare_turn(&request)
    .with_reviews(&[review], 1)
    .with_history()
    .with_graph()
    .with_dialogue(3, 500)
    .deliver()?;
let context = evidence.turn.context_block(&RenderOptions::published());
```

Planning writes nothing. With no options, delivery follows the same
retrieval and recognition path as `brain.turn(&request)`. Each successful
`deliver()` creates one new occurrence. Keep its receipt for feedback.
Only observations supplied by the caller enter recognition.
For each observation the [recognition clock](RECOGNITION_CLOCK.md)
excludes the active session, unknown dates and versions first observed
at or after the supplied clock. Set the session ID even when you already
saved the incoming text. Otherwise a saved copy may look like a prior encounter.

| Option | Evidence you can inspect | Effect on delivery |
|---|---|---|
| `with_conversations(&index, messages, bytes)` | `conversation` gives the parts of each message's score: its own words, who said it, its neighbors and its whole conversation. `reused_conversation_index` reports whether the index was current. | [Conversation search](CONVERSATION_SEARCH.md) as `conversations-v2`. Every selected message is a source on the receipt. Requires a query. Call `refresh_conversation_index` first if anything was saved. |
| `with_routed_documents(&index, k)` | `routed_ranking` names the [direct scorer](ENGINE_LIFT.md) selected from the query. | Uses `routed-documents-v1` without relevance reviews. The last search selector wins. Requires a query and positive limit. |
| `with_recurring_cues(&index, k)` | [Recurring cues](RECURRING_CUES.md) exposes term votes and positions from both lookups in `recurring`. | `recurring-cues-v1` preserves the first two Passage hits and searches for terms shared by distinct texts. No training judgments required. Long statements use response search. |
| `with_reviewed_cues(&index, reviews, &model, k)` | [Reviewed cues](REVIEWED_CUES.md) keeps original match evidence in `ranks`. The active branch supplies `title_review` or `recurring`. | `reviewed-cues-v1` keeps scaled reviews on confident title matches. Otherwise, recurring cues can promote eligible matches for the original Passage query. Long statements keep response search. |
| `with_prepared_reviewed_cues(&prepared, &model, k)` | `reused_reviews` reports validation of prepared questions. | Same policy as `with_reviewed_cues`. Rechecks the clock, clearance and situation. |
| `with_cue_index(&terms)` | `indexed_cue_sources` counts the exact title and body pairs reused during cue selection. | [Prepare recognition keys](CUE_COST.md) for either cue reader. This option leaves the selected policy unchanged. Missing or edited text uses live extraction. |
| `with_reviews(reviews, k)` | `ranks` shows both one-based positions, scores, supporting reviews and any rejection for the union of the two top-k lists. | Selects the `reviewed-v1` policy. Requires a nonblank query and positive limit. An empty slice gives the direct Passage ranking. |
| `with_reviewed_index(&index, reviews, k)` | `reused_document_index` reports whether a caller-supplied index passed validation. | Same search and receipt policy as `with_reviews`. Updates a local copy on a mismatch. |
| `with_title_reviews(&index, reviews, &model, k)` | [Title reviews](TITLE_REVIEWS.md) expose the matched terms and bonus for each adjusted rank in `title_review`. | `title-reviews-v1` matches title terms within the first 100 reviewed Passage results. Longer statements keep response search. |
| `with_title_reviews_v2(&index, reviews, &model, k)` | [Scaled reviews](SCALED_REVIEWS.md) include the extra support in `ranks` before matching titles. | `title-reviews-v2` lets a weak direct match enter the first 100 on the strength of explicit reviews. A rejection or dispute vetoes both bonuses. |
| `with_prepared_title_reviews_v2(&prepared, &model, k)` | `reused_reviews` reports whether the question index passed validation. | Same policy as the unprepared call. For version 1 use `with_prepared_title_reviews`. Both recheck the turn clock and situation. |
| `with_history()` | `prior_outcomes` shows explicit reports from other sessions. `episodes()` compares the final cue and repeated sequence with earlier continuations. | Links this delivery for future reports. In reviewed search a rejected or contested source loses its review bonus and keeps its direct score. |
| `with_pattern_history()` | Adds `pattern_episodes()` for [recurring observations with changed values](EPISODES.md#when-the-values-change). The evidence pack shows exact and structural histories separately and flags conflicting majorities. | Same delivery linkage as `with_history()`. Episode witnesses receive no use credit. |
| `with_graph()` | `graph` contains visible facts up to two hops from entities in the query, plus linked documents. | Adds evidence separately. Without a query the lookup is skipped. |
| `with_dialogue(turns, bytes)` | `dialogue` contains delivered anchors and nearby visible conversation records within both budgets. A neighbor's `via` identifies its anchor. | Uses the chosen hits without a second search. |
| `with_passages(&model, packing)` | [Meeting passages](MEETING_PASSAGES.md) scores overlapping windows in the same visible episode. Each source keeps its own ID and any link to a direct hit. | Pair with dialogue delivery. The last reply or passage selector wins. Only direct hits can earn feedback. |

For history, use one stable ID per session and 2–16 nonblank observations
with at least two distinct values. A prior report must match the **entire
ordered sequence** byte for byte. An [episode comparison](EPISODES.md)
can also explain a shorter shared ending. That shorter match cannot veto
a review. What followed a stall does not prove what solved it.

## Report what helped

Render only `evidence.turn.hits` with `context_block`. Graph facts, episode
witnesses, displaced sources and neighboring records gain no receipt
membership through inspection. If the agent actually used the checklist,
report it using the same receipt on every retry.

```rust
brain.record_turn_outcome(&evidence.turn.receipt, &[("staging", spectral::MemoryOutcome::Used)])?;
```

Only `Used` earns reinforcement, and only in a scope as wide as the source's
own visibility, because all its readers share the score. Report `Wrong` for a
rejection, `Ignored` for known non-use and omit a key when its outcome is
unknown. The [situation ledger](SITUATION_OUTCOMES.md) counts sessions and preserves
disagreement. A feedback commit records one event even when the set of
used sources is empty. Temporal agent turns wait for that commit. Standalone
`recall_topk_fts` records its own retrieval event. The internal verification
search during `forget` leaves no retrieval event.

[Evidence boundaries](EVIDENCE_BOUNDARIES.md) explains which sources can
contribute to a turn and when feedback affects the selection. A retained
conversation index is shared by searches at one clearance. Searches at
different clearances can score concurrently.

## Ownership and cost

- `review_turn` verifies the query hash, live delivery, membership and source
  version against the ledger. A review can be no more public than the
  request, original delivery and current sources allow. It creates a
  caller-owned [relevance review](REVIEWED_SOURCES.md) without recording
  use. The ledger doesn't store the raw query.
- Protect returned evidence and reviews at their original clearance.
  Discard them after edits, deletion, voiding a receipt or a permission
  change. The brain cannot revoke copies an application already holds.
- Document search needs an index over visible, valid memories. A history
  turn looks for the final cue and loads complete matching episodes.
  This retains the later events that disqualify an episode or contradict
  an earlier continuation. The public `episode_index` still builds the
  full snapshot for repeated comparisons with arbitrary cues.
- The request clock scopes historical reads. Feedback uses actual write
  times. When a turn finds that a write landed while it gathered its
  evidence, it starts over. The interrupted try records no delivery and no
  feedback. A write through the same open brain that comes after the turn
  started over waits up to half a second before it writes. Writes that
  were already under way, and writes by another program, do not wait. If
  they keep landing, the turn returns `Error::Changed` after at least six
  tries and half a second.
- A turn can only check a workflow index or a routine tracker that was
  built before it. If a write has made one stale, the turn fails with an
  `Error::Schema`, also when it had started over before. Rebuild it and
  ask again.
- The graph, recognition store and primary database do not share a
  transaction. Graph visibility uses current permissions and preserves no
  history of earlier permission settings.

## Measure the cost of a repeated turn

For repeated questions at one clearance, build
`let index = brain.document_index(scope)?;` once. Use
`.with_reviewed_index(&index, &[review], 1)` in place of `.with_reviews(...)`.
When the index covers every visible row, Spectral records the interval
in which all are observed and valid. On the same open brain, an unchanged
primary revision, matching clearance and a clock inside that interval
allow it to read just the selected sources. The turn checks the revision
again after reading. It always reads feedback and selected metadata afresh.

If any condition fails, the turn compares all current ordered keys and
source revisions at the requested scope. A mismatch updates a copy of the
index for that turn. Even an unrelated edit can affect the corpus
statistics. The fallback never mutates the supplied index, so it pays for
the copy on every turn. After a change, call
`brain.refresh_document_index(&mut index)?`. It reads and tokenizes only new
and edited memories, and every score then equals a new index's. With 4,000
notes, a refresh after one save took 28 million CPU instructions and the
next turn 6 million, where a turn on the stale index took 224 million.

```sh
cargo run --release --no-default-features -p spectral --example agent_turn -- --timing 1000 100
```

This runs on the example brain, then adds 1,000 unrelated inventory
records in groups of five. Each phase rotates the order of three variants,
discards eight warm-up rounds and measures 100 deliveries per variant.
The timer includes planning, retrieval, recognition, receipt creation,
rendering and the episode comparison when enabled. Index construction is
reported separately for the reuse variant. Setup and assertions are
outside the timer. Timed turns receive no feedback.

Compare the two combined variants. Every round must recover the same
checklist, full rank comparison, historical exception, graph fact and
neighbor. The reviewed-only control shows the cost of omitting the extra
evidence. These are synthetic, warm, single-process timings.

### Initial index reuse measurements on 15 December 2026

These runs predate the revision and clock checks that let a turn skip the
full rescan. See the [subsequent comparison and stage timings](ENGINE_LIFT.md).

With 1,000 extra records, the median reduction in turn latency across
three paired runs was **47%**. The table shows milliseconds per turn.
Each cell with two numbers gives the median and 95th percentile of 100
deliveries. The index build column shows a single measurement per run.

| Run | Reviewed only | Combined, rebuild each turn | Combined, reuse | One index build |
|---|---:|---:|---:|---:|
| 1 | 14.018 / 26.338 | 16.922 / 46.856 | 8.682 / 18.661 | 8.826 |
| 2 | 13.838 / 24.979 | 15.469 / 28.618 | 8.416 / 17.384 | 5.767 |
| 3 | 14.023 / 24.344 | 16.585 / 31.355 | 8.730 / 15.050 | 8.092 |

The small example alone saw a smaller benefit. Across runs the median
of the combined medians went from 1.830 to 1.592 ms. Reuse makes most
sense when multiple turns can share an unchanged corpus.

The host was an Apple M4 with Rust 1.97.1. The registry was unavailable.
These runs used the nine core crates in an offline workspace with cached
dependencies, excluding the two external benchmark crates, Criterion
and optional FastEmbed. The edited Rust sources matched the working tree
byte for byte. To reproduce the release profile, set these environment
variables before running the timing command.

```sh
export CARGO_PROFILE_RELEASE_OPT_LEVEL=2
export CARGO_PROFILE_RELEASE_LTO=false
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
```

The [integration tests](../crates/spectral/tests/turn_wiring.rs) exercise
this combination, including restarts, hidden sources, changed records and
feedback retries. The [document](BEIR.md), [dialogue](EVIDENCE.md) and
[episode](EPISODES.md) replays measure their individual tasks. They do
not establish an accuracy or latency score for this combined turn.
