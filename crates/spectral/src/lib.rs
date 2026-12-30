//! # Spectral
//!
//! Embedded agent memory in a local folder of SQLite databases. Use
//! [`Brain::encounter`] to recognize a visible observation and see what
//! followed it, [`Brain::turn`] for recall with outcome-based learning,
//! and [`Brain::forget`] to delete a memory and verify its removal.
//! These operations require no embeddings or model calls.
//!
//! ## Quick start
//!
//! ```no_run
//! use spectral::{Brain, Visibility};
//!
//! // Open (or create) a brain with one line
//! let brain = Brain::open("./my-brain")?;
//!
//! // Remember free-text observations
//! brain.remember("auth-decision", "Decided to use Clerk for auth", Visibility::Private)?;
//!
//! // Recall with hybrid search (memory + graph)
//! let result = brain.recall_local("what was the auth decision")?;
//! for hit in &result.memory_hits {
//!     println!("[{}] {}", hit.key, hit.content);
//! }
//! # Ok::<(), spectral::Error>(())
//! ```
//!
//! ## With an ontology and graph assertions
//!
//! ```no_run
//! use spectral::{Brain, BrainBuilder, Visibility};
//!
//! let brain = Brain::builder()
//!     .data_dir("./my-brain")
//!     .ontology_path("./ontology.toml")
//!     .build()?;
//!
//! brain.assert("Alice", "knows", "Bob", 1.0, Visibility::Private)?;
//! let result = brain.recall_graph("Alice", Visibility::Private)?;
//! println!("{} triples", result.triples.len());
//! # Ok::<(), spectral::Error>(())
//! ```
//!
//! ## Agent turns: learning from outcomes, not exposure
//!
//! [`Brain::turn`] is the recommended path for an agent loop. It records
//! delivery and hands back a receipt; nothing is reinforced until you say
//! what the agent actually used. The integrated `recall_with` path on a
//! writable brain automatically reinforces returned hits.
//!
//! ```no_run
//! use spectral::{Brain, MemoryOutcome, TurnRequest, Visibility};
//!
//! let brain = Brain::open("./my-brain")?;
//!
//! // 1. Record delivery. Recognition runs only over observations.
//! let turn = brain.turn(
//!     &TurnRequest::query("what was the auth decision", Visibility::Private)
//!         .with_observations(&["user just pasted a Clerk config file"]),
//! )?;
//!
//! // 2. ... the agent answers, using some of what it got back ...
//!
//! // 3. Report outcomes. Only `Used` is reinforced.
//! if let Some(hit) = turn.hits.first() {
//!     brain.record_turn_outcome(
//!         &turn.receipt,
//!         &[(hit.key.as_str(), MemoryOutcome::Used)],
//!     )?;
//! }
//! # Ok::<(), spectral::Error>(())
//! ```
//!
//! Uncommitted turns record exposure without reinforcing anything.
//! See the [`turn`] module for the full contract.
//!
//! ## Crate architecture
//!
//! This umbrella crate re-exports the public API. Internally:
//!
//! | Crate | Role |
//! |---|---|
//! | `spectral-core` | Content-addressed entity IDs, Ed25519 brain identity, device IDs, visibility levels |
//! | `spectral-graph` | SQLite graph store, ontology, canonicalization, federation coordinator, and the `Brain` implementation |
//! | `spectral-ingest` | Memory ingestion: classify, signal-score, fingerprint, store (memories, FTS, episodes) |
//! | `spectral-tact` | Retrieval; the production recall path is deterministic FTS5 + BM25 with re-ranking — the fingerprint/wing tiers are measured as adding nothing over FTS |
//! | `spectral-cascade` | Recognition context and result types for the retrieval pipeline |
//! | `spectral-recognition` | Embedding-free recognition ("have I seen this before?") with auditable verdicts; no accuracy claim over classical baselines |
//! | `spectral-spectrogram` | Cognitive profiles and query alignment for Harmony. The default `spectrogram-legacy` feature also exposes the older graph experiments. |
//! | `spectral-archivist` | Opt-in maintenance: dedup, gap detection, reclassification, decay, consolidation candidates |
//! | `spectral-bench-accuracy`, `spectral-bench-real` | Benchmark harnesses; not part of the library API |
//!
//! The measured record behind these one-liners — including the negative
//! results — is indexed in `docs/MEASURED_RECORD.md`.

pub mod answerability;
pub mod calendar;
pub mod extraction;
#[cfg(feature = "http-llm")]
pub mod llm;
pub mod policy;
pub mod quotation;
pub mod render;
pub mod retrieve;
pub mod supersession;
pub mod temporal;
pub mod turn;

pub use answerability::{AnswerType, AnswerabilityConfig};
pub use calendar::{CalendarMode, CitedContext, DatedSource};
pub use policy::{QuestionShape, RetrievalPolicyVersion, RetrievalRoute};
pub use render::{RenderOptions, SessionOrder};
pub use retrieve::{retrieve, RetrievePlan, Retrieved};
pub use spectral_archivist::{ArchivistConfig, ArchivistReport};
pub use spectral_ingest::document::{
    AcrBridgeHit, AcrBridgeKind, ClarificationWitness, ConceptBridgeHit, ConstellationHit,
    ConversationChanges, ConversationIndex, ConversationMatch, ConversationQuery, ConversationRank,
    DocumentChanges, DocumentHit, DocumentIndex, DocumentRanking, Embedder, EvidenceSelection,
    ExchangeBm25, ExchangeBm25Cue, ExchangeCue, ExchangeDetail, ExchangeHit, ExchangeSimilarity,
    FollowUpWitness, OperationCue, ReviewJudgment, ReviewWitness, ReviewedDocuments, ReviewedHit,
    SourceReview,
};
pub use spectral_ingest::sqlite_store::encounter::{
    normalize_template, parameter_diffs, Continuation, ContinuationWitness, Continuations,
    ConversationHits, EpisodeComparison, EpisodeIndex, EpisodeReplay, FollowUp, FollowUpBasis,
    FragmentEnding, FragmentLocation, FragmentPath, FragmentReplay, LedgerOutcomeSummary,
    NormalizedObservation, ParameterRule, PatternContinuation, PatternContinuations, PatternEnding,
    PatternEpisodeComparison, PatternFollowUp, PatternFragmentReplay, PatternPath, PatternReplay,
    PatternWitness, ReplayCheck, ReplayChoice, ReplayEnding, ReplayEpisode, ReplayLocation,
    ReplayOutcome, ReplayPath, ReviewReference, RoutineEpisodeStep, SituationOutcome,
    SituationVerdict, SituationWitnesses, SourceRank, StepVariation, WorkflowBasis, WorkflowBranch,
    WorkflowComparison, WorkflowConfig, WorkflowCue, WorkflowCursor, WorkflowEvent,
    WorkflowEvidence, WorkflowField, WorkflowIndex, WorkflowInfluence, WorkflowMajority,
    WorkflowRanking, WorkflowReplay, WorkflowReplayBranch, WorkflowReturn, WorkflowReturnWitness,
    WorkflowWindow, WorkflowWitness,
};
pub use supersession::{SupersessionConfig, SupersessionReport};
pub use temporal::{resolve_relative_dates, Certainty, ResolvedDate};

pub use turn::{
    detect_hit_conflicts, DeliveredHit, EpisodeEvidence, EvidenceTurn, FragmentMap,
    FragmentObservation, FragmentRelation, HitConflict, HitConflictKind, MemoryOutcome,
    ObservationPosition, OutcomeAdjustment, OutcomeReceipt, RecognitionMap, TurnBudget, TurnPlan,
    TurnPolicyVersion, TurnReceipt, TurnRequest, TurnResult, TurnTimings, WinnerAgreement,
};

// `TurnRequest` carries a `RecognitionContext`, so it must be reachable from
// the crate root rather than only via `spectral::graph`.
pub use spectral_graph::RecognitionContext;

use std::path::{Path, PathBuf};

// ── Re-exports ──────────────────────────────────────────────────────

