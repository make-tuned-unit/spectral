//! The agent-turn contract: typed inputs, a delivery receipt, and deferred
//! outcome-bearing feedback.
//!
//! # Why this exists
//!
//! Every other recall entry point auto-reinforces **every returned hit** at
//! retrieval time (`cascade_layers.rs`, gated on the new `write_back` flag).
//! That credits *exposure*, not usefulness: all `k` hits are strengthened
//! before the consumer has filtered them, and the co-access log records the
//! full returned set. Measured consequence on Permagent's real workload:
//! 728/744 events returned roughly the same 40 memories, and the co-retrieval
//! edges built from those events made top-5 relevance ~3–4.5:1 *worse*
//! (`docs/internal/LAST_LOOK.md`, `docs/internal/tickets/coretrieval-regression.md`).
//!
//! A turn separates the two halves:
//!
//! 1. [`Brain::turn`](crate::Brain::turn) retrieves **read-only** and returns a
//!    [`TurnReceipt`] naming exactly what was delivered, in rank order.
//! 2. [`Brain::record_turn_outcome`](crate::Brain::record_turn_outcome) is
//!    called after the actor has finished, and reinforces **only** the
//!    memories reported [`MemoryOutcome::Used`]. `Wrong` and `Ignored` never
//!    strengthen anything.
//!
//! It also stops conflating two different questions. Recall answers "what is
//! relevant to this query"; recognition answers "have I encountered this
//! before". Feeding questions to a content re-encounter engine is why real-query
//! recognition measured 0.9% wing precision / 10.9% cascade agreement
//! (`docs/internal/RECOGNITION_BASELINE.md`). Here they are separate typed
//! fields: recognition runs over [`TurnRequest::observations`] and **never**
//! implicitly over the query.
//!
//! # Scope of this version
//!
//! [`TurnPolicyVersion::V1`] pins retrieval to the same cascade pipeline the
//! existing `recall_cascade_scoped` uses, with write-back disabled — so hit
//! sets are identical to today's and only the *feedback timing* changes.
//!
//! # The outcome ledger
//!
//! Every delivery is persisted to `turn_events` / `turn_members` — each member
//! with its rank and its outcome (`used` / `wrong` / `ignored` /
//! `unreported`). This was initially deferred as "auditability, not behavior",
//! which was wrong: without it `Wrong` and `Ignored` live only in a returned
//! struct and vanish, so *"delivered repeatedly and never used"* — the one
//! question negative evidence exists to answer — is structurally
//! unanswerable. `Unreported` is a first-class state: a turn whose outcome is
//! never committed still recorded an exposure.
//!
//! Two properties are load-bearing:
//!
//! * **Occurrence identity ≠ delivery digest.** Two identical deliveries are
//!   two real turns. Collapsing them would undercount exposure, which is the
//!   quantity the ledger exists to measure.
//! * **The ledger write and the `Used` reinforcement are one transaction**, and
//!   replaying a commit is a no-op. Reinforcement is additive, so a retry that
//!   re-applied it would silently double-count the same evidence.
//!
//! The ledger is **evidence, not policy**. Nothing here decays, merges, or
//! forgets anything automatically — see [`Brain::memory_outcome_evidence`].

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use spectral_graph::cascade_layers::CascadePipelineConfig;

use crate::policy::{QuestionShape, RetrievalRoute};
use spectral_graph::RecognitionContext;
use spectral_ingest::MemoryHit;
use spectral_recognition::RecognitionResult;

use crate::{Brain, Error, Visibility};

pub mod associations;
pub mod conflicts;
mod evidence_pack;
pub mod passages;
mod plan;
mod recognition_map;
pub mod recurring;
mod replies;
pub mod responses;
pub mod title_reviews;
pub use conflicts::{detect_hit_conflicts, HitConflict, HitConflictKind};
pub use plan::{EpisodeEvidence, EvidenceTurn, OutcomeAdjustment, TurnPlan};
pub use recognition_map::{
    FragmentMap, FragmentObservation, FragmentRelation, ObservationPosition, RecognitionMap,
    WinnerAgreement,
};
pub use replies::ReplyRanking;

/// Non-overlapping wall times for one successful [TurnPlan::deliver_timed].
/// Measurements stay with the caller and never enter the delivery ledger.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TurnTimings {
    /// Source ranking and any requested graph, dialogue and history evidence.
    pub evidence: Duration,
    /// Recognition of the original observations.
    pub recognition: Duration,
    /// Final revision check, member hashes and receipt construction.
    pub receipt: Duration,
    /// Recording the delivery. In deferred mode this measures submission only.
    pub ledger: Duration,
    /// How often the turn started. More than once if a write landed in the
    /// middle. The times cover every try.
    pub attempts: u32,
}

impl TurnTimings {
    pub fn total(&self) -> Duration {
        self.evidence + self.recognition + self.receipt + self.ledger
    }
}

struct TurnClock {
    last: Instant,
    times: TurnTimings,
}

impl TurnClock {
    /// Add the time since the last lap to one stage.
    fn lap(&mut self, stage: fn(&mut TurnTimings) -> &mut Duration) {
        let now = Instant::now();
        *stage(&mut self.times) += now.duration_since(self.last);
        self.last = now;
    }
}

