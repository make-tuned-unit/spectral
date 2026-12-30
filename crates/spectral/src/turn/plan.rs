//! One read path for an agent that wants to inspect the evidence before
//! reporting use. Expensive history and reviewed search are opt-in.
use super::associations::{self, AssociationModel, AssociationTrace};
use super::conflicts::{detect_hit_conflicts_at, HitConflict};
use super::passages::{PassageModel, PassagePacking};
use super::recurring::{self, CueIndex, RecurringTrace, Secondary};
use super::responses::{self, ResponseRank};
use super::title_reviews::{PreparedReviews, ReviewMode, TitleReviewTrace};
use super::{
    Brain, Error, ReplyRanking, TurnBudget, TurnPolicyVersion, TurnReceipt, TurnRequest, TurnResult,
};
use crate::{
    CalendarMode, CitedContext, EpisodeComparison, EpisodeIndex, LedgerOutcomeSummary,
    RenderOptions, ReviewJudgment, SituationOutcome, SituationVerdict, SourceRank, SourceReview,
};
use spectral_ingest::sqlite_store::encounter::{DocumentSearch, ReviewedSearch};
use std::collections::HashMap;
use std::sync::Arc;

/// Auditable record of how durable ledger and situation outcomes adjusted
/// one delivered hit's rank when [`TurnPlan::with_ledger_outcomes`] is enabled.
#[derive(Debug, Clone, PartialEq)]
pub struct OutcomeAdjustment {
    pub key: String,
    /// 0-based rank before outcome reranking. For a newly admitted Harmony
    /// hit use the delivered length as a sentinel and see `pre_ledger_rank`.
    pub original_rank: usize,
    /// 0-based rank after outcome reranking.
    pub final_rank: usize,
    pub used_sessions: usize,
    pub wrong_sessions: usize,
    pub mixed_sessions: usize,
    pub ignored_sessions: usize,
    /// Situation-level verdict if this key also appeared in `prior_outcomes`
    /// (exact) or `similar_outcomes` (template).
    pub situation: Option<SituationVerdict>,
    /// Multiplier applied to this hit's base rank score.
    pub multiplier: f64,
    /// True when any prior `Wrong`, `Rejected`, or `Contested` outcome vetoed
    /// positive boosts and demoted this hit. This audit covers delivered hits.
    pub flagged_dispute: bool,
}

/// Configure one delivery. Construct with [Brain::prepare_turn].
#[must_use = "call deliver to run this turn"]
pub struct TurnPlan<'a> {
    brain: &'a Brain,
    request: TurnRequest<'a>,
    documents: Option<DocumentSearch<'a>>,
    conversations: Option<(&'a crate::ConversationIndex, usize, usize)>,
    harmony: Option<(
        Option<&'a crate::ConversationIndex>,
        crate::HarmonyConfig,
        usize,
        usize,
    )>,
    associations: Option<&'a AssociationModel>,
    prepared_reviews: Option<&'a PreparedReviews<'a>>,
    cue_index: Option<&'a CueIndex<'a>>,
    history: bool,
    pattern_history: bool,
    workflow: Option<crate::WorkflowEvidence>,
    routine: Option<Result<crate::RoutineEvidence, Error>>,
    graph: bool,
    dialogue: Option<(usize, usize)>,
    replies: Option<ReplyRanking>,
    passages: Option<(&'a PassageModel, PassagePacking)>,
    budget: Option<TurnBudget>,
    event_date_cue: bool,
    isolate_notes: bool,
    conflict_check: bool,
    ledger_outcomes: bool,
    structural_analogies_limit: usize,
}

/// One actual delivery plus separate evidence. Only `turn.hits` are
/// attributable through `turn.receipt`. Keep this snapshot at the clearance
/// of the request. Rebuild it on changes to data or permissions.
pub struct EvidenceTurn {
    pub turn: TurnResult,
    /// The union of direct and reviewed shortlists before matching titles.
    /// With title reviews v2, scores and ranks include scaled review support.
    /// Reviewed cue search also retains deeper delivered sources by key.
    /// Ranks start at one. Only the receipt identifies delivered sources.
    pub ranks: Vec<SourceRank>,
    /// True only if the supplied index matched every current, visible row.
    pub reused_document_index: bool,
    /// True only if prepared review evidence supplied the final ranking.
    pub reused_reviews: bool,
    /// The direct scorer chosen by query routing, if enabled.
    pub routed_ranking: Option<crate::DocumentRanking>,
    /// Explanations for the delivered response prefix, empty on Passage routes.
    pub response_ranks: Vec<ResponseRank>,
    /// Terms used by a second lookup and the provenance of each delivered hit.
    pub association: Option<AssociationTrace>,
    /// Local cue votes and source positions if the recurring search ran.
    pub recurring: Option<RecurringTrace>,
    /// Exact source texts whose recognition keys came from the supplied cue
    /// index. Eligibility and vote weights are always computed for this turn.
    pub indexed_cue_sources: usize,
    /// Why each hit was selected by conversation search, in delivery order.
    pub conversation: Vec<crate::ConversationMatch>,
    /// True only if the supplied conversation index described every record
    /// visible at this turn's clock. Otherwise the turn built a fresh one.
    pub reused_conversation_index: bool,
    /// Per-hit multi-channel attribution when [`TurnPlan::with_harmony`] ran.
    pub harmony: Vec<crate::HarmonyMatch>,
    /// Query-level instrumentation for [`TurnPlan::with_harmony`].
    pub harmony_telemetry: Option<crate::HarmonyTelemetry>,
    /// Adjustments to the reviewed prefix. No extra lookup or observation.
    pub title_review: Option<TitleReviewTrace>,
    /// Previous explicit reports for exactly these observations.
    pub prior_outcomes: Vec<SituationOutcome>,
    /// Previous explicit reports from sessions matching the same normalized
    /// structural template (excluding byte-exact reports already in
    /// `prior_outcomes`). Kept separate so patterned precedents never
    /// masquerade as exact matches.
    pub similar_outcomes: Vec<SituationOutcome>,
    /// Optional graph evidence. Edges never become observations or hits.
    pub graph: Option<crate::RecallResult>,
    /// Bounded, visible conversation records anchored to this shortlist.
    /// Neighbors are context only and cannot receive use credit.
    pub dialogue: Vec<crate::DialogueTurn>,
    /// Non-destructive contradictions and cross-session supersessions flagged
    /// across delivered `turn.hits` when [`TurnPlan::with_conflict_check`] is
    /// enabled. Never suppresses or alters delivered hits.
    pub hit_conflicts: Vec<HitConflict>,
    /// Observation times used by conflict checking and evidence rendering.
    /// The signed creation time on the hit is unchanged.
    pub(super) observed: HashMap<String, String>,
    /// Auditable rank adjustments and dispute flags applied from durable
    /// committed outcomes when [`TurnPlan::with_ledger_outcomes`] is enabled.
    pub outcome_adjustments: Vec<OutcomeAdjustment>,
    /// Cross-domain structurally analogous prior experiences matched against
    /// the latest live observation when [`TurnPlan::with_structural_analogies`]
    /// is enabled (inspect-only, never enters receipted hits).
    pub analogies: Vec<crate::StructuralAnalogy>,
    /// Frozen inspect-only action evidence. A requested comparison can have
    /// no match. Inspect it with [Self::workflow].
    pub workflow: Option<crate::WorkflowEvidence>,
    /// A frozen independent stream. Inspect its tentative position and exact
    /// replay separately. Neither contributes to the receipt.
    pub routine: Option<crate::RoutineEvidence>,
    // Public reports can be moved or replaced by callers. When combining
    // evidence, use only the snapshots verified together at delivery.
    pub(super) verified_workflow: Option<Box<crate::WorkflowEvidence>>,
    pub(super) verified_routine: Option<Box<crate::RoutineEvidence>>,
    pub(super) history: Option<EpisodeEvidence>,
}

/// Prior episodes for one fixed set of observations. A selective snapshot
/// cannot answer questions about other cues. Inspect it at the original
/// clearance and request a fresh one if the clock, data or session changes.
pub struct EpisodeEvidence {
    index: Arc<EpisodeIndex>,
    // Pin the verified closed runs even when exact history needs a
    // separate prefix lookup. A caller can move the public routine report.
    pub(super) closed: Option<Arc<EpisodeIndex>>,
    observations: Vec<String>,
    includes_patterns: bool,
}

enum EpisodeRead<'a> {
    Inspect,
    Turn {
        patterns: bool,
        verified: Option<&'a crate::RoutineEvidence>,
    },
}