pub use spectral_core::device_id::DeviceId;
pub use spectral_core::visibility::Visibility;
pub use spectral_graph::activity::{
    ActivityEpisode, ComposeRedaction, DefaultRedactionPolicy, ExcludeBundlesPolicy,
    IngestActivityStats, NoOpRedactionPolicy, ProbeOpts, ProbeWindow, RecognizedMemory,
    RedactionPolicy, RollupStats,
};
pub use spectral_graph::brain::{
    AaakOpts, AaakResult, AssertResult, Connection, ConnectionSupport, ConsolidatedFact,
    DerivationHealthReport, DerivationRepairReport, DialogueTurn, Encounter, EncounterHistory,
    EncounterMemory, EntityPolicy, EpisodeConsolidation, ExpansionOutcome, FusionTraceEntry,
    HarmonyConfig, HarmonyHits, HarmonyLayer, HarmonyMatch, HarmonyStageTrace, HarmonyTelemetry,
    HybridRecallResult, IngestResult, IngestTextOpts, IngestTextResult, MatchBasis, QueryExpansion,
    RecallResult, RecallTopKConfig, ReinforceOpts, ReinforceResult, RejectedTriple,
    RejectionReason, RememberOpts, RememberResult, ReplyWitness, RoutineEvent, RoutineEvidence,
    RoutinePosition, RoutineTracker, SequenceCompletion, SequenceMatch, Situation, SituationBasis,
    SituationSupport, StructuralAnalogy, UsedTogether, VerificationStatus, WingReclassifyReport,
};
pub use spectral_spectrogram::{
    ActionType, CognitiveProfile, QuerySpectralTarget, SpectralAlignment,
};
// Spectrogram-as-recall is retired: 0/500 contexts changed in the Tier-0
// retrieval oracle (docs/internal/ORACLE_TIER0.md). The facade re-exports of
// `CrossWingRecallResult` and `ResonantMemoryHit` were deleted outright —
// Permagent, the only consumer, never used them. The deprecated types remain
// in `spectral_graph::brain` behind the compatibility `spectrogram-legacy`
// feature for historical experiments.
pub use spectral_graph::Error;
pub use spectral_ingest::{DefaultSignalScorer, KeywordBooster, SignalScorer, SignalScorerConfig};
pub use spectral_recognition::{
    Evidence, RecognitionConflict, RecognitionResult, TraceMatch, Verdict,
};
pub use spectral_tact::LlmClient;

// Re-export chrono types used in the public API surface (recall_at, recall_local_at)
// so consumers don't need to pin chrono as a direct dependency.
pub use chrono::{DateTime, Utc};

/// Stable retrieval profiles for [`Brain::recall_with`].
///
/// Profiles are intentionally coarse. Callers needing experimental tuning can
/// still use `recall_cascade_scoped` with a full `CascadePipelineConfig`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecallProfile {
    /// Lowest-complexity deterministic cascade with adaptive context disabled.
    Fast,
    /// Validated default cascade: signal, recency, density, and dedup enabled.
    Balanced,
    /// Balanced retrieval plus caller-provided ambient recognition context.
    Adaptive,
}

/// Options for the canonical, visibility-safe integrated recall path.
#[derive(Debug, Clone)]
pub struct RecallOptions {
    /// Required visibility boundary. There is deliberately no `Default` impl,
    /// so external/federated callers cannot accidentally omit this decision.
    pub visibility: Visibility,
    pub profile: RecallProfile,
    pub context: spectral_graph::RecognitionContext,
}

impl RecallOptions {
    pub fn new(visibility: Visibility) -> Self {
        Self {
            visibility,
            profile: RecallProfile::Balanced,
            context: spectral_graph::RecognitionContext::empty(),
        }
    }

    pub fn profile(mut self, profile: RecallProfile) -> Self {
        self.profile = profile;
        self
    }

    pub fn context(mut self, context: spectral_graph::RecognitionContext) -> Self {
        self.context = context;
        self
    }
}

// Sub-crate access for advanced users
pub use spectral_core as core;
pub use spectral_graph as graph;
pub use spectral_ingest as ingest;
pub use spectral_recognition as recognition;
pub use spectral_spectrogram as spectrogram;
pub use spectral_tact as tact;

// ── Brain ───────────────────────────────────────────────────────────

/// A Spectral brain: knowledge graph + fingerprint memory store.
///
/// This is a thin wrapper around [`spectral_graph::brain::Brain`] that
/// provides a simpler constructor and re-exports all operations.
///
/// # Open with defaults
///
/// ```no_run
/// let brain = spectral::Brain::open("./my-brain").unwrap();
/// println!("Brain ID: {}", brain.brain_id());
/// ```
///
/// # Open with builder
///
/// ```no_run
/// let brain = spectral::Brain::builder()
///     .data_dir("./my-brain")
///     .ontology_path("./ontology.toml")
///     .build()
///     .unwrap();
/// ```
pub struct Brain {
    inner: spectral_graph::brain::Brain,
}

impl std::fmt::Debug for Brain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.inner.fmt(f)
    }
}

