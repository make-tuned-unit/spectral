<p align="center">
  <img src="assets/logo/mark_primary_128px.svg" alt="Spectral logo" width="80">
</p>

<h1 align="center">Spectral</h1>

<p align="center">
  Local memory for agents that can show what they recognized, what followed,
  and which memories actually helped.
</p>

<p align="center">
  <a href="https://github.com/make-tuned-unit/spectral/actions/workflows/ci.yml"><img src="https://github.com/make-tuned-unit/spectral/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache%202.0-blue.svg" alt="License: Apache 2.0"></a>
  <a href="https://crates.io/crates/spectral"><img src="https://img.shields.io/badge/crates.io-coming%20soon-orange.svg" alt="crates.io"></a>
</p>

**Status:** v0.0.1, experimental. APIs will change before 1.0.

[**How Spectral remembers**](docs/VISION.md) ·
[Gemini roadmap](docs/GEMINI_ROADMAP.md) ·
[Agent memory results](docs/AGENT_MEMORY.md) ·
[One agent turn](docs/AGENT_TURN.md) ·
[Repeated episodes](docs/EPISODES.md) ·
[Resume a live run](docs/LIVE_RUNS.md) ·
[Source use by situation](docs/SITUATION_OUTCOMES.md) ·
[Dialogue evidence](docs/EVIDENCE.md) ·
[Conversation search](docs/CONVERSATION_SEARCH.md) ·
[BEIR rankings](docs/BEIR.md) ·
[Learning from source reviews](docs/REVIEWED_SOURCES.md)

**One alert, two different answers.** In the [working example](crates/spectral/examples/compare_episodes.rs),
the last alert alone points to a credentials change in four of seven earlier
runs. Include the steps before the alert and only three runs match. Two show
a staging lock being cleared. One shows a folder being rebuilt. Spectral can
cite every one of them, including the exception.

```sh
cargo run -p spectral --example compare_episodes
```

**Which notes did the agent use?** In a [second example](docs/SITUATION_OUTCOMES.md),
staging and storage notes each have two uses and one rejection overall.
Separate the runs by the steps before the alert and the tie breaks. Both
ledger runs used the staging notes. Both archive runs used the storage notes.
Spectral keeps the rejections visible after a restart.

```sh
cargo run -p spectral --example situation_outcomes
```

**Put it together.** In [one agent turn](docs/AGENT_TURN.md), follow an
export failure from two observations to a cited source. Inspect the graph,
the earlier exception, the note that lost first place and the feedback
that survives a restart.

```sh
cargo run -p spectral --example agent_turn
```

📄 **[One-page overview (PDF)](docs/assets/spectral-onepager.pdf)** — the six
memory types, the cost story, and the measured proof on a single page. ([HTML
version](docs/assets/spectral-onepager.html).)

## What happened last time?

An export stops at row 219. Your agent has seen the same alert twice.
On Monday someone deleted old archives. On Tuesday someone raised the
volume quota. Which history should the agent show, and what can it prove?

Spectral is an embedded Rust library. One `Brain` holds a local folder of
SQLite databases. It can **recognize an observation**, **reconstruct the
visible episode**, and **learn from the sources an agent actually used**.
These operations need no embedding model, network service or LLM.

Run [the example](crates/spectral/examples/encounter.rs) in a temporary brain.

```sh
cargo run -p spectral --example encounter
```

```text
Fingerprint verdict  Familiar
Visible history      Exact { occurrences: 2 }
Latest occurrence    tue-alert
  [quota] Raised the export volume quota to 40 GB.
  [result] The export completed with 2,840 rows.
Credited source      quota
Use events           1
```

The two alerts share the same fingerprints. The engine can say *familiar*
without guessing which alert produced today's observation. A separate byte
comparison proves two visible copies exist. The agent can show what followed
the latest one, cite the original keys and leave a private note out. The
example submits the same feedback twice to demonstrate retry behavior.

## Choose the operation by the question