impl EpisodeEvidence {
    fn load(
        brain: &Brain,
        steps: &[&str],
        visibility: crate::Visibility,
        ctx: &crate::RecognitionContext,
        source: EpisodeRead<'_>,
    ) -> Result<Self, Error> {
        if !(1..=16).contains(&steps.len()) || steps.iter().any(|s| s.trim().is_empty()) {
            return Err(Error::Schema(
                "episode inspection requires 1–16 nonblank observations".into(),
            ));
        }
        let cue = steps[steps.len() - 1];
        let (index, includes_patterns, closed) = match source {
            EpisodeRead::Inspect => (
                Arc::new(brain.inner.episodes_for_pattern(visibility, ctx, cue)?),
                true,
                None,
            ),
            EpisodeRead::Turn { patterns, verified } => {
                // Reuse the records, never the tracker’s live cues or lock.
                // A singleton or open run can change the denominator.
                let index = match verified.and_then(|r| r.index_for_turn(cue)) {
                    Some(index) => index,
                    None => Arc::new(
                        brain
                            .inner
                            .episode_prefixes(visibility, ctx, cue, patterns)?,
                    ),
                };
                (
                    index,
                    patterns,
                    verified.map(crate::RoutineEvidence::closed_index),
                )
            }
        };
        Ok(Self {
            index,
            closed,
            observations: steps.iter().map(|s| (*s).to_owned()).collect(),
            includes_patterns,
        })
    }

    pub(super) fn with_cues<'a, T>(
        &'a self,
        inspect: impl FnOnce(&'a EpisodeIndex, &[&str]) -> T,
    ) -> T {
        let mut cues = [""; 16];
        for (cue, text) in cues.iter_mut().zip(&self.observations) {
            *cue = text.as_str();
        }
        inspect(&self.index, &cues[..self.observations.len()])
    }

    /// Byte-identical continuations for the original observations.
    pub fn exact(&self) -> Option<EpisodeComparison<'_>> {
        self.with_cues(|index, steps| index.compare(steps))
    }

    /// All placements of the original observations, allowing up to
    /// sixteen intervening records from the prior episode. Does not
    /// consume reconstructed records or grant them feedback credit.
    pub fn replay(&self, max_skipped: usize) -> Option<crate::EpisodeReplay<'_>> {
        self.with_cues(|index, steps| index.replay(steps, max_skipped))
    }

    /// Test whether the final observation has one possible location.
    /// An ambiguous result shows two real alternatives. Use [Self::replay]
    /// to compare every placement, count episodes and check the next step.
    pub fn replay_location(&self, max_skipped: usize) -> Option<crate::ReplayLocation<'_>> {
        self.with_cues(|index, steps| index.replay_location(steps, max_skipped))
    }

    /// Inspect all structurally compatible placements, including gaps.
    /// An exact-only snapshot cannot rule out other matching histories.
    pub fn replay_patterns(
        &self,
        max_skipped: usize,
        rule: crate::ParameterRule,
    ) -> Option<crate::PatternReplay<'_>> {
        if !self.includes_patterns {
            return None;
        }
        self.with_cues(|index, steps| index.replay_patterns(steps, max_skipped, rule))
    }

    /// Structurally aligned continuations with each historical parameter
    /// change. This can include exact episodes. Never sum the two counts.
    pub fn patterns(&self) -> Option<crate::PatternEpisodeComparison<'_>> {
        if !self.includes_patterns {
            return None;
        }
        self.with_cues(|index, steps| index.compare_patterns(steps))
    }
}

impl EvidenceTurn {
    /// Inspect recorded branches for the observed workflow at plan creation.
    /// This never calls a model, creates an observation or issues a receipt.
    pub fn workflow(&self) -> Option<crate::WorkflowComparison<'_>> {
        self.verified_workflow.as_deref()?.compare()
    }

    /// Check whether earlier runs returned to a previous action after the
    /// same intervening actions. Uses the verified workflow snapshot only.
    /// See [crate::WorkflowCursor::return_path] for matching and scope.
    pub fn workflow_return(&self, action: &str) -> Option<crate::WorkflowReturn<'_>> {
        self.verified_workflow.as_deref()?.return_path(action)
    }

    /// Inspect earlier workflow decisions immediately preceded by this
    /// turn's entire observation window. Requires history and a matching
    /// workflow state. An empty subset is distinct from missing evidence.
    /// See [crate::WorkflowComparison::replay] for gap and vote rules.
    pub fn workflow_replay(&self, max_skipped: usize) -> Option<crate::WorkflowReplay<'_>> {
        let history = self.history.as_ref()?;
        if max_skipped > 16 || history.observations.len() < 2 {
            return None;
        }
        let workflow = self.workflow()?;
        history.with_cues(|_, steps| workflow.replay(steps, max_skipped))
    }

    /// Compare historical continuations using only the original observations.
    /// Both a missing match and history being disabled return None.
    pub fn episodes(&self) -> Option<EpisodeComparison<'_>> {
        self.history.as_ref()?.exact()
    }

    /// Inspect the observed sequence across internal gaps in earlier runs.
    /// Uses the same history snapshot as [Self::episodes]. Requires
    /// [TurnPlan::with_history] or [TurnPlan::with_pattern_history].
    pub fn replay(&self, max_skipped: usize) -> Option<crate::EpisodeReplay<'_>> {
        self.history.as_ref()?.replay(max_skipped)
    }

    /// Check location uniqueness within the same frozen episode evidence
    /// as [Self::replay]. Requires history to have been requested.
    pub fn replay_location(&self, max_skipped: usize) -> Option<crate::ReplayLocation<'_>> {
        self.history.as_ref()?.replay_location(max_skipped)
    }

    /// Compare historical continuations by normalized structural template,
    /// exposing concrete parameter diffs for every non-exact matched step.
    /// Requires [TurnPlan::with_pattern_history]. An exact-only snapshot
    /// omits other variants and cannot establish a structural majority.
    pub fn pattern_episodes(&self) -> Option<crate::PatternEpisodeComparison<'_>> {
        self.history.as_ref()?.patterns()
    }

    /// Compare all placements of the original observations by template.
    /// Requires [TurnPlan::with_pattern_history]. Inspect the differences
    /// before applying a stored action in a new situation.
    pub fn replay_patterns(
        &self,
        max_skipped: usize,
        rule: crate::ParameterRule,
    ) -> Option<crate::PatternReplay<'_>> {
        self.history.as_ref()?.replay_patterns(max_skipped, rule)
    }

    /// Render the complete turn snapshot into a structured, auditable evidence
    /// pack with clearly separated receipt-attributable sources, conflicts,
    /// prior outcomes, episode precedents, associative connections, and graph
    /// facts. Pure read-only formatting.
    pub fn render_evidence_pack(&self, options: &RenderOptions<'_>) -> String {
        super::evidence_pack::render(self, options, None)
    }

    /// Render the evidence pack with exact placement of all turn inputs and,
    /// when available, [Self::workflow_replay]. On an exact miss, inspect
    /// possible fragments in the verified routine catalogue separately.
    /// Requires history, at least two observations and a gap budget of 0–16.
    /// The first fragment lookup may build a shared word index in memory.
    /// Nothing here changes delivery, ranking, or feedback eligibility.
    pub fn render_handoff(
        &self,
        options: &RenderOptions<'_>,
        max_skipped: usize,
    ) -> Option<String> {
        if self.history.as_ref()?.observations.len() < 2 || max_skipped > 16 {
            return None;
        }
        Some(super::evidence_pack::render(
            self,
            options,
            Some(max_skipped),
        ))
    }
}