/// Versioned retrieval policy. The version is part of the receipt so a result
/// can name the exact executable configuration that produced it — the
/// distinction between "a benchmark number" and "a product number".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum TurnPolicyVersion {
    /// Today's cascade pipeline defaults, with retrieval-time write-back
    /// disabled and reinforcement deferred to the outcome commit.
    ///
    /// Applies **no** question-shape classification: every query gets the
    /// generic cascade config.
    #[default]
    V1,
    /// V1 plus the versioned retrieval policy: the query is classified into a
    /// [`QuestionShape`], and that shape's per-shape cascade profile and
    /// retrieval route are applied.
    ///
    /// This exists because [`crate::policy`] previously described a
    /// configuration the library never executed — only the benchmark harness
    /// applied `cascade_profile`, so a published number could not be
    /// reproduced through the public API. V2 closes that gap.
    ///
    /// Opt-in. V1 remains the default so no existing caller changes behaviour.
    V2Shaped,
    /// Live Passage retrieval with explicit source reviews. Select this
    /// through [TurnPlan::with_reviews] so the review set and limit are known.
    ReviewedV1,
    /// Query-only document routing through [TurnPlan::with_routed_documents].
    RoutedDocumentsV1,
    /// Query routing followed by a bounded response search for long statements.
    /// Use [TurnPlan::with_responses] to supply the scoped index and limit.
    ResponsesV1,
    /// Expand a Passage search from cues shared by distinct current hits.
    RecurringCuesV1,
    /// Learned title associations for short queries, response search otherwise.
    AssociationsV1,
    /// Rerank reviewed candidates with title terms from the caller's profile.
    TitleReviewsV1,
    /// Scale explicit review support across all matching documents before
    /// selecting the titles to inspect. Use [TurnPlan::with_title_reviews_v2].
    TitleReviewsV2,
    /// Retain confident title reviews. Look for eligible matches using
    /// recurring cues when the title profile abstains.
    ReviewedCuesV1,
    /// Select messages by their own words, their neighbors and their
    /// conversation. [TurnPlan::with_conversations] chooses this when the
    /// index has its speaker cue turned off.
    ///
    /// [Brain::turn] also accepts it, as it does [Self::ConversationsV2].
    ConversationsV1,
    /// Also consider who said each message. The default for
    /// [TurnPlan::with_conversations].
    ///
    /// [Brain::turn] also accepts it, without an index from you. The brain
    /// keeps one index for each audience. It builds the index on the first
    /// such turn, then refreshes it at each turn's `now`, and drops it on
    /// [Brain::forget] and [Brain::vacuum]. It delivers up to 40 messages
    /// and 6,000 bytes, the budget at which this rule was confirmed on held
    /// out conversations. On notes that are not conversations it is
    /// unproven, and not the default. Notes saved without an episode ID
    /// within 30 minutes of each other share an episode, and count as
    /// one conversation here.
    ConversationsV2,
    /// [Self::ConversationsV1] with vectors from the caller's model. Use
    /// [TurnPlan::with_conversations] with an index from
    /// [Brain::conversation_index_with].
    ConversationsMeaningV1,
    /// [Self::ConversationsV2] with vectors from the caller's model. Use
    /// [TurnPlan::with_conversations] with an index from
    /// [Brain::conversation_index_with].
    ConversationsMeaningV2,
    /// [Self::ConversationsV1] with the date cue: a message saved on a day or
    /// in a month the question names counts for more. See
    /// [ConversationIndex::set_date_cue](crate::ConversationIndex::set_date_cue).
    /// [Brain::turn] accepts it. Unproven.
    ConversationsDatesV1,
    /// [Self::ConversationsV2] with the date cue. [Brain::turn] accepts it.
    /// Unproven: it was chosen on the same questions that measured it.
    ConversationsDatesV2,
    /// [Self::ConversationsMeaningV1] with the date cue. Unproven.
    ConversationsMeaningDatesV1,
    /// [Self::ConversationsMeaningV2] with the date cue. Unproven.
    ConversationsMeaningDatesV2,
    /// Multi-channel Reciprocal Rank Fusion combining Lexical/Dialogue recall
    /// with Spectrography v2 (asymmetric cognitive resonance), Temporal-Landmark
    /// Constellation Fingerprinting v2, Resonance-Gated ACR, Ambient Context,
    /// and Outcome Ledger vetoes. Use [TurnPlan::with_harmony].
    HarmonyV1,
    /// Opt-in [TurnPlan::with_situated_harmony]. Prior reported use for
    /// the live observations can contribute candidates before packing.
    SituatedHarmonyV1,
}

/// Messages a plain conversation turn may deliver.
const KEPT_MESSAGES: usize = 40;
/// Bytes a plain conversation turn may deliver.
const KEPT_BYTES: usize = 6_000;

/// Explicit delivery budget for conversation-policy turns (such as
/// [`TurnPolicyVersion::ConversationsV2`]).
///
/// Conversation presets cap at 40 messages and 6,000 bytes (the budget
/// confirmed on held-out conversations). Long notes or mixed note/chat
/// brains can opt into an explicit budget via [`Brain::turn_with_budget`]
/// or [`TurnPlan::with_budget`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnBudget {
    /// Maximum number of items delivered.
    pub max_items: usize,
    /// Maximum combined UTF-8 bytes (counting one newline per item), or
    /// `None` for no byte cap.
    pub max_bytes: Option<usize>,
}

impl TurnBudget {
    /// Construct a custom item and optional byte budget.
    pub const fn new(max_items: usize, max_bytes: Option<usize>) -> Self {
        Self {
            max_items,
            max_bytes,
        }
    }

    /// Confirmed held-out conversation budget: 40 messages, 6,000 bytes.
    pub const fn conversations() -> Self {
        Self {
            max_items: KEPT_MESSAGES,
            max_bytes: Some(KEPT_BYTES),
        }
    }