impl Brain {
    /// Open or create a brain at the given path with sensible defaults.
    ///
    /// A brain is a *directory*, not a single file. It uses
    /// `<path>/memory.db` for memories and full-text indexes,
    /// `<path>/graph.sqlite` for the entity/knowledge graph, and
    /// `<path>/recognition.db` for the recognition sidecar, plus
    /// `<path>/ontology.toml` if present (empty ontology otherwise),
    /// default wing/hall rules, and no LLM client.
    ///
    /// These are separate SQLite databases with **no cross-database
    /// transaction**: see
    /// [`RememberResult::has_no_reported_derivation_error`](spectral_graph::brain::RememberResult::has_no_reported_derivation_error).
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        BrainBuilder::new()
            .data_dir(path.as_ref())
            .auto_ontology()
            .build()
    }

    /// Start building a brain with custom configuration.
    pub fn builder() -> BrainBuilder {
        BrainBuilder::new()
    }

    /// Returns this brain's stable identifier.
    pub fn brain_id(&self) -> &spectral_core::identity::BrainId {
        self.inner.brain_id()
    }

    /// Returns this brain's public verifying key (for peers to verify its
    /// signed contributions).
    pub fn verifying_key(&self) -> &spectral_core::identity::VerifyingKey {
        self.inner.verifying_key()
    }

    /// Verify a memory hit's signed provenance against a contributor's public
    /// key. `true` only if the hit is signed, the key matches its
    /// `source_brain_id`, and the signature covers its content, timestamp,
    /// and visibility. See [`spectral_graph::brain::Brain::verify_hit`].
    pub fn verify_hit(
        hit: &spectral_ingest::MemoryHit,
        pubkey: &spectral_core::identity::VerifyingKey,
    ) -> bool {
        spectral_graph::brain::Brain::verify_hit(hit, pubkey)
    }

    /// Assert a fact: subject, predicate, object.
    ///
    /// Both sides are canonicalized through the ontology; the predicate
    /// is validated against domain/range constraints.
    pub fn assert(
        &self,
        subject: &str,
        predicate: &str,
        object: &str,
        confidence: f64,
        visibility: Visibility,
    ) -> Result<AssertResult, Error> {
        self.inner
            .assert(subject, predicate, object, confidence, visibility)
    }

    /// Assert a triple with explicit types for subject and object.
    pub fn assert_typed(
        &self,
        subject: (&str, &str),
        predicate: &str,
        object: (&str, &str),
        confidence: f64,
        visibility: Visibility,
    ) -> Result<AssertResult, Error> {
        self.inner
            .assert_typed(subject, predicate, object, confidence, visibility)
    }

    /// [`assert_typed`](Self::assert_typed) for a relation extracted from a
    /// stored memory. The audience cannot exceed that of the source.
    /// Editing, forgetting or expiring it removes this support on fresh reads.
    pub fn assert_typed_from(
        &self,
        memory_id: &str,
        subject: (&str, &str),
        predicate: &str,
        object: (&str, &str),
        confidence: f64,
        visibility: Visibility,
    ) -> Result<spectral_graph::brain::AssertResult, Error> {
        self.inner.assert_typed_from(
            memory_id, subject, predicate, object, confidence, visibility,
        )
    }

    /// Live triples whose provenance names this memory as their source.
    pub fn triples_from_memory(
        &self,
        memory_id: &str,
    ) -> Result<Vec<spectral_graph::graph_store::Triple>, Error> {
        self.inner
            .settled(|| self.inner.triples_from_memory(memory_id))
    }

    /// Returns the device ID associated with this brain instance.
    pub fn device_id(&self) -> &DeviceId {
        self.inner.device_id()
    }

    /// Remember free-text content: classify, score, fingerprint, store.
    ///
    /// A new key takes the requested visibility. Existing keys retain their
    /// visibility. A write that requires a smaller audience fails atomically.
    pub fn remember(
        &self,
        key: &str,
        content: &str,
        visibility: Visibility,
    ) -> Result<RememberResult, Error> {
        self.inner.remember(key, content, visibility)
    }

    /// Remember free-text content with full metadata control.
    /// The scope check in [Self::remember] applies even if the bytes are
    /// identical, since a retry can add session metadata.
    pub fn remember_with(
        &self,
        key: &str,
        content: &str,
        opts: RememberOpts,
    ) -> Result<RememberResult, Error> {
        self.inner.remember_with(key, content, opts)
    }

    /// Build a snapshot of currently valid memories for this clearance.
    /// A multiline memory's first line serves as its title. Single-line
    /// memories use only the body. Keys never contribute to the score.
    /// Keep it, and call [Self::refresh_document_index] after changes.
    pub fn document_index(&self, visibility: Visibility) -> Result<DocumentIndex, Error> {
        self.inner.document_index(visibility)
    }

    /// Bring a [Self::document_index] up to date with the memories valid
    /// now, within its original clearance. Only new and edited memories are
    /// read and tokenized, and every score equals a new index's. A turn
    /// given a current index reuses it. Given a stale one, it updates a copy
    /// for that turn alone, at several times the cost of a refresh.
    pub fn refresh_document_index(
        &self,
        index: &mut DocumentIndex,
    ) -> Result<DocumentChanges, Error> {
        self.inner.refresh_document_index(index)
    }

    /// Index the messages visible to this audience at `context.now`, for
    /// [TurnPlan::with_conversations] and [Self::recall_conversation].
    /// Give the messages of one conversation the same episode ID and
    /// distinct observation times, and start each with its speaker, as in
    /// "User: I moved to Lisbon." The index holds no message text.
    /// Keep it, and call [Self::refresh_conversation_index] before a turn.
    pub fn conversation_index(
        &self,
        visibility: Visibility,
        context: &RecognitionContext,
    ) -> Result<ConversationIndex, Error> {
        self.inner.conversation_index(visibility, context, None)
    }

    /// Like [Self::conversation_index], and also compare meanings with
    /// vectors from a local model that you run. Spectral includes no model.
    /// Each refresh asks `embedder` only for new and edited messages. The
    /// vectors stay in memory, so a new index asks for every message again.
    ///
    /// ```
    /// # use spectral::{Brain, RecognitionContext, Visibility};
    /// # fn model(text: &str) -> Vec<f32> { vec![text.len() as f32, 1.0] }
    /// # let dir = tempfile::tempdir().unwrap();
    /// # let brain = Brain::open(dir.path())?;
    /// let embed = |texts: &[&str]| Ok(texts.iter().map(|text| model(text)).collect());
    /// let context = RecognitionContext::empty();
    /// let index =
    ///     brain.conversation_index_with(Visibility::Private, &context, std::sync::Arc::new(embed))?;
    /// # assert!(index.search("ferry", 5, 500)?.is_empty());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn conversation_index_with(
        &self,
        visibility: Visibility,
        context: &RecognitionContext,
        embedder: std::sync::Arc<dyn Embedder>,
    ) -> Result<ConversationIndex, Error> {
        self.inner
            .conversation_index(visibility, context, Some(embedder))
    }

    /// Like [`Self::conversation_index_with`], persisting per-memory vectors in
    /// the local `memory_vectors` table keyed by `(memory_id, model_id, content_hash)`.
    /// Reopening the brain reuses cached vectors without re-calling `embedder`
    /// for unchanged visible messages. Editing a message invalidates its cached
    /// vector; [`Self::forget`] removes it across all models.
    pub fn conversation_index_cached(
        &self,
        visibility: Visibility,
        context: &RecognitionContext,
        model_id: &str,
        embedder: std::sync::Arc<dyn Embedder>,
    ) -> Result<ConversationIndex, Error> {
        self.inner.settled(|| {
            self.inner
                .conversation_index_cached(visibility, context, model_id, embedder.clone())
        })
    }

    /// Run unified Spectral Harmony search fusing Lexical/Dialogue recall with
    /// Spectrography v2 (asymmetric cognitive resonance), Temporal-Landmark
    /// Constellation Fingerprinting v2, Resonance-Gated ACR, Ambient Context,
    /// and Outcome Ledger vetoes via Reciprocal Rank Fusion. Read-only.
    #[allow(clippy::too_many_arguments)]
    pub fn harmony_search(
        &self,
        index: Option<&ConversationIndex>,
        query: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        config: &HarmonyConfig,
        max_messages: usize,
        max_bytes: usize,
    ) -> Result<HarmonyHits, Error> {
        self.inner.settled(|| {
            self.inner.harmony_hits(
                index,
                query,
                visibility,
                context,
                config,
                max_messages,
                max_bytes,
            )
        })
    }

    /// Like [`Self::harmony_search`], additionally returning a development-only
    /// stage trace keyed by opaque memory IDs (direct, exchange, fusion, packing).
    #[allow(clippy::too_many_arguments)]
    pub fn harmony_search_traced(
        &self,
        index: Option<&ConversationIndex>,
        query: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        config: &HarmonyConfig,
        max_messages: usize,
        max_bytes: usize,
    ) -> Result<(HarmonyHits, HarmonyStageTrace), Error> {
        self.inner.settled(|| {
            self.inner.harmony_hits_traced(
                index,
                query,
                visibility,
                context,
                config,
                max_messages,
                max_bytes,
            )
        })
    }

    /// Find structurally analogous prior experiences for a live *observation*
    /// (not a query) using symmetric 7D cognitive spectrography, strictly
    /// scoped by visibility and clock. Read-only.
    pub fn structural_analogies(
        &self,
        observation: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        limit: usize,
    ) -> Result<Vec<StructuralAnalogy>, Error> {
        self.inner.settled(|| {
            self.inner
                .structural_analogies(observation, visibility, context, limit)
        })
    }

    /// Persist Shazam-style temporal landmark constellation pairs from visible
    /// conversations into SQLite (`constellation_fingerprints`, inheriting
    /// `ON DELETE CASCADE` so `Brain::forget` purges them automatically).
    /// When a write lands before they are stored, it starts over and nothing
    /// of the overtaken try is kept.
    pub fn persist_landmark_constellations(
        &self,
        visibility: Visibility,
        context: &RecognitionContext,
        max_turn_gap: usize,
        max_pairs_per_conv: usize,
    ) -> Result<usize, Error> {
        self.inner.settled(|| {
            self.inner.persist_landmark_constellations(
                visibility,
                context,
                max_turn_gap,
                max_pairs_per_conv,
            )
        })
    }

    /// Deterministically distill high-salience cognitive milestones (decisions,
    /// discoveries, state transitions, causal rationales, and dated plans) from
    /// a visible episode, binding each fact to its source key and blake3 content
    /// hash (zero LLM, read-only, strictly visibility- and clock-scoped).
    pub fn consolidate_episode(
        &self,
        episode_id: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        max_facts: usize,
    ) -> Result<EpisodeConsolidation, Error> {
        self.inner
            .consolidate_episode(episode_id, visibility, context, max_facts)
    }

    /// Bring an index up to date with what its audience can see at
    /// `context.now`. The result is the same as a fresh index. Only new and
    /// edited messages are read word by word, and the words of forgotten
    /// ones are dropped. If nothing changed, this does almost no work.
    pub fn refresh_conversation_index(
        &self,
        index: &mut ConversationIndex,
        context: &RecognitionContext,
    ) -> Result<ConversationChanges, Error> {
        self.inner
            .settled(|| self.inner.refresh_conversation_index(index, context))
    }

    /// Find messages by their own words, who said them, the messages around
    /// them and the conversation they belong to. Both budgets apply. Each
    /// message costs its UTF-8 length plus one byte. No model or network is
    /// used unless the index has an [Embedder].
    ///
    /// This records no delivery or feedback. If the index no longer
    /// describes the visible records, this call uses an updated copy. Pass
    /// `None` to build one. For an attributable turn, use
    /// [TurnPlan::with_conversations].
    pub fn recall_conversation(
        &self,
        query: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        index: Option<&ConversationIndex>,
        max_messages: usize,
        max_bytes: usize,
    ) -> Result<ConversationHits, Error> {
        self.inner.settled(|| {
            self.inner.lookup_conversation(
                index,
                query,
                visibility,
                context,
                max_messages,
                max_bytes,
            )
        })
    }

    /// Hybrid recall filtered by visibility context.
    ///
    /// A `Private` context sees everything; a `Public` context sees only
    /// `Public` content. See [`Visibility::allows`] for the full matrix.
    ///
    /// **Time anchor defaults to `Utc::now()`** — correct for live queries,
    /// wrong for historical replay. Use [`recall_at()`](Self::recall_at) to
    /// anchor recency decay to the query date.
    pub fn recall(
        &self,
        query: &str,
        context_visibility: Visibility,
    ) -> Result<HybridRecallResult, Error> {
        self.inner
            .settled(|| self.inner.recall(query, context_visibility))
            .map(|r| Self::regroup_context_block(r, None))
    }

    /// Hybrid recall with an explicit time anchor for recency decay.
    ///
    /// Identical to [`recall()`](Self::recall) but uses `now` instead of
    /// `Utc::now()` for signal-score decay.
    pub fn recall_at(
        &self,
        query: &str,
        context_visibility: Visibility,
        now: DateTime<Utc>,
    ) -> Result<HybridRecallResult, Error> {
        self.inner
            .settled(|| self.inner.recall_at(query, context_visibility, now))
            .map(|r| Self::regroup_context_block(r, Some(now)))
    }

    /// R11 (BREAKING for consumers parsing the old block): `context_block` is
    /// now [`render::session_grouped`] — dated, session-grouped, role-tagged —
    /// instead of the undated TACT bundle. Measured on held-out LoCoMo with
    /// byte-identical retrieval: +19.2pp (dev) / **+14.2pp (disjoint
    /// validation, McNemar p=4.9e-4)**, the entire effect temporal-reasoning
    /// (a temporal question over an undated context is guesswork). The hits
    /// themselves are untouched; only the rendering changes.
    /// See `docs/internal/r11-render-ab-stage2-result-2026-08-06.md`.
    fn regroup_context_block(
        mut result: HybridRecallResult,
        now: Option<DateTime<Utc>>,
    ) -> HybridRecallResult {
        let now_str = now.map(|n| n.to_rfc3339());
        let mut opts = render::RenderOptions::published();
        opts.question_date = now_str.as_deref();
        result.tact.context_block =
            render::session_grouped(&result.tact.memories, &opts).join("\n");
        result
    }

    /// Convenience: recall with maximally-permissive context (returns everything).
    ///
    /// **Time anchor defaults to `Utc::now()`** — use
    /// [`recall_local_at()`](Self::recall_local_at) for historical queries.
    /// The latest `created_at` in this brain — a deterministic time anchor for
    /// recency decay. See
    /// [`spectral_graph::brain::Brain::latest_interaction_time`].
    ///
    /// Pass it to [`retrieve::RetrievePlan::with_time_anchor`] (or use
    /// [`retrieve::RetrievePlan::reproducible`]) so the decayed scores a
    /// caller reads depend on what the brain contains rather than on when the
    /// query ran. Ordering is already time-invariant — measured, see
    /// `docs/internal/decay-time-invariance-2026-08-03.md`.
    pub fn latest_interaction_time(&self) -> Result<Option<DateTime<Utc>>, Error> {
        self.inner.latest_interaction_time()
    }

    /// Re-run wing classification with the current rules. `apply = false` is a
    /// dry run. See [`spectral_graph::brain::Brain::reclassify_wings`].
    pub fn reclassify_wings(&self, apply: bool) -> Result<WingReclassifyReport, Error> {
        self.inner.reclassify_wings(apply)
    }

    /// Reclassify only memories currently in `only_wings` — the safe form of
    /// taxonomy repair. See
    /// [`spectral_graph::brain::Brain::reclassify_wings_in`].
    pub fn reclassify_wings_in(
        &self,
        only_wings: &[&str],
        apply: bool,
    ) -> Result<WingReclassifyReport, Error> {
        self.inner.reclassify_wings_in(only_wings, apply)
    }

    pub fn recall_local(&self, query: &str) -> Result<HybridRecallResult, Error> {
        self.inner
            .settled(|| self.inner.recall_local(query))
            .map(|r| Self::regroup_context_block(r, None))
    }

    /// Convenience: [`recall_at()`](Self::recall_at) with `Visibility::Private`.
    pub fn recall_local_at(
        &self,
        query: &str,
        now: DateTime<Utc>,
    ) -> Result<HybridRecallResult, Error> {
        self.inner
            .settled(|| self.inner.recall_local_at(query, now))
            .map(|r| Self::regroup_context_block(r, Some(now)))
    }

    /// Canonical integrated recall path. Unlike the legacy [`recall`](Self::recall)
    /// compatibility method, this applies the complete cascade and requires an
    /// explicit visibility boundary through [`RecallOptions`].
    pub fn recall_with(
        &self,
        query: &str,
        options: &RecallOptions,
    ) -> Result<spectral_cascade::result::CascadeResult, Error> {
        let mut config = spectral_graph::cascade_layers::CascadePipelineConfig::default();
        match options.profile {
            RecallProfile::Fast => {
                config.apply_ambient_boost = false;
                config.apply_declarative_boost = false;
                config.apply_episode_diversity = false;
                config.co_retrieval_weight = 0.0;
                config.spread = spectral_graph::spreading::AssocSpreadConfig::default();
            }
            RecallProfile::Balanced => {
                config.apply_ambient_boost = false;
            }
            RecallProfile::Adaptive => {}
        }
        self.inner
            .recall_cascade_scoped(query, &options.context, &config, options.visibility)
    }

    /// Build a read-only conversation excerpt from up to 40 Balanced hits
    /// and their immediate visible neighbors in each episode. Each returned
    /// record consumes its UTF-8 content length plus one byte for a newline.
    /// Oversized records are skipped. The ordering is by selection priority.
    ///
    /// `via` identifies the hit that supplied a neighboring turn. The clock
    /// bounds returned observations, even after an edit. Ranking still uses
    /// the current index. This does not reconstruct earlier database versions.
    /// No delivery or feedback is recorded.
    pub fn recall_dialogue(
        &self,
        query: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        max_turns: usize,
        max_bytes: usize,
    ) -> Result<Vec<DialogueTurn>, Error> {
        self.inner
            .recall_dialogue(query, visibility, context, max_turns, max_bytes)
    }

    /// Graph-only recall filtered by visibility context.
    pub fn recall_graph(
        &self,
        query: &str,
        context_visibility: Visibility,
    ) -> Result<RecallResult, Error> {
        self.inner
            .settled(|| self.inner.recall_graph(query, context_visibility))
    }

    /// Traverse in one recognition context, excluding extractions from
    /// the active session or episode before following their edges.
    pub fn recall_graph_in_context(
        &self,
        query: &str,
        visibility: Visibility,
        context: &RecognitionContext,
    ) -> Result<RecallResult, Error> {
        self.inner.settled(|| {
            self.inner
                .recall_graph_in_context(query, visibility, context)
        })
    }

    /// Extract triples from natural-language text via LLM, validate against
    /// ontology, assert valid triples, and store the original text as a memory.
    pub fn ingest_text(&self, text: &str, opts: IngestTextOpts) -> Result<IngestTextResult, Error> {
        self.inner.ingest_text(text, opts)
    }

    // Note: the facade wrappers `recall_cross_wing`, `backfill_spectrograms`,
    // and `audit_spectrogram` were deleted outright: spectrogram-as-recall is
    // retired (0/500 contexts changed, docs/internal/ORACLE_TIER0.md) and
    // Permagent — the only consumer — never called them. Historical
    // experiments reach the deprecated graph-level equivalents through
    // `spectral::graph::brain::Brain` with the `spectrogram-legacy` feature.

    /// Delete a memory by key and check fresh recall and recognition.
    /// Inspect the [`ForgetReport`](spectral_graph::brain::ForgetReport)
    /// for deletion counts and the results of both probes.
    ///
    /// Discard snapshots taken before deletion, including episode indexes
    /// and routine trackers. Independently asserted graph facts have separate
    /// provenance. SQLite files can retain deleted bytes until [`Self::vacuum`].
    pub fn forget(&self, key: &str) -> Result<spectral_graph::brain::ForgetReport, Error> {
        self.inner.forget(key)
    }

    /// Compact `memory.db`, `recognition.db` and `graph.sqlite` after
    /// [`Self::forget`]. This operation does not touch external backups or
    /// snapshots held by callers.
    ///
    /// The cleanup includes FTS optimization, WAL checkpoints and
    /// [SQLite VACUUM](https://www.sqlite.org/lang_vacuum.html).
    /// See `docs/DELETION_GUARANTEES.md` for the file-level tests.
    ///
    /// Check for `Ok` before treating cleanup as complete. The method returns
    /// [`Error::VacuumBlocked`] if another connection is still reading after
    /// five seconds. Let that reader finish, then call this again.
    pub fn vacuum(&self) -> Result<(), Error> {
        self.inner.vacuum()
    }

    /// Score a stimulus against every visibility level, including Private.
    /// Use [`Self::recognize_scoped`] for observations in a shared context.
    pub fn recognize(&self, stimulus: &str) -> Result<RecognitionResult, Error> {
        self.inner.recognize(stimulus)
    }

    /// Score only visible, live, version-matched enrollments. Scope affects
    /// the verdict, rarity weights, traces and evidence before ranking.
    /// Missing or stale enrollments return an error. Use [`Self::encounter`]
    /// for exact history even when the index is incomplete.
    pub fn recognize_scoped(
        &self,
        stimulus: &str,
        visibility: Visibility,
    ) -> Result<RecognitionResult, Error> {
        self.inner
            .settled(|| self.inner.recognize_scoped(stimulus, visibility))
    }

    /// Inspect word order in earlier visible recognition candidates. This
    /// preserves the original verdict and creates no receipt or usage event.
    pub fn review_recognition(
        &self,
        observed: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        model: &spectral_recognition::order::OrderModel,
    ) -> Result<(RecognitionResult, spectral_recognition::order::TraceReviews), Error> {
        self.inner.settled(|| {
            self.inner
                .review_recognition(observed, visibility, context, model)
        })
    }

    /// Inspect word order across the top 12 earlier candidates, completing
    /// ties up to 32 sources. An oversized boundary group is omitted in full.
    /// This leaves ordinary recognition and usage history unchanged.
    pub fn review_consensus(
        &self,
        observed: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        model: &spectral_recognition::order::OrderModel,
    ) -> Result<(RecognitionResult, spectral_recognition::order::Consensus), Error> {
        self.inner.settled(|| {
            self.inner
                .review_consensus(observed, visibility, context, model)
        })
    }

    /// Review prior, visible memories for duplicates, gaps, placement and
    /// potential consolidation. Filters the snapshot before counting or
    /// matching. Uses the supplied clock and excludes the active session.
    ///
    /// Inspecting this report does not mark a memory as used or change
    /// any score. Report contents may include full source text. Treat
    /// caller-provided project names as part of the requested scope.
    pub fn maintenance_report(
        &self,
        visibility: Visibility,
        context: &RecognitionContext,
        config: &ArchivistConfig,
    ) -> Result<ArchivistReport, Error> {
        let rows = self.inner.review_snapshot(visibility, context)?;
        Ok(ArchivistReport::from_snapshot(&rows, config, context.now))
    }

    /// Compare the continuations of a repeated situation across episodes.
    /// This snapshot is for one clearance, one session and one clock.
    /// Rebuild after changes. No recognition, delivery or feedback is recorded.
    pub fn episode_index(
        &self,
        visibility: Visibility,
        context: &RecognitionContext,
    ) -> Result<EpisodeIndex, Error> {
        self.inner.episode_index(visibility, context)
    }

    /// Compare prior runs by observed actions and the text known before
    /// each action. Supply the two wings that contain observations and
    /// actions, respectively. Rebuild on edits or scope changes.
    pub fn workflow_index(
        &self,
        visibility: Visibility,
        context: &RecognitionContext,
        observation_wing: &str,
        action_wing: &str,
    ) -> Result<WorkflowIndex, Error> {
        self.inner.settled(|| {
            self.inner
                .workflow_index(visibility, context, observation_wing, action_wing)
        })
    }

    /// Compare runs using an explicit observation ranking and action basis.
    /// [WorkflowConfig::latest_action] admits different earlier sequences and
    /// exposes the shared length on every witness. No action is executed.
    pub fn workflow_index_with(
        &self,
        visibility: Visibility,
        context: &RecognitionContext,
        observation_wing: &str,
        action_wing: &str,
        config: WorkflowConfig,
    ) -> Result<WorkflowIndex, Error> {
        self.inner.settled(|| {
            self.inner.workflow_index_with(
                visibility,
                context,
                observation_wing,
                action_wing,
                config,
            )
        })
    }

    /// Verify that a streaming tracker still refers to the same eligible
    /// episodes. Rebuild it after a failed check.
    pub fn verify_routine(
        &self,
        tracker: &RoutineTracker,
        visibility: Visibility,
        context: &RecognitionContext,
    ) -> Result<(), Error> {
        self.inner.verify_routine(tracker, visibility, context)
    }

    /// Build a read-only, visibility- and clock-scoped streaming routine
    /// tracker over eligible prior episodes. Feed independent live
    /// observations via [`RoutineTracker::observe`] to receive edge-triggered
    /// lock, transfer and divergence events backed by verified records.
    pub fn routine_tracker(
        &self,
        visibility: Visibility,
        context: &RecognitionContext,
    ) -> Result<RoutineTracker, Error> {
        self.inner
            .settled(|| self.inner.routine_tracker(visibility, context))
    }

    /// Like [`Self::routine_tracker`] with custom [`spectral_recognition::StreamConfig`].
    pub fn routine_tracker_with_config(
        &self,
        visibility: Visibility,
        context: &RecognitionContext,
        config: spectral_recognition::StreamConfig,
    ) -> Result<RoutineTracker, Error> {
        self.inner.settled(|| {
            self.inner
                .routine_tracker_with_config(visibility, context, config.clone())
        })
    }

    /// Fast, read-only ordered recognition over 3–16 observations. Returns
    /// the complete matching records and visible follow-ups only if unique.
    pub fn recognize_sequence(
        &self,
        observations: &[&str],
        visibility: Visibility,
        context: &RecognitionContext,
        max_following: usize,
    ) -> Result<Option<SequenceMatch>, Error> {
        self.inner
            .recognize_sequence(observations, visibility, context, max_following)
    }

    /// Read-only observation recognition, including one possible historical
    /// missing step and connections supported by multiple cues. Pass a single
    /// session's ordered observations. The limit bounds follow-ups and each
    /// list of connections (at most three). No delivery or use is recorded.
    /// Fingerprints compete only when the current content was observed
    /// strictly before the context clock and outside the active session.
    /// Use [Self::recognize_scoped] to inspect all visible versions instead.
    pub fn recognize_situation(
        &self,
        observations: &[&str],
        visibility: Visibility,
        context: &RecognitionContext,
        limit: usize,
    ) -> Result<Situation, Error> {
        self.inner.settled(|| {
            self.inner
                .recognize_situation(observations, visibility, context, limit)
        })
    }

    /// Read-only answer to "have I seen this, and what followed?" Exact
    /// stored bytes take precedence over fingerprints, including for short
    /// observations. With multiple copies, select the latest by creation time
    /// (id breaks ties) and report the visible copy count. Include at most
    /// `max_following` strictly later records from that episode, in time order.
    /// No reinforcement, delivery ledger entry, model call or inferred cause.
    pub fn encounter(
        &self,
        stimulus: &str,
        visibility: Visibility,
        max_following: usize,
    ) -> Result<Encounter, Error> {
        self.inner
            .settled(|| self.inner.encounter(stimulus, visibility, max_following))
    }

    /// True when a read-only open had to substitute an empty recognition index.
    pub fn recognition_degraded(&self) -> bool {
        self.inner.recognition_degraded()
    }

    /// Is anything still enrolled in the recognition index under this memory
    /// id? Substrate truth, independent of whether that residue is strong
    /// enough to produce a verdict.
    ///
    /// [`recognize`](Self::recognize) deliberately withholds identity for a
    /// memory whose row is gone — a verdict a consumer cannot resolve is worse
    /// than a weaker one. That is the right answer for a consumer and the
    /// wrong one for an auditor, so detectability gets its own entry point:
    /// this reports residue the guarded path hides. Use it after deleting a
    /// memory by any path other than [`forget`](Self::forget) — a raw
    /// `DELETE`, a retention sweep — to prove the recognition sidecar was
    /// cleaned, since it lives in a separate database file that no foreign key
    /// cascade can reach.
    pub fn recognition_residue(&self, memory_id: &str) -> Result<bool, Error> {
        self.inner.recognition_residue(memory_id)
    }

    /// Reinforce memories that the caller found useful from a recall result.
    pub fn reinforce(&self, opts: ReinforceOpts) -> Result<ReinforceResult, Error> {
        self.inner.reinforce(opts)
    }

    /// Returns the agent's foundational facts as a token-budgeted context
    /// string suitable for system prompt injection (AAAK / L1 curated memory).
    pub fn aaak(&self, opts: AaakOpts) -> Result<AaakResult, Error> {
        self.inner.aaak(opts)
    }

    /// Ingest a document: hash content, create document node, link mentions.
    pub fn ingest_document(
        &self,
        source: &str,
        content: &str,
        visibility: Visibility,
    ) -> Result<IngestResult, Error> {
        self.inner.ingest_document(source, content, visibility)
    }

    /// Probe: given a context string (e.g., recent activity text), find
    /// memories that are relevant to the current cognitive state.
    ///
    /// This is the recognition-mode entry point. Unlike `recall` (which is
    /// query-initiated: "what do I know about X?"), probe is system-initiated:
    /// "given what the user is doing, what related knowledge exists?"
    pub fn probe(&self, context: &str, opts: ProbeOpts) -> Result<Vec<RecognizedMemory>, Error> {
        self.inner
            .settled(|| self.inner.probe(context, opts.clone()))
    }

    /// Probe recent activity: synthesizes recent activity-wing memories into
    /// a context string and probes the brain for related knowledge.
    ///
    /// This is the ambient-awareness entry point. Consumers call this
    /// periodically (e.g., on each chat turn) to surface relevant memories
    /// from the user's recent activity without an explicit query.
    pub fn probe_recent(
        &self,
        window: ProbeWindow,
        opts: ProbeOpts,
    ) -> Result<Vec<RecognizedMemory>, Error> {
        self.inner
            .settled(|| self.inner.probe_recent(window.clone(), opts.clone()))
    }

    /// Expand a query into FTS terms **and** report what expansion did:
    /// which candidate terms the index could match, which were dropped for
    /// being absent from it, and whether the brain holds no vocabulary for
    /// the expansion at all ([`ExpansionOutcome::NoVocabulary`]).
    ///
    /// The audit exists because expansion fails silently: a curated alias the
    /// corpus has never contained produces no error and no empty result, it
    /// just widens the search with a term that can match nothing.
    pub fn expand_query_audited(&self, query: &str) -> QueryExpansion {
        self.inner.expand_query_audited(query)
    }

    /// Keep only the terms this brain's index can actually match — the
    /// constraint above, for expansion produced outside the brain (an
    /// LLM-proposed term list, say). `Ok(None)` means the store has no
    /// vocabulary view and the terms must be left alone.
    pub fn filter_to_vocabulary(&self, terms: &[String]) -> Result<Option<Vec<String>>, Error> {
        self.inner.filter_to_vocabulary(terms)
    }

    /// Dump up to `max_terms` of this brain's real index vocabulary,
    /// most-carried first — what a query expansion is allowed to use. Terms
    /// are as the index holds them (porter stems by default), so this is for
    /// curating an expansion table, not for deciding membership; membership is
    /// [`filter_to_vocabulary`](Self::filter_to_vocabulary). Needs a writable
    /// handle.
    pub fn index_vocabulary(
        &self,
        max_terms: usize,
    ) -> Result<Vec<spectral_ingest::VocabularyTerm>, Error> {
        self.inner.index_vocabulary(max_terms)
    }

    /// Top-K FTS retrieval with additive re-ranking. Zero LLM cost.
    pub fn recall_topk_fts(
        &self,
        query: &str,
        config: &RecallTopKConfig,
        visibility: Visibility,
    ) -> Result<Vec<spectral_ingest::MemoryHit>, Error> {
        self.inner.recall_topk_fts(query, config, visibility)
    }

    /// Run the integrated retrieval pipeline with ambient boost.
    ///
    /// The [`RecognitionContext`] supplies wing, time and ambient cues
    /// for re-ranking. See also [`Self::recall`].
    pub fn recall_cascade(
        &self,
        query: &str,
        context: &spectral_graph::RecognitionContext,
        config: &spectral_graph::cascade_layers::CascadePipelineConfig,
    ) -> Result<spectral_cascade::result::CascadeResult, Error> {
        self.inner.recall_cascade(query, context, config)
    }

    /// Integrated cascade recall with an explicit visibility boundary.
    pub fn recall_cascade_scoped(
        &self,
        query: &str,
        context: &spectral_graph::RecognitionContext,
        config: &spectral_graph::cascade_layers::CascadePipelineConfig,
        visibility: Visibility,
    ) -> Result<spectral_cascade::result::CascadeResult, Error> {
        self.inner
            .recall_cascade_scoped(query, context, config, visibility)
    }

    /// Rebuild the co-retrieval pairs index from accumulated retrieval events.
    ///
    /// Full recompute (not incremental). Atomic replace via single transaction —
    /// concurrent reads are safe. Idempotent. Returns the number of pairs written.
    pub fn rebuild_co_retrieval_index(&self) -> Result<usize, Error> {
        self.inner.rebuild_co_retrieval_index()
    }

    /// Rebuild the co-retrieval pairs index from retrieval events whose
    /// `method` starts with one of `method_prefixes`. An empty slice means
    /// every method — identical to [`Brain::rebuild_co_retrieval_index`].
    ///
    /// The event log is not homogeneous: `cascade` rows record the **full
    /// returned set** (exposure — every hit the caller was shown), while
    /// `turn:*` rows record only the subset the caller reported as **used**.
    /// Rebuilding over the union blends the two, and because exposure rows are
    /// far denser they dominate the counts — so an evaluation of
    /// outcome-credited co-retrieval run over everything cannot be
    /// interpreted. Pass [`spectral_ingest::TURN_EVENT_METHOD_PREFIX`] to
    /// build from turn events alone.
    pub fn rebuild_co_retrieval_index_for_methods(
        &self,
        method_prefixes: &[String],
    ) -> Result<usize, Error> {
        self.inner
            .rebuild_co_retrieval_index_for_methods(method_prefixes)
    }

    /// Bound constellation fingerprint fan-out per write. `None` (default) is
    /// unbounded. Setting a cap makes ingest cost flat in corpus size instead
    /// of growing with it; see the inner method for the measured trade-off.
    pub fn set_max_fingerprint_peers(&mut self, cap: Option<usize>) {
        self.inner.set_max_fingerprint_peers(cap);
    }

    /// Report bounded coverage of derived memory state without mutating it.
    ///
    /// **Does not cover recognition enrolment**, so a clean report is not
    /// evidence that no memory is missing from the recognition index. Do not
    /// use it to gate [`repair_derivations`](Self::repair_derivations).
    pub fn derivation_health(&self, limit: usize) -> Result<DerivationHealthReport, Error> {
        self.inner.derivation_health(limit)
    }

    /// Idempotently repair derived state after interrupted or legacy ingests.
    ///
    /// Run on a **schedule**, not gated behind
    /// [`derivation_health`](Self::derivation_health): that report has no
    /// missing-enrolment field, so gating would skip the repair exactly when a
    /// crash tear needs it. The unconditional re-enrol is the repair.
    pub fn repair_derivations(&self, limit: usize) -> Result<DerivationRepairReport, Error> {
        self.inner.repair_derivations(limit)
    }

    /// Direct access to the underlying graph store.
    pub fn store(&self) -> &spectral_graph::graph_store::GraphStore {
        self.inner.store()
    }

    /// Direct access to the ontology.
    pub fn ontology(&self) -> &spectral_graph::ontology::Ontology {
        self.inner.ontology()
    }

    /// Fetch a memory by ID. Returns None if not found.
    pub fn get_memory(&self, id: &str) -> Result<Option<spectral_ingest::Memory>, Error> {
        self.inner.get_memory(id)
    }

    /// Set the description field on a memory and update description_generated_at.
    pub fn set_description(&self, id: &str, description: &str) -> Result<(), Error> {
        self.inner.set_description(id, description)
    }

    /// Set the hall on an existing memory and re-hash the constellation
    /// fingerprints it participates in, so TACT tier‑1 routes on the new hall
    /// (R40). Returns `false` for an unknown id. Default vocabulary
    /// `fact | preference | discovery | advice | rule | event`; pass the hall
    /// at write time via `RememberOpts::hall` when it is already known.
    pub fn set_hall(&self, id: &str, hall: &str) -> Result<bool, Error> {
        self.inner.set_hall(id, hall)
    }

    /// Set the description on a graph entity. Idempotent: setting the same value
    /// twice is a no-op. Descriptions improve over time as understanding deepens.
    pub fn set_entity_description(
        &self,
        entity_id: &spectral_core::entity_id::EntityId,
        description: &str,
    ) -> Result<(), Error> {
        self.inner.set_entity_description(entity_id, description)
    }

    /// Write (insert-or-update) a typed field on an entity, with provenance.
    /// An `Enriched` write never overwrites a `Manual` field (enforced in the
    /// store). Returns `false` when suppressed, `true` when applied.
    pub fn set_entity_field(
        &self,
        entity_id: &spectral_core::entity_id::EntityId,
        field_name: &str,
        value: &str,
        source: spectral_ingest::FieldSource,
        source_url: Option<&str>,
    ) -> Result<bool, Error> {
        self.inner
            .set_entity_field(entity_id, field_name, value, source, source_url)
    }

    /// Read all typed fields for an entity (provenance included).
    pub fn get_entity_fields(
        &self,
        entity_id: &spectral_core::entity_id::EntityId,
    ) -> Result<Vec<spectral_ingest::EntityField>, Error> {
        self.inner.get_entity_fields(entity_id)
    }

    /// List memories where description IS NULL, ordered by created_at DESC.
    pub fn list_undescribed(&self, limit: usize) -> Result<Vec<spectral_ingest::Memory>, Error> {
        self.inner.list_undescribed(limit)
    }

    /// Mark source memories as consolidated into a target summary.
    /// Target must exist. Idempotent on same source→target pair.
    /// Flattens chains on write and merges signal scores (capped at 1.0).
    pub fn consolidate_into(
        &self,
        source_keys: &[String],
        target_key: &str,
        opts: &spectral_ingest::ConsolidateOpts,
    ) -> Result<spectral_ingest::ConsolidationResult, Error> {
        self.inner.consolidate_into(source_keys, target_key, opts)
    }

    /// List consolidation edges, optionally filtered to a specific target.
    pub fn list_consolidated(
        &self,
        target_key: Option<&str>,
    ) -> Result<Vec<spectral_ingest::ConsolidationEdge>, Error> {
        self.inner.list_consolidated(target_key)
    }

    /// List memory keys not consolidated as sources.
    pub fn list_unconsolidated(&self, limit: usize) -> Result<Vec<String>, Error> {
        self.inner.list_unconsolidated(limit)
    }

    /// Layered / provenance-linked recall: each hit paired with its
    /// ground-truth source memories (drill-down through `consolidation_edges`).
    /// See [`spectral_graph::brain::Brain::recall_with_provenance`].
    pub fn recall_with_provenance(
        &self,
        query: &str,
        config: &RecallTopKConfig,
        visibility: Visibility,
        max_sources_per_hit: usize,
    ) -> Result<Vec<spectral_graph::brain::LayeredHit>, Error> {
        self.inner
            .recall_with_provenance(query, config, visibility, max_sources_per_hit)
    }

    /// Recognition/co-retrieval-driven consolidation candidates (recurring
    /// clusters worth abstracting). See
    /// [`spectral_graph::brain::Brain::consolidation_candidates`].
    pub fn consolidation_candidates(
        &self,
        min_co_count: u64,
        scan_limit: usize,
    ) -> Result<Vec<spectral_graph::brain::ConsolidationCandidate>, Error> {
        self.inner
            .consolidation_candidates(min_co_count, scan_limit)
    }

    /// Consolidate sources into a higher-tier abstraction whose content comes
    /// from `summarize` (the one optional-LLM seam). See
    /// [`spectral_graph::brain::Brain::consolidate_with`].
    pub fn consolidate_with<F>(
        &self,
        source_keys: &[String],
        target_key: &str,
        tier: spectral_ingest::CompactionTier,
        summarize: F,
    ) -> Result<spectral_graph::brain::RememberResult, Error>
    where
        F: FnOnce(&[String]) -> String,
    {
        self.inner
            .consolidate_with(source_keys, target_key, tier, summarize)
    }

    /// Deterministic `$0` extractive consolidation (no LLM). See
    /// [`spectral_graph::brain::Brain::consolidate_extractive`].
    pub fn consolidate_extractive(
        &self,
        source_keys: &[String],
        target_key: &str,
        tier: spectral_ingest::CompactionTier,
    ) -> Result<spectral_graph::brain::RememberResult, Error> {
        self.inner
            .consolidate_extractive(source_keys, target_key, tier)
    }

    /// Store a pre-computed abstraction (e.g. a Librarian-generated atom) over
    /// the given sources. See
    /// [`spectral_graph::brain::Brain::consolidate_as`].
    pub fn consolidate_as(
        &self,
        source_keys: &[String],
        target_key: &str,
        tier: spectral_ingest::CompactionTier,
        content: &str,
    ) -> Result<spectral_graph::brain::RememberResult, Error> {
        self.inner
            .consolidate_as(source_keys, target_key, tier, content)
    }

    /// Annotate a memory with contextual who/where/why/how metadata.
    ///
    /// Writes a [`spectral_ingest::MemoryAnnotation`] row to the
    /// `memory_annotations` table. Idempotent on
    /// `(memory_id, description, when_)`: if an identical annotation
    /// already exists the call is a no-op and the existing row is returned.
    pub fn annotate(
        &self,
        memory_id: &str,
        input: spectral_ingest::AnnotationInput,
    ) -> Result<spectral_ingest::MemoryAnnotation, Error> {
        self.inner.annotate(memory_id, input)
    }

    /// List all annotations for a memory. Read-only, returns an empty
    /// Vec when no annotations exist for the given memory_id.
    pub fn list_annotations(
        &self,
        memory_id: &str,
    ) -> Result<Vec<spectral_ingest::MemoryAnnotation>, Error> {
        self.inner.list_annotations(memory_id)
    }

    /// Update the `compaction_tier` on an existing memory.
    ///
    /// Used by rollup consumers (e.g., Permagent's Librarian) to track
    /// compaction state as ambient-stream memories are aggregated from
    /// `Raw` → `HourlyRollup` → `DailyRollup` → `WeeklyRollup`.
    /// Idempotent: setting the same tier twice is a no-op. Writes a
    /// single UPDATE to the `memories` table.
    pub fn set_compaction_tier(
        &self,
        memory_id: &str,
        tier: spectral_ingest::CompactionTier,
    ) -> Result<(), Error> {
        self.inner.set_compaction_tier(memory_id, tier)
    }

    /// List episodes, optionally filtered by wing.
    ///
    /// Read-only scan of the `episodes` table, ordered by `started_at`
    /// descending, up to `limit` rows. Pass `None` for `wing` to list
    /// across all wings. Cost is O(limit) — bounded by the limit parameter.
    pub fn list_episodes(
        &self,
        wing: Option<&str>,
        limit: usize,
    ) -> Result<Vec<spectral_ingest::Episode>, Error> {
        self.inner.list_episodes(wing, limit)
    }

    /// Get all memories belonging to an episode.
    ///
    /// Read-only. Returns memories ordered by `created_at` ascending.
    /// Returns an empty Vec if the episode_id does not exist.
    pub fn list_memories_by_episode(
        &self,
        episode_id: &str,
    ) -> Result<Vec<spectral_ingest::Memory>, Error> {
        self.inner.list_memories_by_episode(episode_id)
    }

    /// Return memories most frequently co-retrieved with the given memory_id.
    ///
    /// Reads from the `co_retrieval_pairs` table (populated by
    /// [`rebuild_co_retrieval_index`](Brain::rebuild_co_retrieval_index)).
    /// Returns up to `limit` results ordered by co-occurrence count
    /// descending. Returns an empty Vec if the memory_id has no
    /// co-retrieval data or if the index has not been built yet.
    pub fn related_memories(
        &self,
        memory_id: &str,
        limit: usize,
    ) -> Result<Vec<spectral_ingest::RelatedMemory>, Error> {
        self.inner.related_memories(memory_id, limit)
    }

    /// Anticipatory recall: recommend memories associated with `memory_id`,
    /// ranked by **lift** (context-specific association) rather than raw
    /// co-retrieval count — a recommender over the user's own memories that
    /// surfaces what their current context is *specifically* associated with,
    /// suppressing globally-popular blobs. Deterministic, no LLM. See
    /// [`spectral_graph::brain::Brain::recommend`].
    pub fn recommend(
        &self,
        memory_id: &str,
        limit: usize,
        min_co_count: u64,
    ) -> Result<Vec<spectral_ingest::RelatedMemory>, Error> {
        self.inner.recommend(memory_id, limit, min_co_count)
    }

    /// Count all retrieval events in the database.
    ///
    /// Read-only. Scans the `retrieval_events` table. Useful for
    /// verifying that the feedback loop is logging events.
    pub fn count_retrieval_events(&self) -> Result<usize, Error> {
        self.inner.count_retrieval_events()
    }

    /// Count retrieval events filtered by method (e.g., `"cascade"`,
    /// `"topk_fts"`).
    ///
    /// Read-only. Scans `retrieval_events` with a WHERE clause on
    /// the `method` column.
    pub fn count_retrieval_events_by_method(&self, method: &str) -> Result<usize, Error> {
        self.inner.count_retrieval_events_by_method(method)
    }

    /// List retrieval events for a given session, ordered by timestamp ASC.
    ///
    /// Read-only. Queries the `retrieval_events` table filtered by
    /// `session_id`, up to `limit` rows. Returns an empty Vec if no
    /// events exist for the session.
    pub fn events_for_session(
        &self,
        session_id: &str,
        limit: usize,
    ) -> Result<Vec<spectral_ingest::RetrievalEvent>, Error> {
        self.inner.events_for_session(session_id, limit)
    }

    /// List unique memory IDs that surfaced in a session, ordered by
    /// first appearance.
    ///
    /// Read-only. Extracts distinct memory IDs from `retrieval_events`
    /// for the given `session_id`. Returns an empty Vec if no events
    /// exist for the session.
    pub fn memories_for_session(&self, session_id: &str) -> Result<Vec<String>, Error> {
        self.inner.memories_for_session(session_id)
    }
}