impl TurnResult {
    /// Render the exact delivered order with source keys. No additional
    /// retrieval, recognition, writes or automatic reinforcement.
    pub fn context_block(&self, options: &RenderOptions<'_>) -> String {
        crate::render::flat(&self.hits, options).join("\n")
    }
}

impl Brain {
    /// Compare 1–16 independent observations in chronological order without
    /// retrieval, delivery, feedback or reinforcement. Supply the current
    /// session to exclude its own records. Both comparisons use one snapshot.
    /// Use [Brain::episode_index] to compare many different windows at once.
    pub fn inspect_episodes(
        &self,
        observations: &[&str],
        visibility: crate::Visibility,
        context: &crate::RecognitionContext,
    ) -> Result<EpisodeEvidence, Error> {
        EpisodeEvidence::load(
            self,
            observations,
            visibility,
            context,
            EpisodeRead::Inspect,
        )
    }

    /// Start from the same request and policies as [Brain::turn].
    /// Planning has no side effects. Only [TurnPlan::deliver] records a turn.
    pub fn prepare_turn<'a>(&'a self, request: &TurnRequest<'a>) -> TurnPlan<'a> {
        TurnPlan {
            brain: self,
            request: request.clone(),
            documents: None,
            conversations: None,
            harmony: None,
            associations: None,
            prepared_reviews: None,
            cue_index: None,
            history: false,
            pattern_history: false,
            workflow: None,
            routine: None,
            graph: false,
            dialogue: None,
            replies: None,
            passages: None,
            budget: None,
            event_date_cue: false,
            isolate_notes: false,
            conflict_check: false,
            ledger_outcomes: false,
            structural_analogies_limit: 0,
        }
    }

    /// Make an explicit review for reuse in [TurnPlan::with_reviews]. The
    /// original query must match the durable receipt. The ledger validates
    /// membership, version and scope even if the caller edited a receipt.
    /// This returns caller-owned data and never commits a use or reinforcement.
    pub fn review_turn(
        &self,
        receipt: &TurnReceipt,
        original_query: &str,
        visibility: crate::Visibility,
        judgments: &[(&str, ReviewJudgment)],
    ) -> Result<SourceReview, Error> {
        self.inner
            .review_delivery(&receipt.id, original_query, visibility, judgments)
    }
}

impl<'a> TurnPlan<'a> {
    /// Add the visible two-hop graph for the explicit query at this clock.
    /// A recognition-only turn performs no graph lookup.
    pub fn with_graph(mut self) -> Self {
        self.graph = true;
        self
    }

    /// Surface up to `limit` cross-domain structurally analogous prior
    /// experiences for the latest live observation via symmetric Spectrography
    /// v3. Strictly scoped by visibility and clock; inspect-only (non-receipt).
    pub fn with_structural_analogies(mut self, limit: usize) -> Self {
        self.structural_analogies_limit = limit;
        self
    }

    /// Inspect direct hits and their neighboring turns without a second
    /// search. Both budgets apply. Count one newline plus UTF-8 content.
    pub fn with_dialogue(mut self, max_turns: usize, max_bytes: usize) -> Self {
        self.dialogue = Some((max_turns, max_bytes));
        self
    }

    /// Reorder a short excerpt before numbering it. For a nonempty query,
    /// consider up to 40 Dialogue records (or the requested count if larger)
    /// within the original byte limit. This can cost more than stopping at
    /// the first few messages. Does nothing without a dialogue request.
    /// Direct hits and the feedback receipt keep their original order.
    pub fn with_reply_ranking(mut self, ranking: ReplyRanking) -> Self {
        self.passages = None;
        self.replies = Some(ranking);
        self
    }

    /// Compare short passages around the same scoped hits. Only the
    /// selected originals enter the numbered delivery. Both the turn
    /// and byte limits apply. The last dialogue ranking selector wins.
    pub fn with_passages(mut self, model: &'a PassageModel, packing: PassagePacking) -> Self {
        self.replies = None;
        self.passages = Some((model, packing));
        self
    }

    /// Deliver once and number the selected dialogue in its final order.
    /// Uses [Self::with_dialogue] with these budgets, replacing any earlier
    /// dialogue limits. Dates and annotation text are outside the byte budget.
    ///
    /// This is a scoped snapshot, including context-only neighbors. Rebuild
    /// on changes to records or permissions. Use [CitedContext::feedback_key]
    /// to distinguish direct selections before reporting verified use.
    pub fn deliver_cited_dialogue(
        self,
        max_turns: usize,
        max_bytes: usize,
        mode: CalendarMode,
    ) -> Result<(EvidenceTurn, CitedContext), Error> {
        let evidence = self.with_dialogue(max_turns, max_bytes).deliver()?;
        let context = CitedContext::from_turns(evidence.dialogue.clone(), mode);
        Ok((evidence, context))
    }

    /// Use live, scoped document search instead of the request's cascade
    /// policy. Pass an empty slice for the direct Passage ranking.
    pub fn with_reviews(self, reviews: &'a [SourceReview], limit: usize) -> Self {
        self.reviewed_search(ReviewedSearch {
            reviews,
            limit,
            index: None,
        })
    }

    /// Same ranking and receipt as [Self::with_reviews]. Reuse the caller's
    /// document index only after checking scope, ordered keys and every
    /// source revision. On a mismatch, the turn updates a copy of the index
    /// from the current rows and leaves the caller's unchanged.
    pub fn with_reviewed_index(
        self,
        index: &'a crate::DocumentIndex,
        reviews: &'a [SourceReview],
        limit: usize,
    ) -> Self {
        self.reviewed_search(ReviewedSearch {
            reviews,
            limit,
            index: Some(index),
        })
    }