    /// Note/document budget: 40 items, uncapped bytes.
    pub const fn notes() -> Self {
        Self {
            max_items: KEPT_MESSAGES,
            max_bytes: None,
        }
    }
}

impl TurnPolicyVersion {
    /// Searches with the index the brain keeps. Only a plain turn, or a plan
    /// without a search of its own, does.
    pub(crate) fn uses_kept_conversations(&self) -> bool {
        matches!(
            self,
            TurnPolicyVersion::ConversationsV1
                | TurnPolicyVersion::ConversationsV2
                | TurnPolicyVersion::ConversationsDatesV1
                | TurnPolicyVersion::ConversationsDatesV2
        )
    }

    /// The policy [TurnPlan::with_conversations] names for an index.
    pub(crate) fn for_conversations(speaker: bool, meaning: bool, dates: bool) -> Self {
        match (speaker, meaning, dates) {
            (false, false, false) => TurnPolicyVersion::ConversationsV1,
            (true, false, false) => TurnPolicyVersion::ConversationsV2,
            (false, true, false) => TurnPolicyVersion::ConversationsMeaningV1,
            (true, true, false) => TurnPolicyVersion::ConversationsMeaningV2,
            (false, false, true) => TurnPolicyVersion::ConversationsDatesV1,
            (true, false, true) => TurnPolicyVersion::ConversationsDatesV2,
            (false, true, true) => TurnPolicyVersion::ConversationsMeaningDatesV1,
            (true, true, true) => TurnPolicyVersion::ConversationsMeaningDatesV2,
        }
    }

    /// Stable string form for receipts, logs, and published results.
    pub fn as_str(&self) -> &'static str {
        match self {
            TurnPolicyVersion::V1 => "v1",
            TurnPolicyVersion::V2Shaped => "v2-shaped",
            TurnPolicyVersion::ReviewedV1 => "reviewed-v1",
            TurnPolicyVersion::RoutedDocumentsV1 => "routed-documents-v1",
            TurnPolicyVersion::ResponsesV1 => "responses-v1",
            TurnPolicyVersion::RecurringCuesV1 => "recurring-cues-v1",
            TurnPolicyVersion::AssociationsV1 => "associations-v1",
            TurnPolicyVersion::TitleReviewsV1 => "title-reviews-v1",
            TurnPolicyVersion::TitleReviewsV2 => "title-reviews-v2",
            TurnPolicyVersion::ReviewedCuesV1 => "reviewed-cues-v1",
            TurnPolicyVersion::ConversationsV1 => "conversations-v1",
            TurnPolicyVersion::ConversationsV2 => "conversations-v2",
            TurnPolicyVersion::ConversationsMeaningV1 => "conversations-meaning-v1",
            TurnPolicyVersion::ConversationsMeaningV2 => "conversations-meaning-v2",
            TurnPolicyVersion::ConversationsDatesV1 => "conversations-dates-v1",
            TurnPolicyVersion::ConversationsDatesV2 => "conversations-dates-v2",
            TurnPolicyVersion::ConversationsMeaningDatesV1 => "conversations-meaning-dates-v1",
            TurnPolicyVersion::ConversationsMeaningDatesV2 => "conversations-meaning-dates-v2",
            TurnPolicyVersion::HarmonyV1 => "harmony-v1",
            TurnPolicyVersion::SituatedHarmonyV1 => "situated-harmony-v1",
        }
    }

    /// Cascade config for this policy, given the query.
    ///
    /// V1 ignores the query entirely. V2 classifies it and applies the
    /// per-shape profile from [`crate::policy`].
    fn retrieval_config(&self, query: Option<&str>) -> CascadePipelineConfig {
        match self {
            TurnPolicyVersion::V1
            | TurnPolicyVersion::ReviewedV1
            | TurnPolicyVersion::RoutedDocumentsV1
            | TurnPolicyVersion::ResponsesV1
            | TurnPolicyVersion::RecurringCuesV1
            | TurnPolicyVersion::AssociationsV1
            | TurnPolicyVersion::TitleReviewsV1
            | TurnPolicyVersion::TitleReviewsV2
            | TurnPolicyVersion::ReviewedCuesV1
            | TurnPolicyVersion::ConversationsV1
            | TurnPolicyVersion::ConversationsV2
            | TurnPolicyVersion::ConversationsMeaningV1
            | TurnPolicyVersion::ConversationsMeaningV2
            | TurnPolicyVersion::ConversationsDatesV1
            | TurnPolicyVersion::ConversationsDatesV2
            | TurnPolicyVersion::ConversationsMeaningDatesV1
            | TurnPolicyVersion::ConversationsMeaningDatesV2
            | TurnPolicyVersion::HarmonyV1
            | TurnPolicyVersion::SituatedHarmonyV1 => CascadePipelineConfig {
                // The whole point: no reinforcement, no event log, at read time.
                write_back: false,
                ..Default::default()
            },
            TurnPolicyVersion::V2Shaped => {
                let base = match query {
                    Some(q) => QuestionShape::classify(q).cascade_profile(),
                    // No query means no retrieval, so the profile is moot.
                    None => CascadePipelineConfig::default(),
                };
                CascadePipelineConfig {
                    write_back: false,
                    ..base
                }
            }
        }
    }

    /// Retrieval route for this policy, given the query. V1 always cascades.
    fn route(&self, query: Option<&str>) -> RetrievalRoute {
        match (self, query) {
            (
                TurnPolicyVersion::V1
                | TurnPolicyVersion::ReviewedV1
                | TurnPolicyVersion::RoutedDocumentsV1
                | TurnPolicyVersion::ResponsesV1
                | TurnPolicyVersion::RecurringCuesV1
                | TurnPolicyVersion::AssociationsV1
                | TurnPolicyVersion::TitleReviewsV1
                | TurnPolicyVersion::TitleReviewsV2
                | TurnPolicyVersion::ReviewedCuesV1
                | TurnPolicyVersion::ConversationsV1
                | TurnPolicyVersion::ConversationsV2
                | TurnPolicyVersion::ConversationsMeaningV1
                | TurnPolicyVersion::ConversationsMeaningV2
                | TurnPolicyVersion::ConversationsDatesV1
                | TurnPolicyVersion::ConversationsDatesV2
                | TurnPolicyVersion::ConversationsMeaningDatesV1
                | TurnPolicyVersion::ConversationsMeaningDatesV2
                | TurnPolicyVersion::HarmonyV1
                | TurnPolicyVersion::SituatedHarmonyV1,
                _,
            )
            | (_, None) => RetrievalRoute::Cascade,
            (TurnPolicyVersion::V2Shaped, Some(q)) => QuestionShape::classify(q).retrieval_route(),
        }
    }
}