// ── BrainBuilder ────────────────────────────────────────────────────

/// Builder for configuring a [`Brain`].
///
/// ```no_run
/// let brain = spectral::Brain::builder()
///     .data_dir("./my-brain")
///     .ontology_path("./ontology.toml")
///     .build()
///     .unwrap();
/// ```
#[derive(Default)]
pub struct BrainBuilder {
    data_dir: Option<PathBuf>,
    ontology_path: Option<PathBuf>,
    memory_db_path: Option<PathBuf>,
    llm_client: Option<Box<dyn LlmClient>>,
    wing_rules: Option<Vec<(String, String)>>,
    hall_rules: Option<Vec<(String, String)>>,
    device_id: Option<DeviceId>,
    entity_policy: Option<EntityPolicy>,
    fts_tokenizer: Option<String>,
    fingerprints: Option<bool>,
    enable_spectrogram: bool,
    read_only: bool,
    auto_ontology: bool,
}

impl std::fmt::Debug for BrainBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrainBuilder")
            .field("data_dir", &self.data_dir)
            .field("ontology_path", &self.ontology_path)
            .finish_non_exhaustive()
    }
}

impl BrainBuilder {
    fn new() -> Self {
        Self::default()
    }

    /// Set the data directory (required).
    pub fn data_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.data_dir = Some(path.into());
        self
    }

    /// Set the ontology TOML file path.
    pub fn ontology_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.ontology_path = Some(path.into());
        self.auto_ontology = false;
        self
    }

    /// Set the SQLite memory database path (default: `<data_dir>/memory.db`).
    pub fn memory_db_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.memory_db_path = Some(path.into());
        self
    }

    /// Set an LLM client for TACT classification.
    pub fn llm_client(mut self, client: Box<dyn LlmClient>) -> Self {
        self.llm_client = Some(client);
        self
    }

    /// Set custom wing detection rules.
    pub fn wing_rules(mut self, rules: Vec<(String, String)>) -> Self {
        self.wing_rules = Some(rules);
        self
    }

    /// Set custom hall detection rules.
    pub fn hall_rules(mut self, rules: Vec<(String, String)>) -> Self {
        self.hall_rules = Some(rules);
        self
    }

    /// Set a device identifier for this brain instance.
    pub fn device_id(mut self, id: DeviceId) -> Self {
        self.device_id = Some(id);
        self
    }

    /// Set the entity policy for assert(). Default is Strict.
    pub fn entity_policy(mut self, policy: EntityPolicy) -> Self {
        self.entity_policy = Some(policy);
        self
    }

    /// Enable write-time cognitive spectrogram persistence (`memory_spectrogram`)
    /// on ingest. This requires the default `spectrogram-legacy` feature.
    /// The default setting is false. Query-time Harmony profiles work
    /// independently of persistence, including in minimal builds.
    pub fn spectrogram(mut self, on: bool) -> Self {
        self.enable_spectrogram = on;
        self
    }

    /// Set the FTS5 tokenizer for the memories full-text index.
    ///
    /// Default (unset): `"porter unicode61"` — deterministic stemming that
    /// bridges plural/inflected queries to singular content. Pass
    /// `"unicode61"` to disable stemming. A brain built with a different
    /// tokenizer is migrated (one-time FTS index rebuild) on open.
    pub fn fts_tokenizer(mut self, tokenizer: impl Into<String>) -> Self {
        self.fts_tokenizer = Some(tokenizer.into());
        self
    }

    /// Store constellation links for every memory (`true`) or none (`false`).
    ///
    /// Default (unset): only for memories filed under a wing by the caller or
    /// a wing rule. Topic search reaches the rest only when a caller names
    /// `general` as the focus wing, and there they found less evidence than
    /// no links on LoCoMo and REALTALK, at twice the cost of a save.
    pub fn fingerprints(mut self, on: bool) -> Self {
        self.fingerprints = Some(on);
        self
    }

    /// Open the brain strictly read-only: opening never mutates the brain
    /// (no directory/identity creation, no migrations, no FTS rebuild),
    /// recall paths skip their ambient writes, and write APIs return
    /// `Error::ReadOnly`. Required mode for federated read-time fan-out
    /// over a brain you don't own. Fails if the brain does not exist.
    pub fn read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    /// Use `<data_dir>/ontology.toml` if it exists, or an empty ontology.
    fn auto_ontology(mut self) -> Self {
        self.auto_ontology = true;
        self
    }

    /// Build and open the brain.
    pub fn build(self) -> Result<Brain, Error> {
        let data_dir = self
            .data_dir
            .ok_or_else(|| Error::Schema("data_dir is required".into()))?;

        let ontology_path = if let Some(p) = self.ontology_path {
            p
        } else if self.auto_ontology {
            let candidate = data_dir.join("ontology.toml");
            if !candidate.exists() {
                std::fs::create_dir_all(&data_dir)?;
                std::fs::write(&candidate, "version = 1\n")?;
            }
            candidate
        } else {
            return Err(Error::Schema(
                "ontology_path is required (use .ontology_path() or Brain::open())".into(),
            ));
        };

        let config = spectral_graph::brain::BrainConfig {
            data_dir,
            ontology_path,
            memory_db_path: self.memory_db_path,
            llm_client: self.llm_client,
            wing_rules: self.wing_rules,
            hall_rules: self.hall_rules,
            device_id: self.device_id,
            enable_spectrogram: self.enable_spectrogram,
            entity_policy: self.entity_policy.unwrap_or_default(),
            sqlite_mmap_size: None,
            fts_tokenizer: self.fts_tokenizer,
            fingerprints: self.fingerprints,
            read_only: self.read_only,
            activity_wing: "activity".into(),
            redaction_policy: None,
            tact_config: None,
            ..Default::default()
        };

        let inner = spectral_graph::brain::Brain::open(config)?;
        Ok(Brain { inner })
    }
}