    fn reviewed_search(mut self, search: ReviewedSearch<'a>) -> Self {
        self.associations = None;
        self.prepared_reviews = None;
        self.conversations = None;
        self.harmony = None;
        self.documents = Some(search.into());
        self.request.policy = TurnPolicyVersion::ReviewedV1;
        self
    }

    /// Choose Passage or TF-IDF from the query alone. This selects a direct
    /// search instead of cascade or review bonuses. The last search selector
    /// wins. History, recognition, graph and dialogue are still available.
    pub fn with_routed_documents(mut self, index: &'a crate::DocumentIndex, limit: usize) -> Self {
        self.associations = None;
        self.prepared_reviews = None;
        self.conversations = None;
        self.harmony = None;
        self.documents = Some(DocumentSearch::Routed { index, limit });
        self.request.policy = TurnPolicyVersion::RoutedDocumentsV1;
        self
    }

    /// Deliver messages chosen by their own words, who said them, the messages
    /// around them and the conversation they belong to. Both budgets apply. Each message
    /// costs its UTF-8 length plus one byte.
    ///
    /// Every selected message is a hit on the receipt, so it can be cited,
    /// dated and credited. This replaces any earlier search selector.
    /// History, recognition and graph evidence are still available. A
    /// separate dialogue request is rarely useful here, because neighbors
    /// already compete for the same budget.
    pub fn with_conversations(
        mut self,
        index: &'a crate::ConversationIndex,
        max_messages: usize,
        max_bytes: usize,
    ) -> Self {
        self.associations = None;
        self.prepared_reviews = None;
        self.documents = None;
        self.harmony = None;
        self.conversations = Some((index, max_messages, max_bytes));
        self.request.policy = TurnPolicyVersion::for_conversations(
            index.has_speaker_cue(),
            index.has_embedder(),
            index.has_date_cue() || index.has_event_date_cue(),
        );
        self
    }

    /// Unified Spectral Harmony search over a supplied [`crate::ConversationIndex`],
    /// fusing Lexical/Dialogue recall with Spectrography v2 (asymmetric cognitive
    /// resonance), Temporal-Landmark Constellation Fingerprinting v2, Resonance-Gated
    /// ACR, Ambient Context, and Outcome Ledger vetoes via Reciprocal Rank Fusion,
    /// with full per-layer telemetry in [`EvidenceTurn::harmony`] and
    /// [`EvidenceTurn::harmony_telemetry`].
    pub fn with_harmony(
        mut self,
        index: &'a crate::ConversationIndex,
        config: crate::HarmonyConfig,
        max_messages: usize,
        max_bytes: usize,
    ) -> Self {
        self.associations = None;
        self.prepared_reviews = None;
        self.documents = None;
        self.conversations = None;
        self.harmony = Some((Some(index), config, max_messages, max_bytes));
        self.request.policy = TurnPolicyVersion::HarmonyV1;
        self
    }

    /// Like [`Self::with_harmony`], using the brain's kept conversation index
    /// for the request audience.
    pub fn with_harmony_kept(
        mut self,
        config: crate::HarmonyConfig,
        max_messages: usize,
        max_bytes: usize,
    ) -> Self {
        self.associations = None;
        self.prepared_reviews = None;
        self.documents = None;
        self.conversations = None;
        self.harmony = Some((None, config, max_messages, max_bytes));
        self.request.policy = TurnPolicyVersion::HarmonyV1;
        self
    }

    /// Let previous explicit use under these observations contribute a
    /// current, visible source *before* Harmony packs the delivery. Supply an
    /// index or pass None for the brain's kept index. Requires a session ID
    /// and 2–16 ordered observations with at least two distinct values.
    ///
    /// One exact use is evidence. A structural match needs two independent
    /// sessions and cannot override an exact report. A rejection or dispute
    /// vetoes promotion. Includes pattern history, conflict inspection, and
    /// linkage for subsequent explicit feedback. Neither retrieved text nor
    /// episode continuations enter the observation stream.
    pub fn with_situated_harmony(
        self,
        index: Option<&'a crate::ConversationIndex>,
        config: crate::HarmonyConfig,
        max_messages: usize,
        max_bytes: usize,
    ) -> Self {
        let mut plan = match index {
            Some(idx) => self.with_harmony(idx, config, max_messages, max_bytes),
            None => self.with_harmony_kept(config, max_messages, max_bytes),
        };
        plan.request.policy = TurnPolicyVersion::SituatedHarmonyV1;
        plan
    }

    /// Look for a concise reply to a multi-statement query. Rerank up to
    /// 32 authorized TF-IDF results by their first shared recognition cues.
    /// Single-statement queries keep the ordinary Passage ranking. Like
    /// [Self::with_routed_documents], this replaces any earlier search selector.
    pub fn with_responses(self, index: &'a crate::DocumentIndex, limit: usize) -> Self {
        let mut plan = self.with_routed_documents(index, limit);
        plan.request.policy = TurnPolicyVersion::ResponsesV1;
        plan
    }

    /// Use terms shared by distinct visible sources for a second Passage
    /// lookup, preserving the first two direct hits. Requires no training
    /// judgments. Multi-statement questions keep response search.
    pub fn with_recurring_cues(self, index: &'a crate::DocumentIndex, limit: usize) -> Self {
        let mut plan = self.with_routed_documents(index, limit);
        plan.request.policy = TurnPolicyVersion::RecurringCuesV1;
        plan
    }

    /// Reuse recognition keys for exact live texts. This independent option
    /// applies only when a recurring or reviewed cue search needs terms.
    pub fn with_cue_index(mut self, index: &'a CueIndex<'a>) -> Self {
        self.cue_index = Some(index);
        self
    }

    /// For short questions, use a profile built from authorized title examples
    /// to look for related vocabulary. Both lookups use the same clock and
    /// clearance. Long statements retain [Self::with_responses] behavior.
    /// This replaces any earlier document selector, including source reviews.
    pub fn with_associated_documents(
        self,
        index: &'a crate::DocumentIndex,
        model: &'a AssociationModel,
        limit: usize,
    ) -> Self {
        let mut plan = self.with_responses(index, limit);
        plan.associations = Some(model);
        plan.request.policy = TurnPolicyVersion::AssociationsV1;
        plan
    }

    /// Use an authorized vocabulary to rerank up to 100 reviewed Passage
    /// hits. A rejection or adverse situation blocks every bonus. TF-IDF
    /// queries retain [Self::with_responses]. Replaces the prior selector.
    pub fn with_title_reviews(
        self,
        index: &'a crate::DocumentIndex,
        reviews: &'a [SourceReview],
        model: &'a AssociationModel,
        limit: usize,
    ) -> Self {
        let mut plan =
            if self.request.query.is_some_and(|q| {
                crate::DocumentRanking::for_query(q) == crate::DocumentRanking::TfIdf
            }) {
                self.with_responses(index, limit)
            } else {
                let mut plan = self.with_reviewed_index(index, reviews, limit);
                plan.associations = Some(model);
                plan
            };
        plan.request.policy = TurnPolicyVersion::TitleReviewsV1;
        plan
    }