/// What one agent turn asks of memory.
///
/// `query` and `observations` are distinct on purpose — see the module docs.
#[derive(Debug, Clone)]
pub struct TurnRequest<'a> {
    /// The recall query, if this turn retrieves. `None` runs recognition only.
    pub query: Option<&'a str>,
    /// Recognition stimuli: things the agent just *encountered* (user message,
    /// tool output, file content). Never inferred from `query`.
    pub observations: &'a [&'a str],
    /// Visibility boundary for both retrieval and observation recognition.
    pub visibility: Visibility,
    /// Ambient context (recent activity, focus wing, session id, `now`).
    pub context: RecognitionContext,
    /// Retrieval policy version.
    pub policy: TurnPolicyVersion,
}

impl<'a> TurnRequest<'a> {
    /// A recall-only turn with default policy and an empty ambient context.
    pub fn query(query: &'a str, visibility: Visibility) -> Self {
        Self {
            query: Some(query),
            observations: &[],
            visibility,
            context: RecognitionContext::empty(),
            policy: TurnPolicyVersion::default(),
        }
    }

    /// Attach recognition stimuli.
    pub fn with_observations(mut self, observations: &'a [&'a str]) -> Self {
        self.observations = observations;
        self
    }

    /// Attach an ambient context.
    pub fn with_context(mut self, context: RecognitionContext) -> Self {
        self.context = context;
        self
    }
}

/// One delivered hit, in the rank position the caller received it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveredHit {
    /// 0-based rank as delivered.
    pub rank: usize,
    /// Memory id.
    pub id: String,
    /// Memory key — the handle `reinforce` and outcome commits use.
    pub key: String,
}

/// Identifies exactly what a turn delivered, so a later outcome can be
/// attributed to it. Hold this between `turn` and `record_turn_outcome`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnReceipt {
    /// Identifies THIS turn occurrence. Unique per call, even when two turns
    /// deliver byte-identical results.
    ///
    /// Deliberately distinct from [`Self::delivery_digest`]: two identical
    /// deliveries are two separate real-world turns, and collapsing them would
    /// undercount exposure — the exact quantity the outcome ledger exists to
    /// measure. Use this to commit and to dedupe *retries*, not to dedupe
    /// repeat deliveries.
    pub id: String,
    /// Content-addressed digest of what was delivered — policy, query hash, and
    /// ordered member ids. Two turns returning the same thing share this, which
    /// is how repeat deliveries stay detectable.
    pub delivery_digest: String,
    /// Blake3 of the query text; `None` for recognition-only turns.
    pub query_hash: Option<String>,
    /// Session id carried from the request context, if any.
    pub session_id: Option<String>,
    /// Wing of the top hit, mirroring what retrieval-time logging recorded.
    pub wing: Option<String>,
    /// Everything delivered, in rank order.
    pub delivered: Vec<DeliveredHit>,
    /// Policy that produced this delivery.
    pub policy: TurnPolicyVersion,
}

impl TurnReceipt {
    /// Whether `key` was actually delivered by this turn. Outcome commits are
    /// rejected for keys that were not — an outcome about an undelivered
    /// memory is a caller bug, and silently accepting it would reintroduce
    /// unattributed reinforcement.
    pub fn delivered_key(&self, key: &str) -> bool {
        self.delivered.iter().any(|d| d.key == key)
    }
}

/// What the caller did with a delivered memory.
///
/// Only `Used` reinforces. `Wrong` and `Ignored` are recorded as *negative
/// evidence* and must never strengthen a memory or build an association —
/// that asymmetry is the correctness core of this contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryOutcome {
    /// The agent used this memory in its response.
    Used,
    /// The memory was retrieved and was actively misleading or incorrect.
    Wrong,
    /// Delivered but not used.
    Ignored,
}

impl MemoryOutcome {
    /// Whether this outcome earns reinforcement.
    pub fn reinforces(&self) -> bool {
        matches!(self, MemoryOutcome::Used)
    }
}