| Agent's question | Call | What it returns or records |
|---|---|---|
| What should I cite, and what evidence can I inspect? | `prepare_turn(&request).with_history().with_graph().deliver()` | One [delivery receipt](docs/AGENT_TURN.md), recognition, earlier outcomes, episode comparisons and graph evidence |
| What fits these clues, and what else might matter? | `recognize_situation(&steps, visibility, &context, limit)` | Fingerprint verdicts, a possible historical gap and memories repeatedly used with multiple clues |
| What usually followed this sequence, and when did it differ? | `episode_index(visibility, &context)?.compare(&steps)` | Episode votes for the final cue and the longest repeated ending, with witnesses, conflicts and unfinished runs |
| Which sources did earlier sessions use or reject in this situation? | `situation_outcomes(&steps, visibility, &context)` | Current sources with separate counts for use, rejection, disagreement and explicit non-use on [opted-in turns](docs/SITUATION_OUTCOMES.md) |
| Which routine is repeating? | `recognize_sequence(&steps, visibility, &context, limit)` | Earlier visible steps in the same order, with full text, timestamps, sources and what followed |
| Where could these shortened observations have occurred? | `turn.fragment_location(1)` | [One full map or two witnesses of ambiguity](docs/FRAGMENT_LOCATIONS.md#when-one-ending-matters). Use `turn.fragment_map(1)` or `history.replay_fragments(&steps, 1)` for every possible ending. |
| Were the observations shortened and the identifiers renumbered? | `turn.pattern_fragment_location(1)` | [Possible sources with consistent identifiers](docs/BOUND_FRAGMENTS.md). Requires every parameter to survive. Inspect the original text and changed values before acting. |
| Could the recognized records all belong to one run? | `brain.prepare_turn(&request).with_history().deliver()?.recognition_map(1)` | [Positions fixed across all exact paths](docs/LIVE_RUNS.md#locate-the-recognized-records), conflicts between fingerprint winners and the original receipt entries |
| Can I resume a run after missing a step? | `prepare_turn(&request).with_routine(&tracker, 3, 1).with_workflow(&cursor).deliver()` | [Exact positions and possible next actions](docs/LIVE_RUNS.md), with gaps, disagreements and unfinished runs |
| Which decisions followed everything I saw? | With history and a workflow, `turn.workflow_replay(1)` or `turn.render_handoff(&options, 1)` | [Compare the full observation window](docs/LIVE_RUNS.md#check-the-entire-window-before-a-decision) against the broader action history. |
| What happened last time? | `encounter(text, visibility, limit)` | Read-only fingerprint evidence, an exact or recognized prior and later visible records from its episode |
| Have I seen this input? | `recognize_scoped(text, visibility)` | A verdict, ranked traces and matched features |
| Which messages in past conversations answer this? | `prepare_turn(&request).with_conversations(&index, messages, bytes).deliver()`, or `turn(&request)` with the policy `ConversationsV2` | [Messages ranked](docs/CONVERSATION_SEARCH.md) by their own words, their neighbors and their conversation, each a citable source on the receipt |
| What did someone say around a matching remark? | `recall_dialogue(query, visibility, &context, max_turns, max_bytes)` | Read-only ranked hits and adjacent visible turns in the same episode, each with its source ID |
| What do I know about this topic? | `turn(&request)` | Ranked recall hits, optional recognition of separate observations and a durable delivery receipt |
| Which sources helped? | `record_turn_outcome` | Reinforcement and a co-access event for used sources, with rejection and non-use recorded separately |
| How are these entities connected? | `recall_graph` | Ontology-validated edges up to two hops away. Callers assert edges or use optional model extraction |
| What do our brains collectively know? | `FederationCoordinator::fan_out_recall` | Visibility-scoped results with provenance, rank fusion and per-member caps |

### Recognition and history

```rust
use spectral::{Brain, Visibility};

let brain = Brain::open("./my-brain")?;
let seen = brain.encounter("Export failed at row 219", Visibility::Team, 3)?;
if let Some(history) = seen.history {
    println!("{:?} [{}]", history.basis, history.prior.key);
    for event in history.following {
        println!("[{}] {}", event.key, event.content);
    }
}
# Ok::<(), spectral::Error>(())
```

- **Exact** compares the stimulus with stored bytes. It works for short
  unspaced text too. The count covers distinct stored rows. Rewriting one key
  does not create a new occurrence. Use distinct keys, episode IDs and explicit
  creation times for an event history.
- **Fingerprint** requires a `Recognized` verdict when no exact copy exists.
  `Familiar` alone never picks a history. The engine pairs salient landmarks
  using a technique borrowed from audio fingerprinting, then combines those
  votes with winnowed text fragments and shingle containment. The returned
  evidence shows what matched. See the [recognition benchmarks](docs/RECOGNITION_RESULTS.md)
  for the limits on paraphrase and the comparison with standalone MinHash.
- **Chronology** compares stored times at full precision. Memory ID breaks
  ties when selecting the latest copy. Only strictly later records in the
  same episode appear. New writes record subsecond observation time. Supply
  `RememberOpts::created_at` for imported events. An edit takes its new
  observation time and episode while the row retains its original creation
  time. A later success cannot establish what caused it.
- **Visibility** applies before scoring, including to frequency statistics,
  competing traces and evidence. `recognize` remains a full-brain operation for
  trusted local callers. When visible enrollments are missing or stale,
  `encounter` can still return exact history with `recognition: None`.
  [Upgrade and recovery](docs/operational-considerations.md) explains how to
  refresh existing brains.

### Recognize a situation

The same final alert can have several explanations. Pass a short window of
independent observations in order, before saving the current run. Spectral
can identify an older episode even if a newer one ends with the same text.

```rust
use spectral::{Brain, RecognitionContext, Visibility};

let brain = Brain::open("./my-brain")?;
let context = RecognitionContext::empty().with_session("current-run");
let steps = ["Checked archive manifests", "Copied the nightly backup", "Volume full"];
if let Some(run) = brain.recognize_sequence(&steps, Visibility::Team, &context, 3)? {
    for record in run.following {
        println!("[{}] {}", record.key, record.content);
    }
}
# Ok::<(), spectral::Error>(())
```

The direct lookup reads only the primary database. It requires 3–16 steps
with at least three distinct observations and a single consecutive alignment.
One step can differ in whitespace or ASCII letter case. A tied time, competing
alignment, active session or exceeded search budget can make it abstain.
Keep the window within one session. Do not feed retrieved text back as a cue.

### Compare repeated episodes

```rust
use spectral::{Brain, RecognitionContext, Visibility};

let brain = Brain::open("./my-brain")?;
let context = RecognitionContext::empty().with_session("today");
let history = brain.episode_index(Visibility::Team, &context)?;
let steps = ["Opened the monthly ledger", "Wrote a draft to staging", "Export stopped at row 219"];
if let Some(comparison) = history.compare(&steps) {
    if let Some(prior) = comparison.sequence {
        println!("{} steps across {} episodes", prior.matched_steps, prior.episodes());
        for branch in &prior.branches {
            println!("{} episodes followed by {}", branch.witnesses.len(), branch.content);
        }
    }
}
# Ok::<(), spectral::Error>(())
```

Use independent observations from one live session. `cue` covers the last
observation. `sequence` covers the longest ending shared by at least two
earlier episodes. Check `matched_steps` to see how much matched.
A majority needs at least two votes and more than half of all matching
episodes. Inspect `conflicts` and `unfinished` even when there is a majority.
The snapshot is read-only. Rebuild it after changes and keep it within
its original session, clearance and clock. [See the replay and limits](docs/EPISODES.md).

### Connect incomplete clues

You picked Juniper up from the sitter, boarded a ferry and arrived at the
vet. All three things have happened before, on two different trips. The order
points to one. That trip included a check-in at the terminal. A packing note
from other conversations says where the carrier is kept.

Run [the complete example](crates/spectral/examples/situation.rs) with
`cargo run --release -p spectral --example situation`. It creates a temporary
brain and uses actual turn feedback to learn the packing connection.

Use read-only `brain.recognize_situation(&steps, visibility, &context, 3)`
or supply observations to `turn`. Both return the following evidence.

- `recognition` reports each clue independently. The example's three
  verdicts stay `Familiar` even after the order identifies the trip.
- `sequence` holds a unique consecutive match. If none fits, `completion`
  can show one historical step between two clues. All observed steps must
  match exactly. A second possible gap or competing run prevents completion.
  The check-in belongs to the earlier trip. Whether it happened today is open.
- `connections` shows memories repeatedly used with at least two distinct
  observed cues. Each route in `via` gives the observation index, source ID
  and number of qualifying turns. The carrier note helped with the sitter
  and ferry independently, even though the final clinic cue has no link to it.
- `used_together` shows direct companions of the last identified cue.

Only committed uses of visible, current versions count. Reconstructed
steps and connected memories never supply additional votes. They stay
outside ranked hits and earn no automatic credit.

A possible reversal, changed numeric value or role swap can lower a lexical
match to `Familiar` with a `conflict` reason. Check the actual source before
assuming an earlier decision is still in force.

Keep the brain open to reuse matching features across all four visibility
levels. The scorer counts only current, visible memories. To time rotating
levels and the first read after each insert and edit, run
`cargo run --release -p spectral-graph --example scoped_latency -- 2000 100 --mixed`.
Use `--compare` in place of `--mixed` for paired recognition engine timings.
Both modes check the full returned evidence against the general scorer.
Add `--verify-links` to compare a digest of the synthetic graph across builds.
To time the peer reads used when saving long memories, run
`cargo run --release -p spectral-graph --example peer_lookup`.
See the [recognition implementation and measurements](docs/internal/recognition-implementation-2026-12-15.md#scoped-recognition-performance).

### Learn from a turn

Pass questions to recall and observations to recognition. A pasted log line
and a request for advice are different inputs.

To connect feedback to a particular sequence of observations, supply a
session ID and use [`turn_in_situation`](docs/SITUATION_OUTCOMES.md).
Ordinary `turn` calls keep the observations separate from the feedback ledger.

```rust
use spectral::{Brain, MemoryOutcome, TurnRequest, Visibility};

let brain = Brain::open("./my-brain")?;
let turn = brain.turn(
    &TurnRequest::query("What was the export quota?", Visibility::Team)
        .with_observations(&["Export failed at row 219"]),
)?;

// After the agent cites the quota record, report that source.
if turn.receipt.delivered_key("quota") {
    brain.record_turn_outcome(&turn.receipt, &[("quota", MemoryOutcome::Used)])?;
}
# Ok::<(), spectral::Error>(())
```

A turn records delivery without reinforcing hits. Only `Used` strengthens a
memory. `Wrong`, `Ignored` and unreported outcomes remain distinct in
`memory_outcome_evidence`. An aborted turn can be voided. Recording outcomes,
reinforcing sources and writing the used-set event share one transaction.
An identical retry is a no-op. A conflicting retry returns an error.
If a first commit marks a changed or unverifiable version as `Used`, the
whole commit rolls back. Retry with only the verified sources.

For agents that cannot report outcomes, the integrated `recall_with` path
automatically reinforces delivered hits on writable brains. The opt-in
Archivist can decay idle memories. Lift-based recommendations and the
co-retrieval index are available separately. Their quality depends on the
feedback they receive. See the [measured record](docs/MEASURED_RECORD.md).

## What it costs

Core recall, recognition and encounter history use local CPU, disk and
memory. They make zero model calls. Query expansion and graph extraction
can use a model if configured. For reproducible recall, hold the corpus,
configuration and time anchor fixed and disable feedback writes.

A brain is a folder of SQLite databases you own (`memory.db`,
`graph.sqlite`, `recognition.db`). They have no shared transaction. After an
interrupted write a memory may be recallable before it is recognizable.
`repair_derivations` reconciles the fingerprint index with primary content.

## What the benchmarks measure

### Did the earlier steps change the answer?

The [public episode replay](docs/EPISODES.md) checks what followed repeated
sequences and how often the brain withheld a majority. The evaluator
reconstructs the evidence directly from the logs, including one cited
successor for each distinct outcome. The sequence majority tied or trailed
the last-event control on the same answered cases. In a separate follow-up
check, Spectral could cite an earlier example for **2,396 of the 2,715**
events that differed from the majority. [Inspect the exceptions](docs/EPISODES.md#can-the-brain-cite-an-exception-after-the-fact).

### How high did relevant documents rank?

The [document retrieval benchmark](docs/BEIR.md) compares three ranking
methods on the full corpora of three BEIR collections. Passage beat BM25 on
all three. TF-IDF won ArguAna and the equal-weight mean. Use
`Brain::document_index` for a visibility-scoped snapshot, and
`Brain::refresh_document_index` to bring it up to date after changes.
Passage combines word matches, character fragments and title and
sentence coverage. TF-IDF performed best on the long counterargument
queries. The [offline explorer](docs/assets/beir.html) shows where each
method missed relevant documents.

### Can earlier reviews improve a new source choice?

With explicit relevance judgments from the BEIR training splits, Spectral
raised nDCG@10 from **0.7114 to 0.8095** on SciFact and **0.3385 to 0.3754**
on NFCorpus. All 66 SciFact wins involved a previously reviewed relevant
source. On the other 104 questions there were two losses and no wins.
This opt-in comparison retains the direct ranks and cites the earlier reviews.
Try `cargo run -p spectral --example reviewed_documents`, read the
[results and limitations](docs/REVIEWED_SOURCES.md) or
[inspect the losses](docs/assets/review.html).

### Did the context contain the evidence?

The [retrieval audit](docs/EVIDENCE.md) checks source IDs before any
model sees the context. With a ceiling of 40 turns and 6,000 bytes,
`Brain::recall_dialogue` raised LoCoMo evidence recall from **62.66% to
70.12%**. It found more evidence on 203 questions and less on 61.
Multi-hop recall was **49.13%**. The same rule on plain BM25 reached
**69.93%** overall. The measured gain comes mainly from including nearby
dialogue. LoCoMo has informed earlier development.

Use the [dialogue API](docs/EVIDENCE.md#using-dialogue-recall) when
an answer may be in the exchange around a search hit. For a meeting
summary that needs to cover different passages, Balanced reached 259
of 286 QMSum passages, compared with 249 for Dialogue.

### Finding evidence in conversations without a model

[Conversation search](docs/CONVERSATION_SEARCH.md) has been tested twice on
sets it had never seen, under rules written beforehand. Its current rule also
weighs who said each message. Within 40 messages and 6,000 bytes it found
**82.7%** of the labeled evidence for 27 new ConvoMem users and **37.7%** in
BEAM's assistant chats, against 71.0% and 22.3% for Dialogue. The best
embedding method reached 79.9% and 38.5%. It was clearly ahead on ConvoMem and
tied on BEAM, where that method searched only the user's messages. Given the
same small local model, it found 86.8% and 40.3%, ahead of every method
tested at that budget. Its first rule, tested on REALTALK and another ConvoMem sample, did
not beat BM25 with embeddings.

### Could a model answer correctly?

On the cleaned **LongMemEval-S** dataset, the Harmony v7.2 pipeline answered
**448 of 500 questions correctly (89.6%)** in a local evaluation. Harmony
retrieved **854 of 886 labeled evidence turns (96.4%)** without an LLM,
embeddings or query expansion. The harness replaced the dataset's session
names with neutral IDs before indexing.

Claude Sonnet 4.6 generated and graded the answers using Spectral's rubric.
Development used the same questions, so this result supports an in-sample
assessment only. See [the blind QA report](docs/HARMONY_QA.md) for the
protocol, errors, longer-history sample and independent regrading instructions.

The historical LoCoMo result of 92.9% measured session recall on a
120-question sample. Finding one turn in the right session can leave the
answer outside the context. The [benchmark history](BENCHMARKING.md)
explains the separate samples and scoring rules.

The [earlier cascade evaluation](docs/RESULTS.md) used a different retrieval
configuration and excluded eight failed requests.

**Negative results are load-bearing:**
[the full measured record →](docs/MEASURED_RECORD.md) — what we tried, what
held, and what we rejected, with the numbers.

## Quick start

Add Spectral via git dependency (crates.io publication coming soon):

```toml
[dependencies]
spectral = { git = "https://github.com/make-tuned-unit/spectral" }
```

```rust
use spectral::{Brain, RecallOptions, Visibility};

// Open or create a brain at a directory path
let brain = Brain::open("./my-brain")?;

// Remember free-text observations
brain.remember("auth-decision", "Decided to use Clerk for auth", Visibility::Private)?;

// Integrated recall with an explicit visibility boundary
let result = brain.recall_with(
    "what was the auth decision",
    &RecallOptions::new(Visibility::Private),
)?;
for hit in &result.merged_hits {
    println!("[{}] {}", hit.key, hit.content);
}

# Ok::<(), spectral::Error>(())
```

### Reproducing the benchmarked configuration

The accuracy number above comes from a specific retrieval **and rendering**
configuration. `spectral::retrieve` executes exactly that configuration in one
call, so what you run is what was measured:

```rust
use spectral::retrieve::{retrieve, RetrievePlan};
use spectral::{Brain, Visibility};

let brain = Brain::open("./my-brain")?;
let question = "what did I decide about auth";

// The published LongMemEval-S configuration: question-shape classification,
// per-shape route and profile, and session-grouped dated rendering.
let plan = RetrievePlan::v1(question, Visibility::Private);
let result = retrieve(&brain, question, &plan)?;

println!("{}", result.context_block());
# Ok::<(), spectral::Error>(())
```

`RetrievePlan` is the whole configuration surface — route, per-shape profile,
visibility, time anchor, and rendering — so a published result can name the
exact plan that produced it. A test pins that this plan enables no unproven
lever.

See [`examples/quickstart.rs`](crates/spectral/examples/quickstart.rs) for a
complete runnable example.

## Architecture

```
                    ┌─────────────┐
                    │  spectral   │  <- public API
                    │ (umbrella)  │
                    └──────┬──────┘
                           │
        ┌──────────────────┼──────────────────┐
        │                  │                  │
  ┌─────▼──────┐   ┌──────▼──────┐   ┌──────▼──────┐
  │ spectral-  │   │ spectral-   │   │ spectral-   │
  │   graph    │   │   ingest    │   │    tact     │
  │ (SQLite +  │   │ (classify + │   │ (retrieval) │
  │  ontology) │   │ fingerprint)│   │             │
  └─────┬──────┘   └──────┬──────┘   └──────┬──────┘
        │                  │                  │
        └──────────────────┼──────────────────┘
                           │
                    ┌──────▼──────┐
                    │spectral-core│  <- identity, IDs, visibility
                    └─────────────┘
```

**spectral** is the umbrella crate. It re-exports `Brain`, `BrainBuilder`, and
all result types. Most users only need this crate.

**spectral-graph** owns the SQLite-backed entity graph store (entities, triples,
2-hop neighborhood), the TOML ontology loader, canonicalization (fuzzy entity
resolution), and the `Brain` implementation. (The graph layer was formerly a
separate embedded Kuzu database; it now runs on the same SQLite engine as memory
and FTS — one embedded dependency, no second graph engine.)

**spectral-ingest** classifies incoming text into wings (topic areas) and halls
(memory types), computes signal scores, generates constellation fingerprints, and
writes to SQLite (memories, FTS index, episodes, fingerprints).

**spectral-tact** (Topic-Aware Context Triage) handles retrieval. The
production recall path is deterministic FTS5 + BM25 with signal-score, recency,
and episode-diversity re-ranking. TACT's fingerprint/wing tiers and associative
co-occurrence (RERANK) spreading have been measured and do **not** improve
accuracy: the fingerprint tier never beats plain FTS at recall, and spreading
was a measured null in a powered weak-actor A/B (n=78, McNemar p=0.81) — see
[docs/MEASURED_RECORD.md](docs/MEASURED_RECORD.md).

**spectral-core** provides content-addressed entity IDs, Ed25519 brain
identity, device IDs, and the four-level visibility system.

**spectral-recognition** indexes landmarks, Shazam-style pair hashes,
winnowed k-grams and shingles in `recognition.db`. Scoped reads compare
enrollment versions with visible primary rows before scoring. Spectral
takes its name from the analogy between distinctive text features and
spectral peaks in audio fingerprinting.

**spectral-spectrogram** classifies memories along seven cognitive dimensions
(entity density, action type, emotional valence, etc.). Opt-in and experimental
via `BrainConfig::enable_spectrogram`; the cross-wing resonance reader is not on
the default recall path.

Read-time **federation** (the `FederationCoordinator` fan-out) lives in
`spectral-graph`, built entirely above the `Brain` API — no core changes.

## Federation primitives

"Designed for federation" is a specific claim. Here is what backs it up today.

**Content-addressed entity IDs.** Entity IDs are derived from
`blake3(entity_type || canonical_name)`. The same entity produces the same ID
on every machine. No central ID authority needed.

**Ed25519 brain identity.** Each brain generates a keypair on first open. The
brain ID is the public key hash. Every triple carries `source_brain_id` so you
can trace which brain asserted a fact.

**Content-addressed device IDs.** `DeviceId::from_descriptor("hostname")` is
deterministic. Memories carry `device_id` for multi-device provenance.

**Four-level visibility.** Every entity, triple, and memory has a visibility
level: Private, Team, Org, or Public. Recall filters by visibility context.
A Public query only sees Public data. A Private query sees everything. This is
enforced on read, not on write.

**Source attribution.** Every memory carries an optional `source` field
("native", "openbird_sidecar", "import") for tracking origin across systems.

**Versioned salt schemes.** Fingerprint hashes use a documented salt format
for forward compatibility when the algorithm evolves.

**Read-time fan-out (shipped).** A `FederationCoordinator` queries N held brains
on each recall, tags every hit with its origin brain, and merges them into one
provenance-ranked list — with the trust and privacy properties multi-contributor
memory actually needs:

- **Visibility boundary enforced coordinator-side** — a member's Private
  memories never cross into a Team/Org/Public context.
- **Score-flood resistance (Reciprocal Rank Fusion).** A member controls its
  own memories' scores, so ranking on raw score lets one peer flood the top by
  self-asserting max-score, keyword-stuffed entries. RRF ranks on *position*, not
  self-asserted score, and *sums across* members — so a lone assertion can't
  dominate and independently-corroborated content rises. A per-child cap bounds
  flooding volume.
- **Read-only children** — a coordinator opens foreign brains read-only, so a
  query writes no reinforce nudges or `query_hash` side-channels into a peer's
  store.
- **Graceful degradation** — one unhealthy member (locked/corrupt DB) is skipped
  and reported, never aborts the whole query.

For explicit replication, [shared wings](crates/spectral-ingest/src/federation_sync.rs)
support content-addressed objects and retractions. Use
`ImportPolicy::RequireSigned` for authenticated imports. Applications supply
transport, encryption and membership policy. Rank fusion alone cannot authenticate authors.

## Performance

These are historical measurements of ingest and recall. They predate
versioned recognition and do not measure scoped recognition or episode history.


| Metric | Value |
|---|---|
| Ingest throughput (empty brain) | ~2,540 ops/sec (393 us each) |
| Recall latency (1,000 memories) | 564 us p50 |
| Batch ingest (100 memories, fresh brain) | 235 ms total (~425/sec) |
| vs neural vector cold query | 6.8x faster |
| vs neural vector warm query | 1.6x slower (no encoding step to skip) |

Full results: [benches/RESULTS.md](benches/RESULTS.md).
Methodology: [benches/METHODOLOGY.md](benches/METHODOLOGY.md).

```bash
cargo bench --bench retrieval -p spectral
cargo bench --bench vector_comparison -p spectral  # downloads ~330 MB model on first run
```

## Comparison with alternatives

| System | Embedding model | Multi-hop graph | Federation primitives | Deployment |
|---|---|---|---|---|
| **Spectral** | Not required | Yes (SQLite, 2-hop BFS) | Yes (identity, visibility, provenance) | Embedded, single binary |
| MinHash + BM25 (classical) | Not required | No | No | Embedded, ~30 lines |
| Vector DBs (Pinecone, Qdrant, Weaviate) | Required | No | No | Hosted service or self-hosted server |
| Cognee | Required | Yes (Cognify) | No | Python, external services |
| sqlite-vss / fastembed | Required | No | No | Embedded library |

Vector databases win at pure semantic similarity search, especially on
paraphrase queries where the query vocabulary differs entirely from the corpus.
Cognee has a mature graph extraction pipeline (Cognify). Spectral matches vector
search on multi-hop topical queries **without requiring a model** (a tie on our
small synthetic suite — see [benches/RESULTS.md](benches/RESULTS.md); a
keyword-free multi-hop test is future work), and is the only option here with
built-in federation primitives. Pick the tool that matches your query
pattern.

The honest comparison is with the free classical stack, not just vector DBs.
Measured on a real 1,738-memory corpus
([docs/internal/PHASE0_RESULTS.md](docs/internal/PHASE0_RESULTS.md)),
MinHash+BM25 is also $0, offline, and deterministic — and it **wins the raw
systems axes**: ~500× faster ingest (21,818 vs 43 events/sec) and ~40–70×
less storage per event, with both stacks byte-identical on repeated rankings.
Spectral's cost edge over an *embedding* stack at that corpus's real volume is
about **$0.04/month** — real as a ratio, trivial as a dollar figure. What
Spectral adds over the classical stack is elsewhere: full retrieval audit
trails (matched terms, fingerprint hashes, graph edges — BM25 explains term
scores only), verified deletion (`forget()` checks recall and recognition), the
typed multi-hop graph, and visibility-scoped, provenance-ranked federation.
If you need none of those, MinHash+BM25 is the rational choice.

## When to use Spectral

**Good fit:**
- Agent memory at single-machine scale (under ~10k memories today)
- Multi-hop reasoning matters ("how does X relate to Y through Z?")
- No GPU or embedding model infrastructure available
- Multi-device or federation is on your roadmap
- You want a single embedded dependency, not a service

**Not the right fit:**
- Pure semantic similarity is your dominant query pattern (use a vector DB)
- You need approximate nearest neighbor search at 100k+ scale
- Single-shot Q&A without persistent state

## Examples

Run [encounter](crates/spectral/examples/encounter.rs) for episode history and
feedback, or [quickstart](crates/spectral/examples/quickstart.rs) for basic
recall. See [examples/](examples/) for integration patterns.
- Conversational memory — chat-based agents with persistent context
- Activity capture — agents that observe and learn from user activity

## Roadmap

- ✅ Hybrid memory (knowledge graph + fingerprint store + FTS fallback)
- ✅ Federation primitives (brain identity, device IDs, visibility, provenance)
- ✅ Natural-language ingest via LLM ([#12](https://github.com/make-tuned-unit/spectral/pull/12))
- ✅ Crash recovery and concurrency tested ([#8](https://github.com/make-tuned-unit/spectral/pull/8))
- ✅ Benchmarked vs TF-IDF and neural vectors ([#9](https://github.com/make-tuned-unit/spectral/pull/9), [#10](https://github.com/make-tuned-unit/spectral/pull/10))
- ✅ Performance optimizations from production audit ([#13](https://github.com/make-tuned-unit/spectral/pull/13))
- ⚠️ Cognitive Spectrogram ([#16](https://github.com/make-tuned-unit/spectral/pull/16)) — experimental [recognition cues](docs/internal/recognition-implementation-2026-12-15.md#controlled-replay). The [retrieval experiment](docs/internal/r38-resonance-enriched-result-2026-08-18.md) reduced evidence recall.
- ✅ Recognition engine (landmark fingerprinting, familiarity/novelty scoring)
- ✅ Scoped encounter history, versioned fingerprints and verified deletion
- ✅ Outcome-based learning with durable, retry-safe receipts
- ✅ Read-time federation (fan-out coordinator: RRF score-flood resistance, visibility boundary, provenance, graceful degradation)
- 📋 Federation write-merge and cross-machine sync (conflict resolution)
- 📋 brain.db migration tooling

## Operational considerations

See [docs/operational-considerations.md](docs/operational-considerations.md)
for crash recovery, concurrency limits, and production deployment guidance.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for development setup. We follow the [Contributor Covenant Code of Conduct](CODE_OF_CONDUCT.md). For security issues, see [SECURITY.md](SECURITY.md).

## License

Apache License 2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