    /// Same policy, ranking and evidence as [Self::with_title_reviews].
    /// Reapply live situation verdicts and fetch promoted keys at this turn's
    /// clearance and clock. A stale snapshot requires a fresh review.
    pub fn with_prepared_title_reviews(
        self,
        prepared: &'a PreparedReviews<'a>,
        model: &'a AssociationModel,
        limit: usize,
    ) -> Self {
        let mut plan = self.with_title_reviews(prepared.index, prepared.reviews, model, limit);
        if matches!(plan.documents, Some(DocumentSearch::Reviewed(_))) {
            plan.prepared_reviews = Some(prepared);
        }
        plan
    }

    /// Compare explicit review support at the scale of the strongest
    /// Passage match before selecting the first 100 titles. Retains
    /// [Self::with_title_reviews] routing, scope and veto behavior.
    pub fn with_title_reviews_v2(
        self,
        index: &'a crate::DocumentIndex,
        reviews: &'a [SourceReview],
        model: &'a AssociationModel,
        limit: usize,
    ) -> Self {
        let mut plan = self.with_title_reviews(index, reviews, model, limit);
        plan.request.policy = TurnPolicyVersion::TitleReviewsV2;
        plan
    }

    /// Reuse prepared questions with the same policy as [Self::with_title_reviews_v2].
    pub fn with_prepared_title_reviews_v2(
        self,
        prepared: &'a PreparedReviews<'a>,
        model: &'a AssociationModel,
        limit: usize,
    ) -> Self {
        let mut plan = self.with_prepared_title_reviews(prepared, model, limit);
        plan.request.policy = TurnPolicyVersion::TitleReviewsV2;
        plan
    }

    /// Use scaled title reviews when the title profile is confident. On
    /// other Passage queries, use recurring cues among the reviewed hits.
    /// Every additional hit must match the original query and pass its
    /// review and situation checks. Response search handles long queries.
    pub fn with_reviewed_cues(
        self,
        index: &'a crate::DocumentIndex,
        reviews: &'a [SourceReview],
        model: &'a AssociationModel,
        limit: usize,
    ) -> Self {
        let mut plan = self.with_title_reviews(index, reviews, model, limit);
        plan.request.policy = TurnPolicyVersion::ReviewedCuesV1;
        plan
    }

    /// Reuse prepared questions with [Self::with_reviewed_cues] semantics.
    pub fn with_prepared_reviewed_cues(
        self,
        prepared: &'a PreparedReviews<'a>,
        model: &'a AssociationModel,
        limit: usize,
    ) -> Self {
        let mut plan = self.with_prepared_title_reviews(prepared, model, limit);
        plan.request.policy = TurnPolicyVersion::ReviewedCuesV1;
        plan
    }

    /// Freeze an independently observed run for inspection alongside this
    /// delivery. The cursor is never advanced by the query, recognition,
    /// delivered records or historical actions. Rebuild the workflow index
    /// and replay the observed events if its scope or source data changed.
    pub fn with_workflow(mut self, cursor: &crate::WorkflowCursor<'_>) -> Self {
        self.workflow = Some(cursor.snapshot());
        self
    }

    /// Freeze the live tracker's tentative match and compare the last
    /// 2–16 nonblank observations exactly, allowing 0–16 missing records
    /// inside historical runs. Neither input stream advances the other.
    /// Invalid bounds, a reordered or future stream, or a changed scope
    /// fail delivery before a receipt is recorded.
    pub fn with_routine(
        mut self,
        tracker: &crate::RoutineTracker,
        steps: usize,
        max_skipped: usize,
    ) -> Self {
        self.routine = Some(tracker.snapshot(steps, max_skipped));
        self
    }

    /// Include prior outcomes and an episode comparison, and link this
    /// delivery for later feedback, as in [Brain::turn_in_situation].
    /// In reviewed search, an earlier rejection or dispute in this exact
    /// situation prevents review bonuses. The direct score stays intact.
    /// Requires a session ID and 2–16 observations with two distinct values.
    pub fn with_history(mut self) -> Self {
        self.history = true;
        self
    }

    /// Like [Self::with_history], and also load eligible prior episodes so
    /// [EvidenceTurn::pattern_episodes] can match recurring operational
    /// sequences whose final cue varies in row numbers, timestamps, IDs or
    /// host indices.
    pub fn with_pattern_history(mut self) -> Self {
        self.history = true;
        self.pattern_history = true;
        self
    }

    /// Override the item and optional byte budget for conversation-policy
    /// turns (e.g. [`TurnBudget::notes()`] on long notes).
    pub fn with_budget(mut self, budget: TurnBudget) -> Self {
        self.budget = Some(budget);
        self
    }

    /// Enable the mentioned/relative event-date cue on kept-conversation turns.
    /// When using an explicit [`crate::ConversationIndex`], configure
    /// [`ConversationIndex::set_event_date_cue`](crate::ConversationIndex::set_event_date_cue)
    /// directly on the index.
    pub fn with_event_date_cue(mut self, on: bool) -> Self {
        self.event_date_cue = on;
        self
    }

    /// Prevent unlabeled note episodes from sharing neighbor or whole-episode
    /// scores on kept-conversation turns. When using an explicit
    /// [`crate::ConversationIndex`], configure
    /// [`ConversationIndex::set_isolate_notes`](crate::ConversationIndex::set_isolate_notes)
    /// directly on the index.
    pub fn with_isolate_notes(mut self, on: bool) -> Self {
        self.isolate_notes = on;
        self
    }

    /// Surface conservative cross-session supersessions and deterministic
    /// polarity/direction reversals across delivered hits in
    /// [`EvidenceTurn::hit_conflicts`]. Read-only and non-destructive.
    pub fn with_conflict_check(mut self) -> Self {
        self.conflict_check = true;
        self
    }

    /// Rank Harmony candidates before packing, or rerank other policies'
    /// delivered hits, using durable, version-matched, visibility-scoped
    /// committed outcomes from the turn ledger (and situation outcomes when
    /// history is enabled). Clean `Used` outcomes apply a bounded logarithmic
    /// lift; any prior `Wrong`, `Rejected`, or `Contested` outcome vetoes all
    /// boosts, demotes the hit, and flags it in
    /// [`EvidenceTurn::outcome_adjustments`]. Unreported exposures and
    /// `Ignored` reports never penalize or boost a hit. A demoted Harmony
    /// candidate can lose its place to a stronger alternative.
    pub fn with_ledger_outcomes(mut self) -> Self {
        self.ledger_outcomes = true;
        self
    }

    /// Collect evidence before recording a single delivery. Use
    /// [Brain::record_turn_outcome] to report what actually helped.
    pub fn deliver(self) -> Result<EvidenceTurn, Error> {
        self.deliver_inner(None)
    }

    /// Deliver once and measure the four stages of this request. This keeps
    /// the same policy, feedback rules and synchronous or deferred behavior.
    pub fn deliver_timed(self) -> Result<(EvidenceTurn, super::TurnTimings), Error> {
        let mut clock = super::TurnClock {
            last: std::time::Instant::now(),
            times: super::TurnTimings::default(),
        };
        let result = self.deliver_inner(Some(&mut clock))?;
        Ok((result, clock.times))
    }