/// The result of a turn: what was delivered, plus the receipt to report on.
#[derive(Debug, Clone)]
pub struct TurnResult {
    /// Receipt naming the delivery. Pass to `record_turn_outcome`.
    pub receipt: TurnReceipt,
    /// Retrieved hits in rank order. Empty for recognition-only turns.
    pub hits: Vec<MemoryHit>,
    /// One verdict per entry in `observations`, positionally aligned.
    pub recognition: Vec<RecognitionResult>,
    /// Independent ordered evidence. Kept outside ranked hits and use credit.
    pub sequence: Option<crate::SequenceMatch>,
    /// One historical step between observed cues, separate from exact runs.
    pub completion: Option<crate::SequenceCompletion>,
    /// Companions repeatedly used with at least two distinct observed cues.
    pub connections: Vec<crate::Connection>,
    /// Previously useful companions of the last identified observation.
    pub used_together: Vec<crate::UsedTogether>,
}

/// Receipt for a committed outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutcomeReceipt {
    /// The turn this outcome was attributed to.
    pub turn_id: String,
    /// Keys credited in this scope (the `Used` set). A wider note keeps its
    /// shared score even when it receives scoped credit here.
    pub reinforced: Vec<String>,
    /// Keys recorded as delivered-but-not-reinforced (`Wrong` / `Ignored`).
    pub not_reinforced: Vec<String>,
}

/// Minimum `k` on the top-k FTS route.
///
/// Mirrors the floor the measured benchmark harness applies
/// (`spectral-bench-accuracy/src/retrieval.rs`, `max_results.max(40)`): a
/// smaller k cuts temporal evidence turns that only reach the top 40 after
/// re-ranking. Pinned here so the library's route agrees with the configuration
/// the published numbers were measured under, rather than coinciding by luck.
const TOPK_MIN_K: usize = 40;

/// Reinforcement applied to a memory the actor actually used.
///
/// Ten times the retrieval-time auto-reinforce nudge (0.01), because it is
/// paid out on roughly the fraction of hits that get used rather than on all
/// of them — the signal is far sparser and far better attributed.
const USED_REINFORCE_STRENGTH: f64 = 0.1;

impl Brain {
    /// Run one agent turn: read-only retrieval plus recognition over the
    /// turn's observations, returning a [`TurnReceipt`] for later attribution.
    ///
    /// Both hits and recognition evidence respect the requested visibility.
    /// With observations, an incomplete recognition index returns an error
    /// before delivery. Query-only turns do not check the index.
    /// Nothing is reinforced and no retrieval event is logged here. Call
    /// [`Brain::record_turn_outcome`] once the actor has finished to commit
    /// what was actually used. An uncommitted turn records delivery only.
    ///
    /// With [TurnPolicyVersion::ConversationsV2] it searches conversations
    /// with an index the brain keeps. That policy is opt-in.
    pub fn turn(&self, request: &TurnRequest<'_>) -> Result<TurnResult, Error> {
        self.deliver(request, None, None, false, false)
    }

    /// Like [`Self::turn`], applying an explicit [`TurnBudget`] on
    /// conversation-policy turns (e.g. [`TurnBudget::notes()`] for long notes
    /// without a 6,000-byte cap).
    pub fn turn_with_budget(
        &self,
        request: &TurnRequest<'_>,
        budget: TurnBudget,
    ) -> Result<TurnResult, Error> {
        self.deliver(request, None, Some(budget), false, false)
    }

    /// Like [Self::turn], but explicitly associate this delivery with an
    /// ordered observation fingerprint. Supply 2–16 independent observations
    /// and a nonblank session ID. This never records raw observation text.
    /// Only committed feedback can appear in [Self::situation_outcomes].
    pub fn turn_in_situation(&self, request: &TurnRequest<'_>) -> Result<TurnResult, Error> {
        let key = spectral_ingest::sqlite_store::encounter::SituationKey::for_session(
            request.observations,
            request.context.session_id.as_deref(),
        )
        .map_err(|e| Error::Schema(e.to_string()))?;
        self.deliver(request, Some(key), None, false, false)
    }

    /// Inspect previously reported outcomes for exactly these observations
    /// in order. Supply the current session ID to exclude it. Read-only.
    pub fn situation_outcomes(
        &self,
        observations: &[&str],
        visibility: Visibility,
        context: &RecognitionContext,
    ) -> Result<Vec<crate::SituationOutcome>, Error> {
        self.inner
            .situation_outcomes(observations, visibility, context)
    }

    /// Inspect previously reported outcomes for prior sessions matching the
    /// same normalized structural template (differing only in operational
    /// variables like row numbers, host indices, timestamps or IDs).
    /// Set `exclude_exact = true` to inspect only patterned matches that were
    /// not already returned by [`Self::situation_outcomes`].
    pub fn situation_outcomes_by_template(
        &self,
        observations: &[&str],
        visibility: Visibility,
        context: &RecognitionContext,
        exclude_exact: bool,
    ) -> Result<Vec<crate::SituationOutcome>, Error> {
        self.inner
            .situation_outcomes_by_template(observations, visibility, context, exclude_exact)
    }

    /// Remove associations with this exact ordered window across all scopes.
    /// Returns the number of unlinked delivery members. Stored memories and
    /// explicit feedback are unchanged. For the trusted local owner only.
    pub fn unlink_situation(&self, observations: &[&str]) -> Result<usize, Error> {
        self.inner.unlink_situation(observations)
    }

    /// Remove template-matched associations for this pattern across all scopes.
    pub fn unlink_situation_template(&self, observations: &[&str]) -> Result<usize, Error> {
        self.inner.unlink_situation_template(observations)
    }

