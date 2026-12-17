# Spectral — pitch & announcement copy

Reusable, truthful positioning snippets. Every claim maps to code or a measured
benchmark; keep it that way when editing. See `README.md` for the full story and
`docs/RESULTS.md` / `benches/RESULTS.md` for the numbers behind the figures.

## One-liner

> Spectral lets an agent recognize a situation, show what happened on the
> other occasions and remember which sources actually helped.

## Elevator pitch

> An alert repeats. Spectral finds the latest visible copy, shows what
> happened next in that episode and lets the agent cite the original records.
> When the match is uncertain, the agent can inspect the evidence. When it
> reports which sources helped, Spectral credits them once. The Rust library
> runs locally on SQLite, with no model calls for recall or recognition.

## The six kinds of memory (the taxonomy)

| Kind | Answers | Cost |
|---|---|---|
| Recall | "What do I know about X?" | $0, deterministic |
| Recognition | "Have I seen this before — and is it new?" | $0, deterministic |
| Relational | "How does X relate to Y?" | $0, deterministic |
| Episodic / temporal | "What happened around then?" | $0, deterministic |
| Adaptive | "What matters *now*?" | $0, deterministic |
| Federated | "What do *we* collectively know?" | $0, deterministic |

## X / Twitter (≤280)

> What happened the last time your agent saw this error? Spectral shows the
> visible episode, explains what matched and learns which sources helped.
> Embedded Rust, local SQLite, zero model calls for recall and recognition.

## Show HN

**Show HN: Spectral – local agent memory that can show what happened last time**

> I built a Rust library for agents that need to recognize a recurring
> situation and show their work. Try `cargo run -p spectral --example encounter`.
> Two identical alerts have different histories. The fingerprint verdict stays
> familiar, the byte comparison proves two copies exist, and the latest
> visible episode shows what happened next. You can inspect the records
> behind the answer and retry feedback without crediting a memory twice.
>
> Spectral pairs distinctive text landmarks using an idea from audio
> fingerprinting. It also uses winnowed fragments and shingle overlap.
> Standalone MinHash wins our lexical test, and none of the methods handle
> adversarial paraphrase reliably. The [benchmark](RECOGNITION_RESULTS.md)
> includes both. Apache-2.0, experimental.

## LinkedIn / longer

> **What happened the last time we saw this?**
>
> An agent looking at a failed export can retrieve a runbook. It can also
> check the last visible incident, show the change recorded afterward and
> cite the log entry confirming the next export completed.
>
> Spectral keeps those steps inspectable in a local SQLite-backed folder.
> Recognition explains what matched. Episode history preserves the sequence.
> A delivery receipt lets the agent credit the sources it used. Teams can
> query multiple brains under an explicit visibility boundary.
>
> Embedded Rust, Apache-2.0, experimental. github.com/make-tuned-unit/spectral

## Honesty guardrails (don't cut these)

**This list is copied downstream.** As of 2026-08-17 the permagent.ai site repo
keeps a derived copy in `docs/design/POSITIONING-AND-DEMO-PLAN.md`. This file
is the source of truth — it is tied to measurements, and CI cross-checks the
recognition numbers against `recognition-benchmark-results.json`. When you edit
a guardrail here, propagate it: the copies diverging is silent, and the failure
shows up as a false claim on a public page rather than as a red test.

- Never quote session-recall alone: pair 98.6% (retrieval stage) with 81.5%
  end-to-end accuracy (401/492) in the same sentence. No "~99%" rounding.
- "No LLM on the recall path" is true for the library; the benchmarked 81.5%
  accuracy uses an optional Haiku query-expansion call (≈$0.25/1k). Disclose it.
- Retrieval numbers are **in-sample**; held-out expected lower.
- Recognition is strong at near-duplicate/verbatim, **not** a paraphrase matcher.
- Recognition's verbatim claim is **whitespace-dependent**. Feature extraction
  tokenizes on spaces, so a short passage in an unspaced script (Japanese,
  Chinese) returns `Familiar` rather than `Recognized` even for byte-identical
  input — measured: English recognizes at 34 characters, Japanese does not at
  41, and the same Japanese text with spaces inserted does. Longer CJK
  passages do recognize. Space-separated scripts are unaffected (Russian,
  Arabic, Korean and Thai all verify). **This is not only a consumer
  concern:** the library's own ambient-recurrence loop requires an
  identity-bearing `Recognized` verdict before it will reinforce a prior and
  populate `RememberResult.recurrence` (`brain.rs`, `remember_with`), so that
  loop is silently inert for short CJK — re-encounters never reinforce and
  `recurrence` stays `None`, with no error. The independent byte check in
  `encounter` can locate those exact copies. Deletion verification checks
  the feature tables directly, even for a stimulus with no winning verdict.
  See `crates/spectral-recognition/tests/script_coverage.rs` and
  `crates/spectral/tests/encounter.rs`.