    fn deliver_inner(
        mut self,
        mut clock: Option<&mut super::TurnClock>,
    ) -> Result<EvidenceTurn, Error> {
        // These histories were read before this call and can only be checked.
        let routine = self.routine.take().transpose()?;
        let mut found = self
            .brain
            .inner
            .settled(|| self.attempt(routine.as_ref(), clock.as_deref_mut()))?;
        found.verified_workflow = self.workflow.clone().map(Box::new);
        found.verified_routine = routine.clone().map(Box::new);
        found.workflow = self.workflow;
        found.routine = routine;
        Ok(found)
    }

    fn attempt(
        &self,
        routine: Option<&crate::RoutineEvidence>,
        mut clock: Option<&mut super::TurnClock>,
    ) -> Result<EvidenceTurn, Error> {
        if let Some(clock) = clock.as_deref_mut() {
            clock.times.attempts += 1;
        }
        let request = &self.request;
        let brain = self.brain;
        let ctx = &request.context;
        let steps = request.observations;
        let visibility = request.visibility;
        let analogy_index = self
            .harmony
            .as_ref()
            .and_then(|plan| plan.0)
            .or_else(|| self.conversations.map(|plan| plan.0));
        let revision = brain.inner.evidence_revision()?;
        // Verify after capturing the revision so the final delivery check
        // covers all later changes, including changes during recognition.
        if let Some(frozen) = routine {
            brain
                .inner
                .verify_routine_evidence(frozen, visibility, ctx)?;
        }
        let situated =
            self.harmony.is_some() && request.policy == TurnPolicyVersion::SituatedHarmonyV1;
        let (mut situation, mut prior_outcomes, mut similar_outcomes, mut history) =
            if self.history && !situated {
                let reports = brain.inner.situation_history(steps, visibility, ctx)?;
                let history = EpisodeEvidence::load(
                    brain,
                    steps,
                    visibility,
                    ctx,
                    EpisodeRead::Turn {
                        patterns: self.pattern_history,
                        verified: routine,
                    },
                )?;
                (
                    Some(reports.key),
                    reports.exact,
                    reports.similar,
                    Some(history),
                )
            } else {
                (None, Vec::new(), Vec::new(), None)
            };
        let mut routed_ranking = None;
        let mut response_ranks = Vec::new();
        let mut association = None;
        let mut recurring = None;
        let mut indexed_cue_sources = 0;
        let mut title_review = None;
        let mut reused_reviews = false;
        let mut conversation = Vec::new();
        let mut reused_conversation_index = false;
        let mut harmony = Vec::new();
        let mut harmony_telemetry = None;
        let mut graph = None;
        let mut checked_outcomes = None;
        let (mut hits, ranks, reused_document_index) =
            if let Some((index, config, messages, bytes)) = &self.harmony {
                let query = request
                    .query
                    .ok_or_else(|| Error::Schema("harmony search requires a query".into()))?;
                let (max_messages, max_bytes) = match self.budget {
                    Some(b) => (b.max_items, b.max_bytes.unwrap_or(usize::MAX)),
                    None => (*messages, *bytes),
                };
                let result = brain.inner.harmony_turn(
                    *index,
                    query,
                    visibility,
                    ctx,
                    config,
                    max_messages,
                    max_bytes,
                    spectral_graph::brain::HarmonyTurnOptions {
                        situation: situated.then_some(steps),
                        event_dates: self.event_date_cue,
                        isolate_notes: self.isolate_notes,
                        include_graph: self.graph,
                        defer_ledger: self.ledger_outcomes,
                    },
                )?;
                if let Some(reports) = result.history {
                    situation = Some(reports.key);
                    prior_outcomes = reports.exact;
                    similar_outcomes = reports.similar;
                    history = Some(EpisodeEvidence::load(
                        brain,
                        steps,
                        visibility,
                        ctx,
                        EpisodeRead::Turn {
                            patterns: true,
                            verified: routine,
                        },
                    )?);
                }
                graph = result.graph;
                checked_outcomes = result.outcomes;
                let found = result.delivery;
                harmony = found.matches;
                harmony_telemetry = Some(found.telemetry);
                reused_conversation_index = found.reused_index;
                (found.hits, Vec::new(), false)
            } else if let Some((index, messages, bytes)) = self.conversations {
                let query = request
                    .query
                    .ok_or_else(|| Error::Schema("conversation search requires a query".into()))?;
                let (max_messages, max_bytes) = match self.budget {
                    Some(b) => (b.max_items, b.max_bytes.unwrap_or(usize::MAX)),
                    None => (messages, bytes),
                };
                let found = brain.inner.conversation_hits(
                    Some(index),
                    query,
                    visibility,
                    ctx,
                    max_messages,
                    max_bytes,
                )?;
                conversation = found.matches;
                reused_conversation_index = found.reused_index;
                (found.hits, Vec::new(), false)
            } else if let Some(mut search) = self.documents {
                let query = request
                    .query
                    .ok_or_else(|| Error::Schema("document delivery requires a query".into()))?;
                let mut prepared_reviews = self.prepared_reviews;
                let checked_reviews;
                if let DocumentSearch::Reviewed(ref mut reviewed) = search {
                    checked_reviews = brain.inner.current_reviews(reviewed.reviews, visibility)?;
                    if let Some(current) = &checked_reviews {
                        reviewed.reviews = current;
                        prepared_reviews = None;
                    }
                }
                let mut response_limit = None;
                let mut expansion = None;
                let mut local_lookup = None;
                let mut adjustment = None;
                let combined = request.policy == TurnPolicyVersion::ReviewedCuesV1;
                if let (DocumentSearch::Reviewed(reviewed), Some(model)) =
                    (&mut search, self.associations)
                {
                    if reviewed.limit > 0 {
                        if let Some(hint) = model
                            .title_review(query, visibility)
                            .map_err(|e| Error::Schema(e.to_string()))?
                        {
                            adjustment = Some((hint, reviewed.limit));
                            reviewed.limit = reviewed.limit.max(associations::POOL);
                        } else if combined && reviewed.limit > recurring::PROTECTED {
                            let requested = reviewed.limit;
                            reviewed.limit = requested.max(associations::POOL);
                            local_lookup = Some((
                                requested,
                                reviewed.index.expect("reviewed cues require an index"),
                                reviewed.limit,
                            ));
                        }
                    }
                }
                if let DocumentSearch::Routed { index, limit } = &mut search {
                    // Preserve the existing validation of a zero limit.
                    if *limit > 0
                        && matches!(
                            request.policy,
                            TurnPolicyVersion::ResponsesV1
                                | TurnPolicyVersion::RecurringCuesV1
                                | TurnPolicyVersion::AssociationsV1
                                | TurnPolicyVersion::TitleReviewsV1
                                | TurnPolicyVersion::TitleReviewsV2
                                | TurnPolicyVersion::ReviewedCuesV1
                        )
                    {
                        if crate::DocumentRanking::for_query(query) == crate::DocumentRanking::TfIdf
                        {
                            response_limit = Some(*limit);
                            *limit = (*limit).max(responses::RESPONSE_DEPTH);
                        } else if request.policy == TurnPolicyVersion::RecurringCuesV1 {
                            if *limit > recurring::PROTECTED {
                                let requested = *limit;
                                *limit = requested.max(associations::POOL);
                                local_lookup = Some((requested, *index, *limit));
                            }
                        } else if let Some(model) = self.associations {
                            if let Some(suggestion) = model
                                .suggest(query, visibility)
                                .map_err(|e| Error::Schema(e.to_string()))?
                            {
                                let requested = *limit;
                                *limit = requested.max(associations::POOL);
                                expansion = Some((
                                    suggestion,
                                    requested,
                                    DocumentSearch::Routed {
                                        index,
                                        limit: *limit,
                                    },
                                ));
                            }
                        }
                    }
                }
                let v2 = combined || request.policy == TurnPolicyVersion::TitleReviewsV2;
                let mode = match &adjustment {
                    Some((hint, _)) if v2 => ReviewMode::Scaled(hint),
                    None if combined && local_lookup.is_some() => ReviewMode::Recurring,
                    _ => ReviewMode::Ordinary,
                };
                let mut cached = None;
                if let DocumentSearch::Reviewed(reviewed) = &search {
                    if !matches!(mode, ReviewMode::Ordinary)
                        || (prepared_reviews.is_some()
                            && (1..=associations::POOL).contains(&reviewed.limit))
                    {
                        // The live reader validates the entire snapshot regardless
                        // of display depth. Keep one direct hit. Once the review
                        // order is known, read the remaining keys in one snapshot.
                        let index = reviewed.index.expect("title reviews require an index");
                        let direct = brain.inner.rank_turn_sources(
                            query,
                            visibility,
                            ctx,
                            DocumentSearch::Routed { index, limit: 1 },
                            &prior_outcomes,
                        )?;
                        if direct.reused_index {
                            let built;
                            let prepared = match prepared_reviews {
                                Some(prepared) => prepared,
                                None => {
                                    built = PreparedReviews::new(index, reviewed.reviews)
                                        .map_err(|e| Error::Schema(e.to_string()))?;
                                    &built
                                }
                            };
                            cached = prepared.apply(
                                query,
                                reviewed.limit,
                                &prior_outcomes,
                                mode,
                                direct,
                                |keys| {
                                    brain.inner.promoted_review_hits(
                                        keys,
                                        visibility,
                                        ctx,
                                        revision.primary(),
                                    )
                                },
                            )?;
                        }
                    }
                }
                let mut selected = match (cached, mode) {
                    (Some(checked), _) => {
                        reused_reviews = prepared_reviews.is_some();
                        checked
                    }
                    (None, ReviewMode::Ordinary) => brain.inner.rank_turn_sources(
                        query,
                        visibility,
                        ctx,
                        search,
                        &prior_outcomes,
                    )?,
                    (None, mode) => {
                        // Scope, time or contents differ from the supplied index.
                        // Use only the freshly authorized matches at this clock.
                        let DocumentSearch::Reviewed(mut current) = search else {
                            unreachable!()
                        };
                        let depth = current.limit;
                        current.limit = usize::MAX;
                        let mut fresh = brain.inner.rank_turn_sources(
                            query,
                            visibility,
                            ctx,
                            DocumentSearch::Reviewed(current),
                            &prior_outcomes,
                        )?;
                        if let ReviewMode::Scaled(hint) = mode {
                            hint.select_fresh(&mut fresh, depth)?;
                        } else {
                            fresh.hits.truncate(depth);
                        }
                        fresh
                    }
                };
                if let Some(limit) = response_limit {
                    response_ranks = responses::select(query, &mut selected.hits, limit);
                }
                if let Some((hint, limit)) = adjustment {
                    title_review = Some(
                        hint.select(&mut selected.hits, &selected.ranks, limit, v2)
                            .map_err(|e| Error::Schema(e.to_string()))?,
                    );
                }
                if let Some((suggestion, limit, lookup)) = expansion {
                    let related = brain.inner.rank_turn_sources(
                        &suggestion.terms.join(" "),
                        visibility,
                        ctx,
                        lookup,
                        &prior_outcomes,
                    )?;
                    selected.reused_index &= related.reused_index;
                    let (hits, trace) =
                        associations::select(suggestion, selected.hits, related.hits, limit);
                    selected.hits = hits;
                    association = Some(trace);
                }
                if let Some((limit, index, depth)) = local_lookup {
                    let read = recurring::CueRead {
                        prior: &prior_outcomes,
                        reviewed: combined.then_some(selected.ranks.as_slice()),
                        limit,
                        index: self.cue_index,
                    };
                    (recurring, indexed_cue_sources) = read.select(
                        query,
                        &mut selected.hits,
                        |terms| {
                            if selected.reused_index {
                                let ranking = crate::DocumentRanking::for_query(terms);
                                let matches = index
                                    .search(terms, depth, ranking)
                                    .map_err(|e| Error::Schema(e.to_string()))?;
                                return Ok(Secondary::Keys(
                                    matches.into_iter().map(|h| h.key).collect(),
                                ));
                            }
                            let related = brain.inner.rank_turn_sources(
                                terms,
                                visibility,
                                ctx,
                                DocumentSearch::Routed {
                                    index,
                                    limit: depth,
                                },
                                &prior_outcomes,
                            )?;
                            Ok(Secondary::Fresh(related.hits))
                        },
                        |keys| {
                            brain.inner.promoted_review_hits(
                                keys,
                                visibility,
                                ctx,
                                revision.primary(),
                            )
                        },
                    )?;
                    if combined {
                        recurring::retain_reviews(&mut selected.ranks, &selected.hits, limit);
                    }
                }
                routed_ranking = selected.routed_ranking.or_else(|| {
                    (v2 || request.policy == TurnPolicyVersion::TitleReviewsV1)
                        .then_some(crate::DocumentRanking::Passage)
                });
                (selected.hits, selected.ranks, selected.reused_index)
            } else {
                (
                    brain.turn_candidates(
                        request,
                        self.budget,
                        self.event_date_cue,
                        self.isolate_notes,
                    )?,
                    Vec::new(),
                    false,
                )
            };
        let outcome_adjustments = if self.ledger_outcomes && !hits.is_empty() {
            let ledger = match checked_outcomes {
                Some(ledger) => ledger,
                None => {
                    let keys: Vec<&str> = hits.iter().map(|h| h.key.as_str()).collect();
                    brain.ledger_outcomes_for_keys(&keys, visibility, ctx)?
                }
            };
            apply_ledger_outcomes(
                &mut hits,
                &mut conversation,
                &mut harmony,
                &ledger,
                &prior_outcomes,
                &similar_outcomes,
            )
        } else {
            Vec::new()
        };
        let mut observed = HashMap::new();
        let hit_conflicts = if self.conflict_check || situated {
            let ids: Vec<_> = hits
                .iter()
                .take(super::conflicts::MAX_INSPECTED_HITS)
                .map(|h| h.id.as_str())
                .collect();
            if !ids.is_empty() {
                observed = brain.inner.observed_at(&ids)?;
            }
            detect_hit_conflicts_at(&hits, &observed)
        } else {
            Vec::new()
        };
        let dialogue = match (self.dialogue, self.replies, self.passages, request.query) {
            (Some((limit, bytes)), _, Some((model, packing)), Some(query))
                if limit > 0 && bytes > 0 && !query.trim().is_empty() =>
            {
                let groups = brain.inner.windows_for_hits(&hits, visibility, ctx)?;
                model.select(query, &groups, limit, bytes, packing)
            }
            (Some((limit, bytes)), Some(ranking), _, Some(query))
                if limit > 0 && !query.trim().is_empty() =>
            {
                let pool =
                    brain
                        .inner
                        .dialogue_for_hits(&hits, visibility, ctx, limit.max(40), bytes)?;
                ranking.select(query, pool, limit)
            }
            (Some((max_turns, max_bytes)), _, _, _) => brain
                .inner
                .dialogue_for_hits(&hits, visibility, ctx, max_turns, max_bytes)?,
            _ => Vec::new(),
        };
        if self.graph && graph.is_none() {
            if let Some(q) = request.query.filter(|q| !q.trim().is_empty()) {
                graph = Some(brain.inner.recall_graph_in_context(q, visibility, ctx)?);
            }
        }
        let analogies = if self.structural_analogies_limit > 0 {
            if let Some(obs) = request.observations.last() {
                brain.inner.structural_analogies_with(
                    analogy_index,
                    obs,
                    visibility,
                    ctx,
                    self.structural_analogies_limit,
                )?
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        let turn = brain.finish_turn(
            request,
            situation,
            hits,
            revision,
            self.workflow.as_ref(),
            clock,
        )?;
        Ok(EvidenceTurn {
            turn,
            ranks,
            reused_document_index,
            reused_reviews,
            routed_ranking,
            response_ranks,
            association,
            recurring,
            indexed_cue_sources,
            conversation,
            reused_conversation_index,
            harmony,
            harmony_telemetry,
            title_review,
            prior_outcomes,
            similar_outcomes,
            graph,
            dialogue,
            hit_conflicts,
            observed,
            outcome_adjustments,
            analogies,
            workflow: None,
            routine: None,
            verified_workflow: None,
            verified_routine: None,
            history,
        })
    }
}

/// Apply version-matched outcome multipliers. Carry every ranking trace
/// with its original hit and preserve its pre-adjustment scores.
fn apply_ledger_outcomes(
    hits: &mut Vec<spectral_ingest::MemoryHit>,
    conversation: &mut Vec<crate::ConversationMatch>,
    harmony: &mut Vec<crate::HarmonyMatch>,
    ledger: &HashMap<String, LedgerOutcomeSummary>,
    prior_outcomes: &[SituationOutcome],
    similar_outcomes: &[SituationOutcome],
) -> Vec<OutcomeAdjustment> {
    if ledger.is_empty() && prior_outcomes.is_empty() && similar_outcomes.is_empty() {
        return Vec::new();
    }
    let exact_map: HashMap<&str, SituationVerdict> = prior_outcomes
        .iter()
        .map(|o| (o.memory.key.as_str(), o.verdict()))
        .collect();
    let similar_map: HashMap<&str, SituationVerdict> = similar_outcomes
        .iter()
        .map(|o| (o.memory.key.as_str(), o.verdict()))
        .collect();

    let aligned_conv = conversation.len() == hits.len()
        && conversation
            .iter()
            .zip(hits.iter())
            .all(|(c, h)| c.key == h.key);

    struct Entry {
        orig: usize,
        adjusted_score: f64,
        summary: LedgerOutcomeSummary,
        situation: Option<SituationVerdict>,
        multiplier: f64,
        flagged_dispute: bool,
    }

    let mut entries: Vec<Entry> = Vec::with_capacity(hits.len());
    for (i, hit) in hits.iter().enumerate() {
        let base = if aligned_conv {
            conversation[i].score().max(1e-6)
        } else {
            1.0 / (4.0 + i as f64)
        };
        let summary = ledger.get(hit.key.as_str()).copied().unwrap_or_default();
        let exact_v = exact_map.get(hit.key.as_str()).copied();
        let similar_v = similar_map.get(hit.key.as_str()).copied();

        let exact_rejected = exact_v == Some(SituationVerdict::Rejected);
        let similar_rejected = similar_v == Some(SituationVerdict::Rejected);
        let exact_contested = exact_v == Some(SituationVerdict::Contested);
        let similar_contested = similar_v == Some(SituationVerdict::Contested);

        // Adverse evidence from any channel always vetoes positive lifts.
        let situation = if exact_rejected || similar_rejected {
            Some(SituationVerdict::Rejected)
        } else if exact_contested || similar_contested {
            Some(SituationVerdict::Contested)
        } else {
            exact_v.or(similar_v)
        };

        // Ledger sessions already include exact and template reports.
        // Preserve both verdicts for inspection without counting them again.
        let precedent = harmony
            .get(i)
            .is_some_and(|trace| trace.situation.is_some());
        let multiplier = if summary.wrong_sessions > 0 || exact_rejected || similar_rejected {
            0.35
        } else if summary.mixed_sessions > 0 || exact_contested || similar_contested {
            0.65
        } else {
            summary.turn_multiplier(precedent)
        };
        let flagged_dispute = multiplier < 1.0;

        entries.push(Entry {
            orig: i,
            // Harmony already used the multiplier during budgeted selection.
            adjusted_score: if harmony.is_empty() {
                base * multiplier
            } else {
                base
            },
            summary,
            situation,
            multiplier,
            flagged_dispute,
        });
    }

    entries.sort_by(|a, b| {
        b.adjusted_score
            .total_cmp(&a.adjusted_score)
            .then_with(|| a.orig.cmp(&b.orig))
    });

    let orig_hits = std::mem::take(hits);
    let mut hit_slots: Vec<Option<spectral_ingest::MemoryHit>> =
        orig_hits.into_iter().map(Some).collect();
    let mut conv_slots: Vec<Option<crate::ConversationMatch>> = if aligned_conv {
        std::mem::take(conversation).into_iter().map(Some).collect()
    } else {
        Vec::new()
    };
    let mut harmony_slots: Vec<_> = std::mem::take(harmony).into_iter().map(Some).collect();

    let mut adjustments = Vec::new();
    for (final_rank, entry) in entries.into_iter().enumerate() {
        let hit = hit_slots[entry.orig].take().expect("unique index");
        if !harmony_slots.is_empty() {
            let mut trace = harmony_slots[entry.orig].take().expect("unique index");
            debug_assert_eq!(trace.key, hit.key);
            trace.final_rank = final_rank;
            harmony.push(trace);
        }
        let original_rank = harmony.last().map_or(entry.orig, |trace| {
            trace.pre_ledger_rank.unwrap_or(hit_slots.len())
        });
        let has_evidence = entry.summary.used_sessions > 0
            || entry.summary.wrong_sessions > 0
            || entry.summary.mixed_sessions > 0
            || entry.summary.ignored_sessions > 0
            || entry.situation.is_some()
            || original_rank != final_rank;
        if has_evidence {
            adjustments.push(OutcomeAdjustment {
                key: hit.key.clone(),
                original_rank,
                final_rank,
                used_sessions: entry.summary.used_sessions,
                wrong_sessions: entry.summary.wrong_sessions,
                mixed_sessions: entry.summary.mixed_sessions,
                ignored_sessions: entry.summary.ignored_sessions,
                situation: entry.situation,
                multiplier: entry.multiplier,
                flagged_dispute: entry.flagged_dispute,
            });
        }
        hits.push(hit);
        if aligned_conv {
            conversation.push(conv_slots[entry.orig].take().expect("unique index"));
        }
    }

    adjustments
}