    /// Inspect scoped, version-matched committed ledger outcomes for a set of
    /// memory keys at this clock, excluding the active session. Unreported
    /// exposures contribute nothing. Read-only.
    pub fn ledger_outcomes_for_keys(
        &self,
        keys: &[&str],
        visibility: Visibility,
        context: &RecognitionContext,
    ) -> Result<std::collections::HashMap<String, crate::LedgerOutcomeSummary>, Error> {
        self.inner
            .ledger_outcomes_for_keys(keys, visibility, context)
    }

    fn deliver(
        &self,
        request: &TurnRequest<'_>,
        situation: Option<spectral_ingest::sqlite_store::encounter::SituationKey>,
        budget: Option<TurnBudget>,
        event_dates: bool,
        isolate_notes: bool,
    ) -> Result<TurnResult, Error> {
        self.inner.settled(|| {
            // Even a plain turn can lose a candidate to an edit or a session
            // exclusion between selecting hits and recording the receipt.
            let revision = self.inner.evidence_revision()?;
            let hits = self.turn_candidates(request, budget, event_dates, isolate_notes)?;
            self.finish_turn(request, situation, hits, revision, None, None)
        })
    }

    fn turn_candidates(
        &self,
        request: &TurnRequest<'_>,
        budget: Option<TurnBudget>,
        event_dates: bool,
        isolate_notes: bool,
    ) -> Result<Vec<MemoryHit>, Error> {
        if request.policy.uses_kept_conversations() {
            let Some(query) = request.query else {
                return Ok(Vec::new());
            };
            let policy = request.policy;
            let (max_messages, max_bytes) = match budget {
                Some(b) => (b.max_items, b.max_bytes.unwrap_or(usize::MAX)),
                None => (KEPT_MESSAGES, KEPT_BYTES),
            };
            let found = self.inner.kept_conversation_hits(
                query,
                request.visibility,
                &request.context,
                spectral_graph::brain::ConversationCues {
                    speaker: matches!(
                        policy,
                        TurnPolicyVersion::ConversationsV2
                            | TurnPolicyVersion::ConversationsDatesV2
                    ),
                    dates: matches!(
                        policy,
                        TurnPolicyVersion::ConversationsDatesV1
                            | TurnPolicyVersion::ConversationsDatesV2
                    ),
                    event_dates,
                    isolate_notes,
                },
                max_messages,
                max_bytes,
            )?;
            return Ok(found.hits);
        }
        if matches!(
            request.policy,
            TurnPolicyVersion::ConversationsMeaningV1
                | TurnPolicyVersion::ConversationsMeaningV2
                | TurnPolicyVersion::ConversationsMeaningDatesV1
                | TurnPolicyVersion::ConversationsMeaningDatesV2
        ) {
            return Err(Error::Schema(
                "use prepare_turn().with_conversations() with an index from conversation_index_with() for meaning search".into(),
            ));
        }
        if request.policy == TurnPolicyVersion::ReviewedCuesV1 {
            return Err(Error::Schema(
                "use prepare_turn().with_reviewed_cues() for reviewed cue search".into(),
            ));
        }
        if request.policy == TurnPolicyVersion::TitleReviewsV2 {
            return Err(Error::Schema(
                "use prepare_turn().with_title_reviews_v2() for scaled title review".into(),
            ));
        }
        if request.policy == TurnPolicyVersion::TitleReviewsV1 {
            return Err(Error::Schema(
                "use prepare_turn().with_title_reviews() for title review".into(),
            ));
        }
        if request.policy == TurnPolicyVersion::AssociationsV1 {
            return Err(Error::Schema(
                "use prepare_turn().with_associated_documents() for associated delivery".into(),
            ));
        }
        if request.policy == TurnPolicyVersion::RecurringCuesV1 {
            return Err(Error::Schema(
                "use prepare_turn().with_recurring_cues() for recurring cue search".into(),
            ));
        }
        if request.policy == TurnPolicyVersion::ResponsesV1 {
            return Err(Error::Schema(
                "use prepare_turn().with_responses() for response delivery".into(),
            ));
        }
        if request.policy == TurnPolicyVersion::RoutedDocumentsV1 {
            return Err(Error::Schema(
                "use prepare_turn().with_routed_documents() for routed delivery".into(),
            ));
        }
        if request.policy == TurnPolicyVersion::ReviewedV1 {
            return Err(Error::Schema(
                "use prepare_turn().with_reviews() for reviewed delivery".into(),
            ));
        }
        if request.policy == TurnPolicyVersion::SituatedHarmonyV1 {
            return Err(Error::Schema(
                "use prepare_turn().with_situated_harmony() for situation recall".into(),
            ));
        }
        if request.policy == TurnPolicyVersion::HarmonyV1 {
            return Err(Error::Schema(
                "use prepare_turn().with_harmony() for unified Spectral Harmony delivery".into(),
            ));
        }
        let config = request.policy.retrieval_config(request.query);
        let route = request.policy.route(request.query);

        let hits = match request.query {
            Some(query) => match route {
                RetrievalRoute::Cascade => {
                    self.inner
                        .recall_cascade_scoped(
                            query,
                            &request.context,
                            &config,
                            request.visibility,
                        )?
                        .merged_hits
                }
                // Temporal shapes route off cascade: cascade measured ~-15pp on
                // temporal.
                //
                // `k` is floored at TOPK_MIN_K to match the measured harness
                // configuration, which applies the same floor deliberately — a
                // smaller k cuts temporal evidence turns that rank at FTS
                // positions 21–40 only after re-ranking. Without the floor this
                // path would agree with the harness only by coincidence at the
                // current profile values.
                RetrievalRoute::TopkFts | RetrievalRoute::Tact | RetrievalRoute::Graph => {
                    let topk = spectral_graph::brain::RecallTopKConfig {
                        k: config.k.max(TOPK_MIN_K),
                        now: Some(request.context.now),
                        ..Default::default()
                    };
                    self.inner.topk_candidates_in_context(
                        query,
                        &topk,
                        request.visibility,
                        &request.context,
                    )?
                }
                RetrievalRoute::Harmony => {
                    self.inner
                        .harmony_hits(
                            None,
                            query,
                            request.visibility,
                            &request.context,
                            &spectral_graph::brain::HarmonyConfig::full(),
                            config.k.max(TOPK_MIN_K),
                            200_000,
                        )?
                        .hits
                }
            },
            None => Vec::new(),
        };
        Ok(hits)
    }