- Sybil resistance in an *untrusted* federation is a deployment-trust property,
  not a code guarantee.
- "Poisoning-resistant" means **score-flood resistant**: RRF over ranks plus a
  per-child cap. It is not a claim about authorship. Federation members are
  unauthenticated by default; the sync layer authenticates objects and
  retractions only under `ImportPolicy::RequireSigned`.
- A brain is a **folder of SQLite databases** (`memory.db`, `graph.sqlite`,
  `recognition.db`), not one file, and writes are not atomic across them —
  never say "a single SQLite file".
- "Deterministic/byte-reproducible" holds for a read-only or time-anchored
  open. The default recall path anchors recency to the wall clock and
  auto-reinforces what it returns, so repeated queries can reorder.
- "Recall = FTS5 + BM25" understates it: the live path is TACT
  (fingerprint -> wing -> FTS) plus deterministic reranking. All still $0.
- "Unused memories decay" is not ambient behaviour: use strengthens, and decay
  runs only via the opt-in Archivist.
- **Querying the graph is $0 and deterministic; POPULATING it is not.** Triples
  reach the graph exactly two ways: the caller asserts them
  (`assert`/`assert_typed`), or they are extracted from free text by an
  **LLM** (`spectral-graph/src/extract.rs` is titled "LLM-based triple
  extraction"; there is no deterministic text-to-triple extractor). So the
  taxonomy table's "Relational — $0, deterministic" is about *reads*. Never
  caption a knowledge-graph screenshot with "deterministic, no LLM" or imply
  the graph builds itself for free from conversation; say who asserted the
  edges, or that extraction used a model.
- **Never claim a frequency-domain mechanism** — no "frequency-domain recall",
  no "FFT", no "we transform text into a spectrum". There is no frequency
  transform anywhere in Spectral (no `rustfft`, no spectrum, nothing). Reached a
  live permagent.ai page as "frequency-domain recall" (alongside a false
  "sub-millisecond") before correction on 2026-08-17, which is why it is here.
  The three things sharing the spectral/fingerprint vocabulary:
  - **TACT fingerprint** (the live *recall* path) — a deterministic hash of four
    categorical fields,
    `make_fingerprint_hash(hall, target_hall, wing, time_bucket)`, used as a
    routing key. Not a vector, not a spectrum.
  - **Recognition** — three local channels: (1) IDF-scored **landmarks** plus
    **Shazam-style pair fingerprints** (combinatorial hashes of co-occurring
    landmarks with coarse gap buckets, after Panako), (2) **winnowed k-grams**
    with the Schleimer/MOSS guarantee, (3) a **MinHash** sketch (on by default,
    weight 3.0). The current scorer takes the stronger of rarity-weighted
    feature coverage and shingle containment. This is the "peak-pair engine" in the benchmark
    table — and note that row compares *Spectral including its MinHash channel*
    against standalone MinHash-128.
  - **`SpectralFingerprint`** — seven hand-engineered cognitive dimensions,
    **retired as a recall path** (write-time spectrograms changed 0/500
    retrieval contexts), now behind `spectrogram-legacy`.

  The Shazam/Panako lineage is **real and worth telling** — it is the genuinely
  interesting part of the design. State it as what it is: combinatorial hashing
  of salient features, borrowed from audio fingerprinting and applied to text.
  The crate's own words are "landmarks ... **the text analog of** spectral peaks
  above the noise floor" — an analogy, explicitly flagged as one. Keeping the
  analogy is fine; asserting the mechanism is not. Don't over-correct into
  dropping the lineage.
- Recognition's own benchmark table must keep its **adversarial-paraphrase row**
  (PAWS: 0.4875 peak-pair, 0.4917 MinHash-128, 0.4853 BGE-small — every system
  at chance) and the row where **plain MinHash-128 beats us** on lexical
  re-encounter (0.9988 vs 0.9946). Cutting either turns a published trade-off
  surface into a cherry-pick.