    // Every retrieval route passes through this one recognition, receipt
    // and delivery path. Evidence outside hits never becomes a ledger member.
    fn finish_turn(
        &self,
        request: &TurnRequest<'_>,
        situation: Option<spectral_ingest::sqlite_store::encounter::SituationKey>,
        hits: Vec<MemoryHit>,
        revision: spectral_ingest::sqlite_store::encounter::EvidenceRevision,
        workflow: Option<&crate::WorkflowEvidence>,
        mut clock: Option<&mut TurnClock>,
    ) -> Result<TurnResult, Error> {
        if let Some(c) = clock.as_deref_mut() {
            c.lap(|t| &mut t.evidence);
        }
        // Recognition runs ONLY over observations — never over the query.
        let crate::Situation {
            recognition,
            sequence,
            completion,
            connections,
            used_together,
        } = self.inner.recognize_situation(
            request.observations,
            request.visibility,
            &request.context,
            3,
        )?;

        if let Some(c) = clock.as_deref_mut() {
            c.lap(|t| &mut t.recognition);
        }
        if let Some(evidence) = workflow {
            self.inner
                .verify_workflow(evidence, request.visibility, &request.context)?;
        }

        let delivered: Vec<DeliveredHit> = hits
            .iter()
            .enumerate()
            .map(|(rank, hit)| DeliveredHit {
                rank,
                id: hit.id.clone(),
                key: hit.key.clone(),
            })
            .collect();

        let query_hash = request.query.map(spectral_ingest::hash_query);

        // Content-addressed over everything that defines the delivery. Two
        // turns returning the same thing share this digest.
        let delivery_digest = spectral_ingest::hash_query(&format!(
            "{}\u{1}{}\u{1}{}",
            request.policy.as_str(),
            query_hash.as_deref().unwrap_or(""),
            delivered
                .iter()
                .map(|d| d.id.as_str())
                .collect::<Vec<_>>()
                .join(",")
        ));

        // Occurrence id: unique per call. Derived from the digest plus a
        // monotonic process-local counter and the wall clock, so two identical
        // deliveries are still two distinct ledger rows.
        static TURN_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = TURN_SEQ.fetch_add(1, Ordering::Relaxed);
        let delivered_at = chrono::Utc::now();
        let id = spectral_ingest::hash_query(&format!(
            "{delivery_digest}\u{1}{}\u{1}{seq}",
            delivered_at.timestamp_nanos_opt().unwrap_or_default(),
        ));

        let receipt = TurnReceipt {
            id,
            delivery_digest,
            query_hash,
            session_id: request.context.session_id.clone(),
            wing: hits.first().and_then(|h| h.wing.clone()),
            delivered,
            policy: request.policy,
        };

        // Persist the delivery so exposure survives the call. Without this,
        // `Wrong`/`Ignored`/never-adjudicated members exist only in memory and
        // "delivered repeatedly and never used" is unanswerable.
        let delivery = spectral_ingest::TurnDelivery {
            occurrence_id: receipt.id.clone(),
            delivery_digest: receipt.delivery_digest.clone(),
            query_hash: receipt.query_hash.clone(),
            session_id: receipt.session_id.clone(),
            policy: receipt.policy.as_str().to_string(),
            delivered_at: delivered_at.to_rfc3339(),
            visibility: request.visibility,
            members: receipt
                .delivered
                .iter()
                .zip(&hits)
                .map(|(d, hit)| {
                    (
                        d.rank,
                        d.id.clone(),
                        d.key.clone(),
                        spectral_ingest::hash_query(&hit.content),
                    )
                })
                .collect(),
        };
        if let Some(c) = clock.as_deref_mut() {
            c.lap(|t| &mut t.receipt);
        }
        self.inner
            .record_checked_delivery(&delivery, situation, revision)?;
        if let Some(c) = clock {
            c.lap(|t| &mut t.ledger);
        }

        Ok(TurnResult {
            receipt,
            hits,
            recognition,
            sequence,
            completion,
            connections,
            used_together,
        })
    }

    /// Commit what the actor did with a turn's hits.
    ///
    /// Credits exactly the [`MemoryOutcome::Used`] keys and logs one scoped
    /// retrieval event for that set. A note's shared score increases only if
    /// every reader of the note may see that report.
    ///
    /// Repeating the same feedback is safe. A conflicting replay, duplicate
    /// key or unknown occurrence is rejected. If a first commit marks a
    /// changed or unversioned delivery as used, the whole commit rolls back.
    /// Returns [`Error::Schema`] if an outcome names a key this turn did not
    /// deliver: an unattributable outcome is a caller bug, and accepting it
    /// would reopen exactly the unearned-credit path this contract closes.
    pub fn record_turn_outcome(
        &self,
        receipt: &TurnReceipt,
        outcomes: &[(&str, MemoryOutcome)],
    ) -> Result<OutcomeReceipt, Error> {
        for (key, _) in outcomes {
            if !receipt.delivered_key(key) {
                return Err(Error::Schema(format!(
                    "outcome for key {key:?} which turn {} did not deliver",
                    receipt.id
                )));
            }
        }

        let mut reinforced = Vec::new();
        let mut not_reinforced = Vec::new();
        let mut ledger = Vec::with_capacity(outcomes.len());
        for (key, outcome) in outcomes {
            ledger.push((
                (*key).to_string(),
                match outcome {
                    MemoryOutcome::Used => spectral_ingest::LedgerOutcome::Used,
                    MemoryOutcome::Wrong => spectral_ingest::LedgerOutcome::Wrong,
                    MemoryOutcome::Ignored => spectral_ingest::LedgerOutcome::Ignored,
                },
            ));
            if outcome.reinforces() {
                reinforced.push((*key).to_string());
            } else {
                not_reinforced.push((*key).to_string());
            }
        }

        // Ledger write, used-set event and reinforcement of `Used`, in ONE transaction and
        // idempotent on the occurrence id. Replaying a commit is a no-op, so a
        // retrying caller cannot double-count reinforcement — the defect the
        // previous best-effort path explicitly admitted to.
        self.inner
            .commit_turn_outcomes(&receipt.id, &ledger, USED_REINFORCE_STRENGTH)?;

        Ok(OutcomeReceipt {
            turn_id: receipt.id.clone(),
            reinforced,
            not_reinforced,
        })
    }
}

impl Brain {
    /// Aggregated delivery-and-use evidence per memory, most-delivered first.
    ///
    /// Answers the question the flat retrieval-event log structurally cannot:
    /// *which memories are delivered repeatedly and never used?* Exposure,
    /// use, rejection, and never-adjudicated are all distinguishable here.
    ///
    /// This is deliberately **evidence, not policy**. A memory can go unused
    /// because it ranked 40th, because the same fact appeared elsewhere in the
    /// context, or because the actor failed — so repeated non-use is partly a
    /// property of the retriever. Wiring this to automatic decay or forgetting
    /// would let the write path erase evidence of a read-path defect, and must
    /// not be done without separate validation.
    pub fn memory_outcome_evidence(
        &self,
        limit: usize,
    ) -> Result<Vec<spectral_ingest::MemoryOutcomeEvidence>, Error> {
        self.inner.memory_outcome_evidence(limit)
    }

    /// Defer the turn-delivery ledger write off the read path. Default off.
    ///
    /// When on, [`turn`](Self::turn) returns without waiting for the delivery
    /// transaction; [`record_turn_outcome`](Self::record_turn_outcome) awaits
    /// its own turn's pending write before committing, so an outcome can never
    /// land ahead of (or without) its delivery. The trade: a process crash
    /// before the spawned write lands loses that turn's exposure row — never an
    /// adjudicated outcome. Callers needing every exposure durable before the
    /// next action leave this off.
    /// Prereg: `docs/internal/deferred-delivery-prereg-2026-08-04.md`.
    pub fn set_async_turn_delivery(&mut self, on: bool) {
        self.inner.set_async_turn_delivery(on);
    }

    /// Await all in-flight deferred delivery writes (see
    /// [`set_async_turn_delivery`](Self::set_async_turn_delivery)). Call before
    /// shutdown; a no-op when the mode is off.
    pub fn flush_turn_deliveries(&self) -> Result<(), Error> {
        self.inner.flush_turn_deliveries()
    }

    /// Void a turn that aborted before adjudication — cancelled reply, voice
    /// early-exit, park-and-never-resume, crash mid-turn. Wire this into the
    /// error/cancel/Drop paths that abandon a receipt.
    ///
    /// Semantics: the turn's rows are KEPT for audit but excluded from
    /// [`memory_outcome_evidence`](Self::memory_outcome_evidence) — an
    /// aborted turn is neither exposure evidence nor non-use evidence, and
    /// committing all-`Ignored` for one would fabricate false negatives
    /// (dispatch 2026-08-06n, the case this verb exists for). A committed
    /// turn refuses to void and a voided turn refuses to commit — evidence,
    /// once adjudicated or retracted, stays that way. Idempotent: re-voiding
    /// returns `Ok(false)`.
    pub fn void_turn(&self, receipt: &TurnReceipt) -> Result<bool, Error> {
        self.inner.void_turn(&receipt.id)
    }

    /// [`void_turn`](Self::void_turn) for `Drop` guards: enqueues and returns.
    ///
    /// **Never blocks, never fails, never panics.** Returns `()` rather than
    /// `Result` deliberately — a fallible enqueue invites error handling at
    /// `Drop` time, and a panic while unwinding aborts the process under
    /// `panic = "abort"`. Failures surface at the drain instead.
    ///
    /// The work happens in [`drain_pending_voids`](Self::drain_pending_voids),
    /// which [`flush_turn_deliveries`](Self::flush_turn_deliveries) also
    /// calls. Drain from your own task if you want voids adjudicated promptly
    /// rather than at shutdown. Idempotent and order-independent.
    pub fn void_turn_deferred(&self, receipt: &TurnReceipt) {
        self.inner.void_turn_deferred(&receipt.id);
    }

    /// Adjudicate every enqueued void. Returns how many were newly voided and
    /// any per-item errors (one bad id cannot strand the queue).
    pub fn drain_pending_voids(&self) -> (usize, Vec<Error>) {
        self.inner.drain_pending_voids()
    }
}
