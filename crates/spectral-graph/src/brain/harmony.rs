//! Unified Spectral Harmony Engine with bounded score fusion,
//! combining Lexical/Dialogue retrieval with the re-architected first-generation
//! layers — Cognitive Spectrography v2, Temporal-Landmark Constellation
//! Fingerprinting v2, Resonance-Gated ACR, Ambient Context, and Outcome Ledger
//! vetoes — with complete per-layer attribution telemetry.

use std::collections::{HashMap, HashSet};

mod pack;

use spectral_cascade::RecognitionContext;
use spectral_core::visibility::Visibility;
use spectral_ingest::document::{
    AcrBridgeHit, AcrBridgeKind, ConceptBridgeHit, ConstellationHit, ConversationIndex,
    ConversationQuery, EvidenceSelection, ExchangeHit,
};
pub use spectral_ingest::sqlite_store::encounter::StructuralAnalogy;
use spectral_ingest::sqlite_store::encounter::{
    LedgerOutcomeSummary, SituationHistory, SituationOutcome,
};
use spectral_ingest::MemoryHit;
use spectral_spectrogram::{CognitiveProfile, QuerySpectralTarget};

use super::{Brain, ConversationCues, Error, RecallResult};

/// Which engine layer contributed to or rescued a memory hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HarmonyLayer {
    Lexical,
    Spectrogram,
    Constellation,
    AcrBridge,
    ConceptBridge,
    Exchange,
    Ambient,
    Situation,
}

/// How the live observations matched prior reports of use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SituationBasis {
    Exact,
    Template,
}

/// A contribution from explicit prior use, never evidence of successful action.
/// See the corresponding history on the evidence turn for receipt witnesses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SituationSupport {
    pub basis: SituationBasis,
    pub used_sessions: usize,
    pub ignored_sessions: usize,
    /// Additive score in the same units as the Harmony fused score.
    pub contribution: f64,
    /// Sessions that rejected this source and were served it only under
    /// other observed windows. Zero unless [HarmonyConfig::judge_by_place]
    /// kept this support. The outcome ledger still holds the global counts.
    pub disputed_elsewhere: usize,
    /// Sessions that rejected this source here before it was used here
    /// again. Zero under the same condition.
    pub disputed_here: usize,
}

/// Uses under the live observations that a rejection keeps from counting. The
/// rejection may have been reported under other ones. Present only with
/// [HarmonyConfig::judge_by_place].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WithheldSupport {
    pub basis: SituationBasis,
    pub used_sessions: usize,
    pub rejected_here: usize,
    pub rejected_elsewhere: usize,
    /// Delivery whose report is the newest rejection counted as here.
    pub witness: Option<String>,
    /// This source holds the last place only because of
    /// [HarmonyConfig::keep_suspended_in_view].
    pub kept_in_view: bool,
}

impl SituationSupport {
    fn from_outcome(row: &SituationOutcome, basis: SituationBasis, disputed: bool) -> Option<Self> {
        let required = if basis == SituationBasis::Exact { 1 } else { 2 };
        (row.used_sessions >= required
            && (disputed || row.wrong_sessions == 0 && row.mixed_sessions == 0))
            .then_some(Self {
                basis,
                used_sessions: row.used_sessions,
                ignored_sessions: row.ignored_sessions,
                contribution: 0.0,
                disputed_elsewhere: 0,
                disputed_here: 0,
            })
    }

    // Saturating, with one unit of uncertainty. An exact match needs two
    // independent uses to beat a top lexical result on its own. Even a very
    // frequent template cannot displace that result without another signal.
    // A rejection elsewhere stays in the denominator like an ignored report.
    fn weight(self) -> f64 {
        let scale = match self.basis {
            SituationBasis::Exact => 2.0,
            SituationBasis::Template => 0.8,
        };
        let unused = self.ignored_sessions + self.disputed_elsewhere + self.disputed_here;
        scale * self.used_sessions as f64 / (1.0 + self.used_sessions as f64 + unused as f64)
    }
}

/// Keep exact evidence authoritative for each source. An ignored, mixed, or
/// rejected exact match cannot be replaced by its more general template.
/// Reports for the same session or delivery are never summed across modes.
fn situation_candidates<'a>(
    history: &'a SituationHistory,
    disputed: bool,
    mut accept: impl FnMut(&'a str, SituationSupport),
) {
    let mut exact = HashSet::with_capacity(history.exact.len());
    for row in &history.exact {
        let key = row.memory.key.as_str();
        exact.insert(key);
        if let Some(support) = SituationSupport::from_outcome(row, SituationBasis::Exact, disputed)
        {
            accept(key, support);
        }
    }
    for row in &history.similar {
        let key = row.memory.key.as_str();
        if !exact.contains(key) {
            if let Some(support) =
                SituationSupport::from_outcome(row, SituationBasis::Template, disputed)
            {
                accept(key, support);
            }
        }
    }
}

/// Configuration for the unified Spectral Harmony search pipeline. Every layer
/// can be toggled independently for clean A/B instrumentation and ablation.
#[derive(Debug, Clone, PartialEq)]
pub struct HarmonyConfig {
    /// All visible evidence by default. The other modes group exact copies
    /// before the lexical cutoff and again after cross-channel nominations.
    pub selection: EvidenceSelection,
    /// Fraction of text and vector evidence drawn from the initiating user
    /// message and its observed replies. Date evidence is independent.
    /// Speaker scoring stays with direct search because exchange candidates
    /// are already role-filtered. Requires UserMessages and a finite value in 0..=1.
    /// Zero preserves ordinary Harmony.
    pub exchange_share: f64,
    /// When scoring an exchange, favor details first introduced in
    /// the prompt and echoed in a reply. Has no effect outside exchanges.
    pub prefer_details: bool,
    /// Opt-in single-hop `user -> assistant -> user` clarification link inside
    /// one visible uninterrupted episode. Off by default; has no effect outside
    /// exchanges.
    pub prefer_clarifications: bool,
    /// Opt-in single-hop backward post-tool follow-up link
    /// (`u_prev -> [Tool] -> u_follow`) inside one visible uninterrupted
    /// episode. Off by default; has no effect outside exchanges.
    pub prefer_tool_followups: bool,
    /// Opt-in complementary fielded exchange BM25F channel (prompt + length-
    /// normalized sum of visible replies) blended with exchange recurrence.
    /// Off by default; has no effect outside exchanges.
    pub prefer_exchange_bm25: bool,
    /// Opt-in alignment for exchange-backed Harmony fusion: backfills exact
    /// direct match metadata for exchange contenders ranked below the direct
    /// pool cutoff (eliminating the rank-128 cliff), avoids penalizing
    /// clarification-linked answers for absent direct overlap, and treats
    /// exchange-grounded hits as topically grounded in Spectrography.
    /// Off by default.
    pub align_exchange_fusion: bool,
    /// Opt-in All-but-the-Top snapshot vector anisotropy debiasing (`0..=3`
    /// principal directions projected out strictly over visible, non-rejected
    /// exchange vectors in this snapshot). Default `0` (off).
    pub vector_debias_components: usize,
    /// Opt-in for situation recall. Judge a source by where each run was
    /// served it. By default one rejection anywhere cancels the support the
    /// source earned under every set of observations. With this on:
    /// - A rejection cancels the support here only if that run may have been
    ///   served the source under these observations or their template,
    ///   wherever it reported the failure. A run that cannot be placed counts
    ///   as here.
    /// - The support returns once a later session, one that never rejected
    ///   the source, uses it here again.
    /// - The demotion of the source's own match counts only unanswered
    ///   rejections. One made here is answered by a later use here, any
    ///   other by a later use anywhere.
    ///
    /// Every rejecting session still lowers the support like an ignored
    /// report. The source gets no other lift and cannot support another
    /// record. Turn ledger outcomes still demote it before packing and
    /// flag it if delivered. Windows are compared by fingerprint, so a run that never
    /// was served the source under this exact window or its template is
    /// elsewhere, even if its window is only one step longer.
    ///
    /// Off by default. Measured on generated reports only.
    pub judge_by_place: bool,
    /// Opt-in second chance, only with [HarmonyConfig::judge_by_place]. A
    /// source with uses here that exactly one run has rejected here since
    /// its newest use here takes the last place of a full delivery that
    /// would leave it out. Its score stays as it is. It must have been
    /// admitted like any other source, fits the byte budget and never
    /// replaces a supported source. Off by default.
    pub keep_suspended_in_view: bool,
    /// Asymmetric query-intent cognitive resonance via `spectral-spectrogram`.
    pub enable_spectrogram: bool,
    /// Cross-memory Shazam-style temporal landmark constellation pairs.
    pub enable_constellation: bool,
    /// Resonance-gated rare-landmark cross-session bridging + mid-range episode spread.
    pub enable_acr: bool,
    /// Deterministic, zero-neural irregular-morphology and directional concept-lattice
    /// query bridging (bridges zero-overlap paraphrases like `pet -> dog`, `bought <-> buy`).
    pub enable_concept_bridge: bool,
    /// Ambient focus-wing and recent-episode alignment from `RecognitionContext`.
    pub enable_ambient: bool,
    /// Veto previously `Wrong` memories in the outcome ledger from first-gen amplification.
    pub enable_ledger_veto: bool,
    /// Damp pure zero-overlap `nearby` spillover turns once an episode already
    /// holds >=2 slots in the pack (never damps directly matched, Q->A,
    /// Constellation, or ACR turns).
    pub enable_episode_diversity: bool,
    /// Minimum lexical prefix for fusion, extended when needed to fill the budget.
    pub lexical_pool: usize,
    /// Maximum turn gap for same-episode constellation landmark pairs.
    pub constellation_max_gap: usize,
    /// Maximum constellation candidates merged into the fusion pool.
    pub constellation_limit: usize,
    /// Number of top lexical seeds used to extract rare ACR bridging landmarks
    /// and brain-local episodic PMI co-occurrence bridges.
    pub acr_seeds: usize,
    /// Maximum rare bridging landmarks extracted from top seeds.
    pub acr_max_bridges: usize,
    /// Maximum cross-session ACR bridge candidates.
    pub acr_cross_limit: usize,
    /// Maximum mid-range episode turn gap (3..=gap) gated by spectrogram resonance.
    pub acr_episode_gap: usize,
    /// Maximum deterministic morphology/concept bridge candidates.
    pub concept_limit: usize,
    /// Legacy configuration field. Bounded score fusion does not use rank smoothing.
    pub rrf_k: f64,
    /// Per-channel score weights.
    pub lexical_weight: f64,
    pub spectrogram_weight: f64,
    pub constellation_weight: f64,
    pub acr_weight: f64,
    pub concept_weight: f64,
    pub ambient_weight: f64,
}

impl Default for HarmonyConfig {
    fn default() -> Self {
        Self::full()
    }
}

impl HarmonyConfig {
    /// All first-generation layers active in unified score-preserving harmonic fusion.
    pub fn full() -> Self {
        Self {
            selection: EvidenceSelection::All,
            exchange_share: 0.0,
            prefer_details: false,
            prefer_clarifications: false,
            prefer_tool_followups: false,
            prefer_exchange_bm25: false,
            align_exchange_fusion: false,
            vector_debias_components: 0,
            judge_by_place: false,
            keep_suspended_in_view: false,
            enable_spectrogram: true,
            enable_constellation: true,
            enable_acr: true,
            enable_concept_bridge: true,
            enable_ambient: true,
            enable_ledger_veto: true,
            enable_episode_diversity: true,
            lexical_pool: 128,
            constellation_max_gap: 12,
            constellation_limit: 24,
            acr_seeds: 8,
            acr_max_bridges: 5,
            acr_cross_limit: 16,
            acr_episode_gap: 8,
            concept_limit: 24,
            rrf_k: 60.0,
            lexical_weight: 1.0,
            spectrogram_weight: 0.35,
            constellation_weight: 0.35,
            acr_weight: 0.30,
            concept_weight: 0.26,
            ambient_weight: 0.15,
        }
    }

    /// Recover user statements in conversations with explicit, ordered
    /// replies. Reply text can help locate a statement. It is never
    /// attributed to the user or included as a separate delivered source.
    /// With an embedder, the best assistant cosine and the user cosine
    /// provide a second signal. The prompt contributes to both measures,
    /// so reserve only a tenth for the independent direct search (which
    /// also catches partial words). Without matches it keeps full weight.
    pub fn user_exchanges() -> Self {
        Self {
            selection: EvidenceSelection::UserMessages,
            exchange_share: 0.90,
            ..Self::full()
        }
    }

    /// Like [Self::user_exchanges], with a bounded preference for
    /// additional user details echoed by a reply. Useful for recovering
    /// particulars of a past request. An echo does not establish truth.
    pub fn user_details() -> Self {
        Self {
            prefer_details: true,
            ..Self::user_exchanges()
        }
    }

    /// Like [Self::user_details], with opt-in single-hop clarification linking
    /// (`user -> assistant -> user`) when an assistant asks for a matching
    /// field cue and the following user turn supplies independent evidence.
    pub fn user_clarifications() -> Self {
        Self {
            prefer_clarifications: true,
            ..Self::user_details()
        }
    }

    /// Look for a user's earlier statement of a tool argument. An operation
    /// cue may supply a known tool and required field names. Clarifications
    /// and post-tool follow-ups can identify the original source. A match
    /// never verifies a value or authorizes an action.
    ///
    /// Uses the full exchange score for text and vector evidence, with
    /// fielded BM25, reply echoes, direct-match backfill and one component
    /// removed when vectors are available. No embedder is required.
    pub fn user_tool_arguments() -> Self {
        Self {
            exchange_share: 1.0,
            prefer_tool_followups: true,
            prefer_exchange_bm25: true,
            align_exchange_fusion: true,
            vector_debias_components: 1,
            ..Self::user_clarifications()
        }
    }

    /// Control configuration: lexical/dialogue baseline only (all first-gen layers off).
    pub fn lexical_only() -> Self {
        Self {
            enable_spectrogram: false,
            enable_constellation: false,
            enable_acr: false,
            enable_concept_bridge: false,
            enable_ambient: false,
            enable_ledger_veto: false,
            enable_episode_diversity: false,
            ..Self::full()
        }
    }

    /// Ablation preset: lexical + Spectrography v3 only.
    pub fn spectrogram_only() -> Self {
        Self {
            enable_spectrogram: true,
            ..Self::lexical_only()
        }
    }

    /// Ablation preset: lexical + Temporal-Landmark Constellation v3 only.
    pub fn constellation_only() -> Self {
        Self {
            enable_constellation: true,
            ..Self::lexical_only()
        }
    }

    /// Ablation preset: lexical + Brain-Local Distributional ACR v4 only.
    pub fn acr_only() -> Self {
        Self {
            enable_acr: true,
            ..Self::lexical_only()
        }
    }

    /// Ablation preset: lexical + deterministic Morphology/Concept Bridge only.
    pub fn concept_only() -> Self {
        Self {
            enable_concept_bridge: true,
            ..Self::lexical_only()
        }
    }
}

/// Recorded question and optional intervening clarification that gave a
/// reply positive evidence. Neither record becomes a delivered source by this link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyWitness {
    pub question_key: String,
    pub via_key: Option<String>,
}

/// Per-hit attribution trace from a Spectral Harmony search.
#[derive(Debug, Clone, PartialEq)]
pub struct HarmonyMatch {
    pub key: String,
    pub fused_score: f64,
    pub lexical_score: f64,
    /// Weighted exchange contribution to the lexical input to fusion.
    pub exchange_score: f64,
    /// Matching terms and any consequential reply keys, for inspection only.
    pub exchange_witness: Option<ExchangeHit>,
    pub spectrogram_score: f64,
    pub constellation_score: f64,
    pub acr_score: f64,
    pub concept_score: f64,
    pub ambient_score: f64,
    /// Present only when explicit situation recall contributed before packing.
    pub situation: Option<SituationSupport>,
    /// Set when a rejection kept such a contribution away.
    pub withheld: Option<WithheldSupport>,
    /// 0-based rank in pure lexical ordering (`None` if discovered purely by
    /// Constellation, ACR, Concept Bridge, or situation recall outside `lexical_pool`).
    pub lexical_rank: Option<usize>,
    /// Position at the same budget before the optional turn multiplier.
    /// None when the turn ledger is off or this source would not fit.
    /// The same vetoes and situation evidence apply.
    pub pre_ledger_rank: Option<usize>,
    /// 0-based final rank after fusion and packing.
    pub final_rank: usize,
    /// Cognitive dimensions that aligned with the query's epistemic target.
    pub matched_cognitive_dims: Vec<&'static str>,
    /// Strongest eligible question-to-reply transfer.
    pub reply_witness: Option<ReplyWitness>,
    /// Strongest cross-memory constellation witness, if this hit matched one.
    pub constellation_witness: Option<ConstellationHit>,
    /// Strongest ACR bridge witness, if this hit was reached by ACR.
    pub acr_witness: Option<AcrBridgeHit>,
    /// Strongest deterministic morphology/concept bridge witness, if any.
    pub concept_witness: Option<ConceptBridgeHit>,
    /// Non-empty when this hit would NOT have entered the pure-lexical baseline
    /// delivery at the same `(max_messages, max_bytes)` budget.
    pub rescued_by: Vec<HarmonyLayer>,
}

/// Query-level instrumentation showing which layers activated and how many
/// delivered hits each layer rescued beyond the lexical baseline.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HarmonyTelemetry {
    pub spectral_target_active: bool,
    pub spectral_target_dims: Vec<&'static str>,
    pub lexical_pool_size: usize,
    pub constellation_candidates: usize,
    pub acr_cross_candidates: usize,
    pub acr_episode_candidates: usize,
    pub concept_candidates: usize,
    pub exchange_candidates: usize,
    pub rescued_by_exchange: usize,
    pub ledger_vetoed: usize,
    pub rescued_count: usize,
    pub rescued_by_spectrogram: usize,
    pub rescued_by_constellation: usize,
    pub rescued_by_acr: usize,
    pub rescued_by_concept: usize,
    pub situation_candidates: usize,
    pub rescued_by_situation: usize,
}

/// Live authorized memories selected by Spectral Harmony, plus per-hit and
/// query-level instrumentation.
#[derive(Debug, Clone)]
pub struct HarmonyHits {
    pub hits: Vec<MemoryHit>,
    pub matches: Vec<HarmonyMatch>,
    pub telemetry: HarmonyTelemetry,
    pub reused_index: bool,
}

/// One candidate's pre-packing score breakdown for development diagnostics.
/// Contains only opaque memory keys and numeric scores (never raw text).
#[derive(Debug, Clone, serde::Serialize)]
pub struct FusionTraceEntry {
    pub key: String,
    pub fused: f64,
    pub lex: f64,
    pub exchange: f64,
    pub spec: f64,
    pub constellation: f64,
    pub acr: f64,
    pub concept: f64,
    pub ambient: f64,
    pub synergy: f64,
    pub cost: usize,
    pub direct_rank: Option<usize>,
    pub exchange_rank: Option<usize>,
    pub vetoed: bool,
    pub eligible: bool,
}

/// Development-only stage trace keyed by opaque memory IDs, capturing
/// candidate membership and rank across direct search, exchange search,
/// auxiliary channels, cross-channel fusion, and final packing.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct HarmonyStageTrace {
    /// Direct search (`lex_pool`) entries: `(key, score, own, meaning)`.
    pub direct: Vec<(String, f64, f64, f64)>,
    /// Exchange search (`exchange_hits`) entries: `(key, score, detail_multiplier)`.
    pub exchange: Vec<(String, f64, f64)>,
    pub constellation: Vec<String>,
    pub acr: Vec<String>,
    pub concept: Vec<String>,
    pub qa_transfer: Vec<String>,
    pub situation: Vec<String>,
    pub fusion: Vec<FusionTraceEntry>,
    pub packed: Vec<String>,
    pub packing_drops: Vec<(String, &'static str)>,
}

/// Additional work requested by an agent turn. Standalone search uses
/// the defaults. Supplied indexes always keep their own date and note options.
#[derive(Clone, Copy, Default)]
pub struct HarmonyTurnOptions<'a> {
    /// Opt in with the actual ordered observations. Outcomes are always read
    /// from this brain at this turn's clearance, clock, and active session.
    pub situation: Option<&'a [&'a str]>,
    pub event_dates: bool,
    pub isolate_notes: bool,
    pub include_graph: bool,
    /// Use the caller's turn multiplier instead of standalone trust.
    /// Apply it before packing and return the ledger for the caller's audit.
    pub defer_ledger: bool,
}

/// Read graph and ledger evidence once, at the search's clearance and clock.
pub struct HarmonyTurnResult {
    pub delivery: HarmonyHits,
    pub history: Option<SituationHistory>,
    pub graph: Option<RecallResult>,
    /// None when fusion did not need a ledger read. Only delivered keys
    /// may be reused by the caller for its outcome adjustments.
    pub outcomes: Option<HashMap<String, LedgerOutcomeSummary>>,
}

/// One deterministic cognitive milestone distilled from a raw episode,
/// cryptographically bound to its source memory key and content hash.
#[derive(Debug, Clone, PartialEq)]
pub struct ConsolidatedFact {
    pub source_key: String,
    pub source_content_hash: String,
    pub content: String,
    pub action_type: spectral_spectrogram::ActionType,
    pub cognitive_tags: Vec<&'static str>,
    pub salience: f64,
}

/// Provenance-bound deterministic distillation of a visible episode.
#[derive(Debug, Clone, PartialEq)]
pub struct EpisodeConsolidation {
    pub episode_id: String,
    pub source_count: usize,
    pub distilled: Vec<ConsolidatedFact>,
}

// Record gates on the hot path. Allocate the dimension names only for
// delivered memories, using the same profile and alignment as ranking.
#[derive(Clone, Copy, Default)]
struct MatchedCues {
    aligned: bool,
    mentioned_date: bool,
    observed_date: bool,
    relative_time: bool,
    belief_update: bool,
    qa_transfer: bool,
}

impl MatchedCues {
    fn names(
        self,
        target: &QuerySpectralTarget,
        index: &ConversationIndex,
        key: &str,
    ) -> Vec<&'static str> {
        let mut names = if self.aligned {
            index
                .slot_profile(key)
                .map(|profile| target.resonance(&profile).matched_dimensions)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        for (matched, name) in [
            (self.mentioned_date, "mentioned_date"),
            (self.observed_date, "observed_date"),
            (self.relative_time, "relative_time"),
            (self.belief_update, "belief_update"),
            (self.qa_transfer, "qa_transfer"),
        ] {
            if matched {
                names.push(name);
            }
        }
        names
    }
}

fn schema(err: anyhow::Error) -> Error {
    Error::from_read(err, |text| text)
}

impl Brain {
    /// Run unified Spectral Harmony retrieval over a scoped `ConversationIndex`
    /// (or the brain's kept index when `index` is `None`), fusing Lexical,
    /// Spectrography v2, Temporal-Landmark Constellation v2, Resonance-Gated ACR,
    /// Ambient Context, and Outcome Ledger vetoes.
    #[allow(clippy::too_many_arguments)]
    pub fn harmony_hits(
        &self,
        index: Option<&ConversationIndex>,
        query: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        config: &HarmonyConfig,
        max_messages: usize,
        max_bytes: usize,
    ) -> Result<HarmonyHits, Error> {
        Ok(self
            .harmony_turn(
                index,
                query,
                visibility,
                context,
                config,
                max_messages,
                max_bytes,
                HarmonyTurnOptions::default(),
            )?
            .delivery)
    }

    /// Run unified Spectral Harmony search and also capture a development-only
    /// stage trace of opaque keys, scores, and packing drop reasons.
    /// Produces the exact same hits and matches as [`Self::harmony_hits`].
    #[allow(clippy::too_many_arguments)]
    pub fn harmony_hits_traced(
        &self,
        index: Option<&ConversationIndex>,
        query: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        config: &HarmonyConfig,
        max_messages: usize,
        max_bytes: usize,
    ) -> Result<(HarmonyHits, HarmonyStageTrace), Error> {
        let view = self.evidence_revision()?;
        let revision = view.primary();
        let mut trace = HarmonyStageTrace::default();
        let mut search = |index: &ConversationIndex| {
            self.rank_harmony(
                index,
                query,
                visibility,
                context,
                config,
                max_messages,
                max_bytes,
                None,
                None,
                None,
                revision,
                Some(&mut trace),
            )
        };
        let delivery = if max_messages == 0 || max_bytes == 0 || query.trim().is_empty() {
            HarmonyHits {
                hits: Vec::new(),
                matches: Vec::new(),
                telemetry: HarmonyTelemetry::default(),
                reused_index: index.is_some(),
            }
        } else if let Some(index) = index {
            search(index)?
        } else {
            self.with_kept_index(
                visibility,
                context,
                ConversationCues {
                    speaker: true,
                    dates: false,
                    event_dates: false,
                    isolate_notes: false,
                },
                search,
            )?
        };
        view.verify(&self.sqlite).map_err(schema)?;
        Ok((delivery, trace))
    }

    /// Select the same scoped candidates as standalone Harmony search and
    /// share any requested graph or feedback evidence with the calling turn.
    #[allow(clippy::too_many_arguments)]
    pub fn harmony_turn(
        &self,
        index: Option<&ConversationIndex>,
        query: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        config: &HarmonyConfig,
        max_messages: usize,
        max_bytes: usize,
        options: HarmonyTurnOptions<'_>,
    ) -> Result<HarmonyTurnResult, Error> {
        let view = self.evidence_revision()?;
        let revision = view.primary();
        let history = options
            .situation
            .map(|steps| self.situation_history(steps, visibility, context))
            .transpose()?;
        let graph = if options.include_graph && !query.trim().is_empty() {
            Some(self.recall_graph_in_context(query, visibility, context)?)
        } else {
            None
        };
        let mut outcomes = None;
        let mut search = |index: &ConversationIndex| {
            self.rank_harmony(
                index,
                query,
                visibility,
                context,
                config,
                max_messages,
                max_bytes,
                graph.as_ref(),
                options.defer_ledger.then_some(&mut outcomes),
                history.as_ref(),
                revision,
                None,
            )
        };
        let delivery = if max_messages == 0 || max_bytes == 0 || query.trim().is_empty() {
            HarmonyHits {
                hits: Vec::new(),
                matches: Vec::new(),
                telemetry: HarmonyTelemetry::default(),
                reused_index: index.is_some(),
            }
        } else if let Some(index) = index {
            search(index)?
        } else {
            self.with_kept_index(
                visibility,
                context,
                ConversationCues {
                    speaker: true,
                    dates: false,
                    event_dates: options.event_dates,
                    isolate_notes: options.isolate_notes,
                },
                search,
            )?
        };
        view.verify(&self.sqlite).map_err(schema)?;
        Ok(HarmonyTurnResult {
            delivery,
            graph,
            outcomes,
            history,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn rank_harmony(
        &self,
        supplied: &ConversationIndex,
        query: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        config: &HarmonyConfig,
        max_messages: usize,
        max_bytes: usize,
        graph: Option<&RecallResult>,
        deferred: Option<&mut Option<HashMap<String, LedgerOutcomeSummary>>>,
        history: Option<&SituationHistory>,
        revision: (u64, i64),
        mut trace: Option<&mut HarmonyStageTrace>,
    ) -> Result<HarmonyHits, Error> {
        let owned_index;
        let reused_index;
        let idx: &ConversationIndex = if supplied.visibility() == visibility
            && self
                .sqlite
                .conversation_index_is_current(supplied, visibility, context.now)
                .map_err(schema)?
        {
            reused_index = true;
            supplied
        } else if supplied.visibility() == visibility {
            let mut copy = supplied.clone();
            self.refresh_conversation_index(&mut copy, context)?;
            reused_index = false;
            owned_index = copy;
            &owned_index
        } else {
            let mut fresh = self.conversation_index(visibility, context, None)?;
            fresh.set_speaker_cue(supplied.has_speaker_cue());
            fresh.set_date_cue(supplied.has_date_cue());
            fresh.set_event_date_cue(supplied.has_event_date_cue());
            fresh.set_isolate_notes(supplied.has_isolate_notes());
            reused_index = false;
            owned_index = fresh;
            &owned_index
        };

        let scoped = self
            .sqlite
            .prior_conversations(idx, context.now, context.session_id.as_deref())
            .map_err(schema)?;
        let idx = scoped.as_ref().unwrap_or(idx);

        if !(0.0..=1.0).contains(&config.exchange_share)
            || (config.exchange_share > 0.0 && config.selection != EvidenceSelection::UserMessages)
        {
            return Err(Error::Schema(
                "exchange_share must be between zero and one and requires UserMessages when active"
                    .into(),
            ));
        }

        if [
            config.lexical_weight,
            config.spectrogram_weight,
            config.constellation_weight,
            config.acr_weight,
            config.concept_weight,
            config.ambient_weight,
        ]
        .iter()
        .any(|w| !w.is_finite() || *w < 0.0)
        {
            return Err(Error::Schema(
                "Harmony channel weights must be finite and nonnegative".into(),
            ));
        }

        // Fast path when all first-generation layers are disabled: pure lexical parity
        // (avoids calling idx.search twice).
        if config.exchange_share == 0.0
            && config.lexical_weight == 1.0
            && !config.enable_spectrogram
            && !config.enable_constellation
            && !config.enable_acr
            && !config.enable_concept_bridge
            && !config.enable_ambient
            && !config.enable_episode_diversity
            && !config.enable_ledger_veto
            && deferred.is_none()
            && history.is_none_or(|h| h.exact.is_empty() && h.similar.is_empty())
        {
            let picked = idx
                .candidate_pool(
                    &ConversationQuery::new(query),
                    max_messages,
                    max_bytes,
                    0,
                    config.selection,
                )
                .map_err(schema)?;
            let keys: Vec<&str> = picked.iter().map(|m| m.key.as_str()).collect();
            if let Some(t) = trace.as_deref_mut() {
                t.direct = picked
                    .iter()
                    .map(|m| (m.key.clone(), m.score(), m.own, m.meaning))
                    .collect();
                t.fusion = picked
                    .iter()
                    .enumerate()
                    .map(|(i, m)| FusionTraceEntry {
                        key: m.key.clone(),
                        fused: m.score(),
                        lex: m.score(),
                        exchange: 0.0,
                        spec: 0.0,
                        constellation: 0.0,
                        acr: 0.0,
                        concept: 0.0,
                        ambient: 0.0,
                        synergy: 1.0,
                        cost: idx.byte_cost(&m.key).unwrap_or(0),
                        direct_rank: Some(i),
                        exchange_rank: None,
                        vetoed: false,
                        eligible: true,
                    })
                    .collect();
                t.packed = keys.iter().map(|&k| k.to_owned()).collect();
            }
            let hits = self
                .sqlite
                .promoted_review_hits(&keys, visibility, context.now, revision)
                .map_err(schema)?;
            let matches = picked
                .iter()
                .enumerate()
                .map(|(i, m)| HarmonyMatch {
                    key: m.key.clone(),
                    fused_score: m.score(),
                    lexical_score: m.score(),
                    exchange_score: 0.0,
                    exchange_witness: None,
                    spectrogram_score: 0.0,
                    constellation_score: 0.0,
                    acr_score: 0.0,
                    concept_score: 0.0,
                    ambient_score: 0.0,
                    situation: None,
                    withheld: None,
                    lexical_rank: Some(i),
                    pre_ledger_rank: None,
                    final_rank: i,
                    matched_cognitive_dims: Vec::new(),
                    reply_witness: None,
                    constellation_witness: None,
                    acr_witness: None,
                    concept_witness: None,
                    rescued_by: Vec::new(),
                })
                .collect();
            return Ok(HarmonyHits {
                hits,
                matches,
                telemetry: HarmonyTelemetry {
                    lexical_pool_size: picked.len(),
                    ..Default::default()
                },
                reused_index,
            });
        }

        // 1. Lexical baseline pool (wider than max_messages so deep evidence can be rescued).
        let pool_depth = config.lexical_pool.max(max_messages);
        let mut prepared = ConversationQuery::new(query);
        if config.exchange_share > 0.0 {
            // No anonymous neighbor or whole-episode score can substitute
            // for a checked reply. Direct matches remain independently visible.
            prepared = prepared.direct_only();
            if config.prefer_details {
                prepared = prepared.with_echoed_details();
            }
            if config.prefer_clarifications {
                prepared = prepared.with_clarifications();
            }
            if config.prefer_tool_followups {
                prepared = prepared.with_tool_followups();
            }
            if config.prefer_exchange_bm25 {
                prepared = prepared.with_exchange_bm25();
            }
            if config.vector_debias_components > 0 {
                prepared = prepared.with_vector_debias(config.vector_debias_components);
            }
            if let Some(cue) = &context.operation {
                prepared = prepared.with_operation(cue);
            }
        }
        let mut priors = Vec::new();
        if let Some(history) = history {
            // By place, a window row with a rejection of its own is only a
            // candidate. It counts if a later use here is proved below.
            situation_candidates(history, config.judge_by_place, |key, prior| {
                if idx.evidence_digest(key, config.selection).is_some() {
                    priors.push((key, prior));
                }
            });
        }
        let check_vetoes = config.enable_ledger_veto || !priors.is_empty();
        let check_ledger = check_vetoes || deferred.is_some();
        // Disputes must be known before lexical propagation. The partial
        // outcome index restricts this read to explicit rejections.
        let rejected = if config.enable_ledger_veto && config.lexical_weight > 0.0 {
            self.sqlite
                .disputed_source_keys(visibility, context.now, context.session_id.as_deref())
                .map_err(schema)?
        } else {
            HashSet::new()
        };
        if !rejected.is_empty() {
            prepared = prepared.without_donors(&rejected);
        }
        let (lex_pool, exchange_hits, exchange_direct) = if config.exchange_share > 0.0
            && config.lexical_weight > 0.0
        {
            if config.align_exchange_fusion {
                idx.exchange_candidates_with_direct(
                    &prepared,
                    max_messages,
                    max_bytes,
                    pool_depth,
                    &rejected,
                )
                .map_err(schema)?
            } else {
                let (direct, exchanges) = idx
                    .exchange_candidates(&prepared, max_messages, max_bytes, pool_depth, &rejected)
                    .map_err(schema)?;
                (direct, exchanges, HashMap::new())
            }
        } else {
            let direct = idx
                .candidate_pool(
                    &prepared,
                    max_messages,
                    max_bytes,
                    pool_depth,
                    config.selection,
                )
                .map_err(schema)?;
            (direct, Vec::new(), HashMap::new())
        };

        // Lexical matches form the prefix of the candidate array. Resolve
        // their scoped metadata once for ACR, reply transfer and packing.
        let mut sources = Vec::with_capacity(lex_pool.len());
        for hit in &lex_pool {
            sources.push(
                idx.indexed_message(&hit.key)
                    .expect("indexed lexical match"),
            );
        }

        // Compute baseline delivery set directly from lex_pool in O(pool_depth)
        // (avoids calling idx.search a second time on every Harmony query).
        // Storage is bounded by actual candidates even for an unlimited request.
        let mut baseline_selected = vec![false; lex_pool.len()];
        {
            let mut base_room = max_bytes;
            let mut base_count = 0;
            for (rank, source) in sources.iter().enumerate() {
                if base_count >= max_messages || base_room == 0 {
                    break;
                }
                let cost = source.cost;
                if cost > base_room {
                    continue;
                }
                base_room -= cost;
                baseline_selected[rank] = true;
                base_count += 1;
            }
        }

        // 2. Constellation Fingerprinting v3 (in-memory split-evidence landmark pairs
        // + optional persisted SQLite landmark constellations across restarts).
        let mut constellation_hits = if config.enable_constellation {
            idx.constellation_probe_prepared(
                &prepared,
                config.constellation_max_gap,
                config.constellation_limit,
            )
            .map_err(schema)?
        } else {
            Vec::new()
        };
        // Persisted pairs describe the unfiltered transcript. When the
        // session cuts a gap, use only the live probe above.
        if config.enable_constellation && scoped.is_none() {
            constellation_hits.extend(
                self.sqlite
                    .indexed_landmark_hits(
                        idx,
                        &prepared,
                        context.now,
                        config.constellation_max_gap,
                        config.constellation_limit,
                    )
                    .map_err(schema)?,
            );
        }

        // 3. Cognitive-Guided ACR v4 structural & distributional bridging:
        //    select top lexically-grounded seeds weighted by declarative
        //    assertiveness & target-speaker polarity so bare questions and
        //    verbose off-speaker essays do not dilute rare bridges or PMI.
        let align = idx.speaker_alignment(query);
        let lex_spk_align: Vec<_> = lex_pool.iter().map(|m| align(&m.key)).collect();
        let seed_pool = if config.enable_acr && !lex_pool.is_empty() && config.acr_seeds > 0 {
            let top_lex = lex_pool[0].score();
            let seed_floor = top_lex * 0.25;
            let mut scored_seeds: Vec<(f64, usize, &str)> = lex_pool
                .iter()
                .enumerate()
                .filter(|(_, m)| m.own + m.meaning > 0.0 && m.score() >= seed_floor)
                .map(|(li, m)| {
                    let prof = sources[li].profile();
                    let cog_w = if prof.is_question || prof.assertiveness <= 0.20 {
                        0.55
                    } else {
                        1.0
                    };
                    let spk_w = if lex_spk_align[li] == Some(false) {
                        0.45
                    } else {
                        1.0
                    };
                    (m.score() * cog_w * spk_w, li, m.key.as_str())
                })
                .collect();
            scored_seeds.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            if scored_seeds.is_empty() {
                lex_pool
                    .iter()
                    .take(5)
                    .map(|m| m.key.as_str())
                    .collect::<Vec<_>>()
            } else {
                scored_seeds.into_iter().map(|(_, _, k)| k).collect()
            }
        } else {
            Vec::new()
        };
        let probe = |keys: &[&str]| {
            if keys.is_empty() {
                return Ok(Vec::new());
            }
            idx.acr_from_index(
                &prepared,
                keys,
                config.acr_max_bridges,
                config.acr_cross_limit,
                config.acr_episode_gap,
                |missing| {
                    self.sqlite
                        .candidate_texts(missing, visibility, context.now, revision)
                },
            )
            .map_err(schema)
        };
        let first_seeds = &seed_pool[..seed_pool.len().min(config.acr_seeds)];
        let mut acr_hits = probe(first_seeds)?;
        let mut graph_hits = Vec::new();

        // Graph-Assisted ACR: 1-cycle no-op when ontology is empty; when the brain
        // carries structured knowledge-graph triples, surface visible provenance
        // documents linked within 2 hops of query entities.
        if config.enable_acr && !self.ontology.entities.is_empty() {
            let standalone = if graph.is_none() {
                Some(self.recall_graph_in_context(query, visibility, context)?)
            } else {
                None
            };
            if let Some(recalled) = graph.or(standalone.as_ref()) {
                // A standalone document attests to bytes, not a key. A
                // memory extraction can name only its own live occurrence.
                let digests: Vec<_> = recalled
                    .neighborhood
                    .documents
                    .iter()
                    .map(|doc| doc.id)
                    .collect();
                let mut keys = idx.keys_for_digests(&digests);
                for (edge, source) in recalled.triples.iter().zip(&recalled.triple_sources) {
                    if let (Some(key), Some(digest)) = (source, edge.source_doc_id.as_ref()) {
                        if idx.evidence_digest(key, config.selection) == Some(digest) {
                            keys.push(key.clone());
                        }
                    }
                }
                keys.sort_unstable();
                keys.dedup();
                for key in keys {
                    graph_hits.push(AcrBridgeHit {
                        key,
                        score: 0.78,
                        bridge_terms: vec!["knowledge_graph".to_owned()],
                        seed_key: String::new(),
                        via_key: None,
                        kind: AcrBridgeKind::GraphDocument,
                    });
                }
            }
        }

        // 3b. Deterministic irregular-morphology & directional concept-lattice probe
        // (zero-LLM, zero-neural, strictly speaker-gated & declarative-only).
        let concept_hits = if config.enable_concept_bridge && config.concept_limit > 0 {
            idx.concept_bridge_probe_prepared(&prepared, config.concept_limit)
                .map_err(schema)?
        } else {
            Vec::new()
        };

        // All other engines join the lexical prefix or append one
        // message. Never resolve a position against another snapshot.
        let mut key_order: Vec<_> = sources.iter().map(|s| s.key()).collect();
        let mut key_to_idx: HashMap<&str, usize> = key_order
            .iter()
            .enumerate()
            .map(|(rank, &key)| (key, rank))
            .collect();
        debug_assert_eq!(key_to_idx.len(), key_order.len());
        let mut register = |key: &str, sources: &mut Vec<_>| -> usize {
            if let Some(&i) = key_to_idx.get(key) {
                return i;
            }
            let i = key_order.len();
            let source = idx
                .indexed_message(key)
                .expect("scoped candidate belongs to this index");
            sources.push(source);
            key_order.push(source.key());
            key_to_idx.insert(source.key(), i);
            i
        };

        let lexical_own = |ci: usize| lex_pool.get(ci).map_or(0.0, |m| m.own + m.meaning);

        // Cognitive Q->A Resonance Transfer registration: when a top lexical
        // candidate is a bare non-factual question / phatic prompt and the user
        // isn't asking about a question, register its immediate concise
        // declarative reply (`pos + 1`) — NEVER transferring out of a target-
        // speaker turn onto a non-target speaker or an oversized essay.
        let target = QuerySpectralTarget::from_query(query);
        let mut qa_damp = vec![1.0; lex_pool.len()];
        let mut reply_edges = Vec::new();
        if config.enable_spectrogram && !target.wants_question {
            let reply_byte_cap = if max_bytes < usize::MAX {
                (max_bytes / 3).min(900)
            } else {
                900
            };
            for (li, m) in lex_pool.iter().enumerate() {
                let prof = sources[li].profile();
                let src_align = lex_spk_align[li];
                if prof.is_question {
                    // Look at immediate reply (`pos + 1`), or `pos + 2` if `pos + 1`
                    // is itself a clarifying question or short phatic acknowledgement.
                    let mut reply = idx.next_in_conversation(&m.key);
                    let mut via = None;
                    if let Some((k1, p1, f1)) = reply {
                        if f1 && (p1.is_question || p1.assertiveness <= 0.22) {
                            if let Some((k2, p2, f2)) = idx.next_in_conversation(k1) {
                                if f2 && !p2.is_question && p2.assertiveness >= 0.45 {
                                    via = Some(k1);
                                    reply = Some((k2, p2, f2));
                                }
                            }
                        }
                    }
                    let mut blocked_off_target = false;
                    if let Some((next_key, next_prof, follows)) = reply
                        .filter(|(key, _, _)| idx.evidence_digest(key, config.selection).is_some())
                    {
                        let reply_align = align(next_key);
                        let next_bytes = idx.byte_cost(next_key).unwrap_or(usize::MAX);
                        if src_align == Some(true) && reply_align == Some(false) {
                            // Never invert a target-speaker turn (e.g. User asking a
                            // question) into a non-target reply (e.g. Assistant essay).
                            blocked_off_target = true;
                        } else if follows
                            && !next_prof.is_question
                            && next_prof.assertiveness >= 0.45
                            && next_bytes <= reply_byte_cap
                        {
                            let next_ci = register(next_key, &mut sources);
                            let transfer = 0.34 * m.score() * config.lexical_weight;
                            reply_edges.push((li, next_ci, transfer, next_key, via));
                        }
                    }
                    if !blocked_off_target {
                        // Only apply the stronger discount if the ledger
                        // actually permits support to reach the reply.
                        qa_damp[li] = 0.88;
                    }
                } else if prof.assertiveness <= 0.20 {
                    // Pure phatic filler ("Thanks!", "Sounds good!").
                    qa_damp[li] = 0.78;
                }
            }
        }

        // Read the whole prospective evidence set, including non-deliverable
        // intermediate steps, in one snapshot. A contributor can affect a
        // rare term, PMI, consensus or truncation without being named as the
        // strongest seed. In that case recompute with only clean seeds.
        let read_ledger = |bridges: &[AcrBridgeHit]| {
            if !check_ledger {
                return Ok(HashMap::new());
            }
            let mut keys: Vec<_> = lex_pool.iter().map(|m| m.key.as_str()).collect();
            for &(_, _, _, next, via) in &reply_edges {
                keys.push(next);
                keys.extend(via);
            }
            for hit in &constellation_hits {
                keys.push(hit.key.as_str());
                keys.push(hit.partner_key.as_str());
            }
            for hit in bridges.iter().chain(&graph_hits) {
                keys.push(hit.key.as_str());
                keys.extend(hit.via_key.as_deref());
            }
            keys.extend(concept_hits.iter().map(|hit| hit.key.as_str()));
            for hit in &exchange_hits {
                keys.push(&hit.key);
                keys.extend(hit.reply_keys());
            }
            keys.extend(priors.iter().map(|&(key, _)| key));
            if deferred.is_some() {
                return self.ledger_outcomes_for_keys(&keys, visibility, context);
            }
            // Three uses earn the full bonus, and a precedent only needs as
            // many as it counts itself. No score depends on more.
            let counted = priors.iter().map(|(_, prior)| prior.used_sessions);
            let enough = counted.max().unwrap_or(0).max(3);
            self.flush_turn_deliveries()?;
            let session = context.session_id.as_deref();
            self.sqlite
                .ledger_verdicts_for_keys(&keys, visibility, context.now, session, enough)
                .map_err(schema)
        };
        let mut ledger_outcomes = read_ledger(&acr_hits)?;
        let disputed_in = |ledger: &HashMap<String, LedgerOutcomeSummary>, key: &str| {
            check_vetoes
                && ledger
                    .get(key)
                    .is_some_and(|s| s.wrong_sessions != 0 || s.mixed_sessions != 0)
        };
        if first_seeds.iter().any(|k| disputed_in(&ledger_outcomes, k)) {
            let clean: Vec<_> = seed_pool
                .iter()
                .copied()
                .filter(|k| !disputed_in(&ledger_outcomes, k))
                .take(config.acr_seeds)
                .collect();
            acr_hits = probe(&clean)?;
            // A different bridge may have crossed the cutoff. Its own status
            // and every contributor must agree in a single final snapshot.
            let checked = read_ledger(&acr_hits)?;
            if seed_pool
                .iter()
                .any(|k| disputed_in(&ledger_outcomes, k) != disputed_in(&checked, k))
            {
                return Err(Error::Changed(
                    "feedback changed while selecting bridge sources".into(),
                ));
            }
            ledger_outcomes = checked;
        }
        let disputed = |key: &str| disputed_in(&ledger_outcomes, key);
        let eligible = |key: &str| {
            config.selection == EvidenceSelection::All
                || idx.evidence_digest(key, config.selection).is_some()
        };
        let mut const_info: HashMap<usize, ConstellationHit> = HashMap::new();
        for hit in constellation_hits {
            if eligible(&hit.key) && !disputed(&hit.partner_key) {
                let ci = register(&hit.key, &mut sources);
                const_info.entry(ci).or_insert(hit);
            }
        }
        let mut acr_info: HashMap<usize, AcrBridgeHit> = HashMap::new();
        let mut acr_cross_count = 0usize;
        let mut acr_ep_count = 0usize;
        for hit in acr_hits.into_iter().chain(graph_hits) {
            if !eligible(&hit.key)
                || hit.via_key.as_deref().is_some_and(disputed)
                || (hit.kind != AcrBridgeKind::GraphDocument && disputed(&hit.seed_key))
            {
                continue;
            }
            match hit.kind {
                AcrBridgeKind::CrossSessionBridge
                | AcrBridgeKind::DistributionalPmi
                | AcrBridgeKind::GraphDocument => acr_cross_count += 1,
                AcrBridgeKind::EpisodeMidRange { .. } => acr_ep_count += 1,
            }
            let ci = register(&hit.key, &mut sources);
            if acr_info.get(&ci).is_none_or(|prev| hit.score > prev.score) {
                acr_info.insert(ci, hit);
            }
        }
        let mut concept_info: HashMap<usize, ConceptBridgeHit> = HashMap::new();
        for hit in concept_hits {
            if !eligible(&hit.key) {
                continue;
            }
            let ci = register(&hit.key, &mut sources);
            if concept_info
                .get(&ci)
                .is_none_or(|prev| hit.score > prev.score)
            {
                concept_info.insert(ci, hit);
            }
        }
        let mut exchange_info = HashMap::new();
        let mut exchange_ranks: HashMap<usize, usize> = HashMap::new();
        let exchange_best = exchange_hits.first().map_or(0.0, |hit| {
            // Do not undo the floor on the scale of weak cosine evidence.
            if hit.similarity.is_some() {
                hit.score.max(1.0)
            } else {
                hit.score
            }
        });
        if let Some(t) = trace.as_deref_mut() {
            t.direct = lex_pool
                .iter()
                .map(|m| (m.key.clone(), m.score(), m.own, m.meaning))
                .collect();
            t.exchange = exchange_hits
                .iter()
                .map(|h| (h.key.clone(), h.score, h.detail_multiplier()))
                .collect();
        }
        for (ex_rank, hit) in exchange_hits.into_iter().enumerate() {
            if disputed(&hit.key) || hit.reply_keys().any(disputed) {
                return Err(Error::Changed(
                    "feedback changed while selecting exchange evidence".into(),
                ));
            }
            let ci = register(&hit.key, &mut sources);
            if trace.is_some() {
                exchange_ranks.insert(ci, ex_rank);
            }
            exchange_info.insert(ci, hit);
        }
        // No observed exchange leaves the full weight with the source
        // itself. Do not fall back to anonymous neighbors.
        let exchange_share = if exchange_best > 0.0 {
            config.exchange_share
        } else {
            0.0
        };
        let mut support = HashMap::new();
        for (key, prior) in priors {
            support.insert(register(key, &mut sources), prior);
        }
        if key_order.is_empty() {
            return Ok(HarmonyHits {
                hits: Vec::new(),
                matches: Vec::new(),
                telemetry: HarmonyTelemetry::default(),
                reused_index,
            });
        }
        let key_refs = key_order.as_slice();
        let mut cand_speaker_align = lex_spk_align;
        cand_speaker_align.extend(key_refs[lex_pool.len()..].iter().copied().map(align));
        let vetoes: Vec<_> = key_refs.iter().map(|k| disputed(k)).collect();

        // Preserve the strongest actual path and veto every dependency.
        let mut qa_transfer = vec![0.0_f64; key_refs.len()];
        let mut qa_path = vec![None; key_refs.len()];
        for (from, to, amount, _, via) in reply_edges {
            if !vetoes[from] && !vetoes[to] && !via.is_some_and(disputed) && amount > 0.0 {
                qa_damp[from] = 0.68;
                if amount > qa_transfer[to] {
                    qa_transfer[to] = amount;
                    qa_path[to] = Some((from, via));
                }
            }
        }

        // Use a record only if it accounts for exactly the rejecting sessions
        // of the global read. Otherwise the veto stands everywhere.
        let mut records = HashMap::new();
        if let Some(history) = history.filter(|_| config.judge_by_place) {
            let held: Vec<&str> = key_refs
                .iter()
                .zip(&vetoes)
                .filter_map(|(key, veto)| veto.then_some(*key))
                .collect();
            records = self
                .sqlite
                .dispute_records(
                    &held,
                    &history.key,
                    visibility,
                    context.now,
                    context.session_id.as_deref(),
                )
                .map_err(schema)?;
            records.retain(|key, r| {
                ledger_outcomes
                    .get(key.as_str())
                    .is_some_and(|s| s.wrong_sessions + s.mixed_sessions == r.here + r.elsewhere)
            });
        }
        let mut withheld = HashMap::new();
        // Clean uses here of each source one unanswered report keeps down.
        let mut suspended: Vec<(usize, usize)> = Vec::new();
        if config.judge_by_place {
            for (&ci, prior) in support.iter_mut() {
                let Some(r) = records.get(key_refs[ci]).filter(|_| vetoes[ci]) else {
                    continue;
                };
                // A session that used the source here and rejected it anywhere
                // is a rejecting session. It is not a use as well.
                let (used, later, required) = match prior.basis {
                    SituationBasis::Exact => (r.used_exact, r.later_exact, 1),
                    SituationBasis::Template => (r.used_template, r.later_template, 2),
                };
                if used >= required && (r.here == 0 || later > 0) {
                    prior.used_sessions = prior.used_sessions.min(used);
                    prior.disputed_elsewhere = r.elsewhere;
                    prior.disputed_here = r.here;
                } else {
                    if used >= required && r.here_unanswered == 1 {
                        suspended.push((used, ci));
                    }
                    withheld.insert(
                        ci,
                        WithheldSupport {
                            basis: prior.basis,
                            used_sessions: prior.used_sessions,
                            rejected_here: r.here,
                            rejected_elsewhere: r.elsewhere,
                            witness: r.witness.clone(),
                            kept_in_view: false,
                        },
                    );
                }
            }
        }

        // Even a lexical-only ablation cannot activate a disputed precedent.
        // Cross-check current version, audience and clock with the global
        // read. Do not count its positive reports a second time.
        support.retain(|&ci, prior| {
            (!vetoes[ci] || prior.disputed_elsewhere + prior.disputed_here > 0)
                && ledger_outcomes
                    .get(key_refs[ci])
                    .is_some_and(|s| s.used_sessions >= prior.used_sessions)
        });

        // Load candidate wings from SQLite ONLY when ambient context is actually active.
        let activity_wings: HashSet<&str> = context
            .recent_activity
            .iter()
            .filter_map(|e| e.wing.as_deref())
            .collect();
        let ambient_active =
            config.enable_ambient && (context.focus_wing.is_some() || !activity_wings.is_empty());
        let wings = if ambient_active {
            self.sqlite
                .candidate_wings(key_refs, visibility, context.now, revision)
                .map_err(schema)?
        } else {
            Vec::new()
        };

        // Bi-temporal mentioned-date, conservative observation-date, and relative
        // temporal-window alignment (0 cost when query names no calendar/relative period).
        let mentioned_date_hits = if config.enable_spectrogram {
            idx.mentioned_date_matches_prepared(&prepared, key_refs)
        } else {
            HashSet::new()
        };
        let observed_date_hits = if config.enable_spectrogram {
            idx.observed_date_matches_prepared(&prepared, key_refs)
        } else {
            HashSet::new()
        };
        let relative_time_scores = if config.enable_spectrogram {
            idx.relative_time_window_scores_prepared(&prepared, context.now, key_refs)
        } else {
            vec![0.0_f64; key_refs.len()]
        };

        // Distinctive query-facet bitmasks for cross-turn episode harmonic synergy
        // and submodular multi-facet coverage reranking (zero overhead on simple
        // single-facet queries or lexical-only control).
        let facet_coverage = if config.enable_episode_diversity {
            let extra_concept_terms: Vec<(usize, &str)> = concept_info
                .iter()
                .map(|(&ci, ch)| (ci, ch.query_term.as_str()))
                .collect();
            idx.query_facet_coverage_prepared(&prepared, key_refs, &extra_concept_terms)
                .map_err(schema)?
        } else {
            spectral_ingest::document::QueryFacetCoverage::default()
        };

        // Cross-session belief-update detection: when the query asks about current
        // state or change (`target.change > 0.0`), identify the newest assertive
        // lexically grounded state-transition turn per speaker so superseding updates
        // rise to rank #1 while preserving earlier turns as provenance context.
        let mut newest_change_by_speaker: HashMap<
            Option<usize>,
            (chrono::DateTime<chrono::Utc>, usize),
        > = HashMap::new();
        let mut speaker_has_older_session: HashMap<Option<usize>, bool> = HashMap::new();
        if config.enable_spectrogram && target.change > 0.0 {
            for (ci, source) in sources.iter().enumerate() {
                if vetoes[ci] {
                    continue;
                }
                let lex_own = lexical_own(ci);
                if lex_own <= 0.0 {
                    continue;
                }
                let prof = source.profile();
                let Some(at) = source.observed_at() else {
                    continue;
                };
                let spk = source.speaker();
                if !prof.is_question && prof.assertiveness >= 0.45 && prof.change_signal >= 0.35 {
                    newest_change_by_speaker
                        .entry(spk)
                        .and_modify(|prev| {
                            if at > prev.0 {
                                *prev = (at, ci);
                            }
                        })
                        .or_insert((at, ci));
                }
            }
            if !newest_change_by_speaker.is_empty() {
                for (ci, source) in sources.iter().enumerate() {
                    if vetoes[ci] || lexical_own(ci) <= 0.0 {
                        continue;
                    }
                    let spk = source.speaker();
                    if let (Some(&(new_at, new_ci)), Some(at)) =
                        (newest_change_by_speaker.get(&spk), source.observed_at())
                    {
                        if at < new_at && source.episode != sources[new_ci].episode {
                            speaker_has_older_session.insert(spk, true);
                        }
                    }
                }
            }
        }
        let superseding_change_cis: HashSet<usize> = newest_change_by_speaker
            .into_iter()
            .filter_map(|(spk, (_, ci))| {
                speaker_has_older_session
                    .get(&spk)
                    .copied()
                    .unwrap_or(false)
                    .then_some(ci)
            })
            .collect();

        // 4. Pure in-memory Spectrography v3 + Constellation v3 + ACR v4 + Concept Bridge
        // scoring using precomputed `Slot.profile` (zero per-query text fetches!).
        let n_cand = key_order.len();
        let mut spec_scores = vec![0.0_f64; n_cand];
        let mut spec_dims = vec![MatchedCues::default(); n_cand];
        let mut acr_gated = vec![0.0_f64; n_cand];
        let mut const_scores = vec![0.0_f64; n_cand];
        let mut concept_scores = vec![0.0_f64; n_cand];
        let mut concept_is_morph = vec![false; n_cand];
        let mut ambient_scores = vec![0.0_f64; n_cand];
        let mut cand_assertive = vec![false; n_cand];

        for (ci, source) in sources.iter().enumerate() {
            let prof = source.profile();
            let vetoed = vetoes[ci];
            cand_assertive[ci] = !prof.is_question && prof.assertiveness >= 0.50;

            if config.enable_constellation && !vetoed {
                if let Some(ch) = const_info.get(&ci) {
                    if prof.assertiveness >= 0.45 {
                        const_scores[ci] = ch.score * f64::from(prof.assertiveness);
                    }
                }
            }

            if config.enable_concept_bridge && !vetoed {
                if let Some(ch) = concept_info.get(&ci) {
                    if !prof.is_question && prof.assertiveness >= 0.45 {
                        concept_scores[ci] = ch.score * f64::from(prof.assertiveness);
                        concept_is_morph[ci] = ch.is_morphology;
                    }
                }
            }

            let acr = if config.enable_acr && !vetoed {
                acr_info.get(&ci)
            } else {
                None
            };
            let inspect_profile =
                config.enable_spectrogram && !vetoed && prof.assertiveness >= 0.45;
            let spec_sig = if target.active && (acr.is_some() || inspect_profile) {
                target.resonance_score(prof)
            } else {
                0.0
            };
            if let Some(ah) = acr {
                match ah.kind {
                    AcrBridgeKind::CrossSessionBridge | AcrBridgeKind::GraphDocument => {
                        if prof.assertiveness >= 0.45 {
                            let gate = f64::from(prof.assertiveness)
                                * if target.active {
                                    0.45 + 0.55 * spec_sig
                                } else {
                                    1.0
                                };
                            acr_gated[ci] = ah.score * gate;
                        }
                    }
                    AcrBridgeKind::DistributionalPmi => {
                        if !prof.is_question && prof.assertiveness >= 0.50 {
                            let gate = f64::from(prof.assertiveness)
                                * if target.active {
                                    0.55 + 0.45 * spec_sig
                                } else {
                                    1.0
                                };
                            acr_gated[ci] = 0.72 * ah.score * gate;
                        }
                    }
                    AcrBridgeKind::EpisodeMidRange { .. } => {
                        if target.active && spec_sig >= 0.45 && prof.assertiveness >= 0.55 {
                            acr_gated[ci] =
                                0.65 * ah.score * spec_sig * f64::from(prof.assertiveness);
                        }
                    }
                }
            }

            if inspect_profile {
                if spec_sig >= 0.18 {
                    spec_scores[ci] = spec_sig;
                    spec_dims[ci].aligned = true;
                }
                if mentioned_date_hits.contains(&ci) {
                    spec_scores[ci] = (spec_scores[ci] + 0.55).min(1.0);
                    spec_dims[ci].mentioned_date = true;
                }
                if observed_date_hits.contains(&ci) {
                    let topically_grounded = lexical_own(ci) > 0.0
                        || const_scores[ci] > 0.0
                        || acr_gated[ci] > 0.0
                        || concept_scores[ci] > 0.0;
                    if topically_grounded {
                        spec_scores[ci] = (spec_scores[ci] + 0.30).min(1.0);
                        spec_dims[ci].observed_date = true;
                    }
                }
                if relative_time_scores[ci] > 0.0 {
                    let topically_grounded = lexical_own(ci) > 0.0
                        || const_scores[ci] > 0.0
                        || acr_gated[ci] > 0.0
                        || concept_scores[ci] > 0.0;
                    if topically_grounded {
                        spec_scores[ci] =
                            (spec_scores[ci] + 0.34 * relative_time_scores[ci]).min(1.0);
                        spec_dims[ci].relative_time = true;
                    }
                }
                if superseding_change_cis.contains(&ci) {
                    spec_scores[ci] =
                        (spec_scores[ci] + 0.40 * f64::from(prof.change_signal)).min(1.0);
                    spec_dims[ci].belief_update = true;
                }
            }

            if ambient_active && !vetoed {
                if let Some(wing) = wings[ci].as_deref() {
                    if context.focus_wing.as_deref() == Some(wing) {
                        ambient_scores[ci] = 1.0;
                    } else if activity_wings.contains(wing) {
                        ambient_scores[ci] = 0.7;
                    }
                }
            }
        }

        // 5. Two-pass Score-Floor-Calibrated Harmonic Fusion:
        //    Pass 5a computes Lexical + Spectrography v4 + Constellation v4 and
        //    measures the empirical top-pool lexical score inflation factor so
        //    Pass 5b keeps ACR v4 and Concept Bridge rescues calibrated against
        //    the true active score floor (preventing layer-stacking interference).
        let lex_anchor = lex_pool
            .first()
            .map_or(1.0, |m| m.score() * config.lexical_weight)
            .max(0.25);
        let exchange_anchor =
            lex_pool.first().map_or(1.0, |m| m.score()).max(0.25) * config.lexical_weight;
        let mut lex_eff = vec![0.0_f64; n_cand];
        let mut exchange_contrib = vec![0.0_f64; if exchange_share > 0.0 { n_cand } else { 0 }];
        let mut spec_raw = vec![0.0_f64; n_cand];
        let mut const_raw = vec![0.0_f64; n_cand];
        let mut fused = vec![0.0_f64; n_cand];
        let mut spec_contrib = vec![0.0_f64; n_cand];
        let mut const_contrib = vec![0.0_f64; n_cand];
        let mut acr_contrib = vec![0.0_f64; n_cand];
        let mut concept_contrib = vec![0.0_f64; n_cand];
        let mut amb_contrib = vec![0.0_f64; n_cand];

        let mut floor_lex_sum = 0.0_f64;
        let mut floor_inflated_sum = 0.0_f64;

        for ci in 0..n_cand {
            let key = key_order[ci];
            let direct_match = lex_pool.get(ci).or_else(|| exchange_direct.get(key));
            let (lex_rank_opt, raw_lex, lex_own) = direct_match.map_or((None, 0.0, 0.0), |m| {
                (
                    (ci < lex_pool.len()).then_some(ci),
                    m.score() * config.lexical_weight,
                    m.own + m.meaning,
                )
            });
            // A source rejected under other observations keeps the demotion
            // of its own match. Its scoped support is added to that.
            let trust_mult = match ledger_outcomes.get(key) {
                _ if deferred.is_some()
                    || !config.enable_ledger_veto
                    || support.get(&ci).is_some_and(|prior| {
                        prior.disputed_elsewhere + prior.disputed_here == 0
                    }) =>
                {
                    1.0
                }
                // Neither a demotion nor a bonus once every rejection is
                // answered.
                Some(_) if records.contains_key(key) => {
                    let r = &records[key];
                    if r.wrong_unanswered > 0 {
                        1.0 / (1.0 + 0.55 * r.wrong_unanswered as f64)
                    } else if r.mixed_unanswered > 0 {
                        0.65
                    } else {
                        1.0
                    }
                }
                Some(s) if s.wrong_sessions > 0 => 1.0 / (1.0 + 0.55 * s.wrong_sessions as f64),
                Some(s) if s.mixed_sessions > 0 => 0.65,
                Some(s) if s.used_sessions > 0 => {
                    1.0 + 0.14 * (s.used_sessions as f64).min(3.0).ln_1p()
                }
                _ => 1.0,
            };
            let damp = qa_damp.get(ci).copied().unwrap_or(1.0);
            let lexical = raw_lex * damp * trust_mult;
            let lex = if exchange_share > 0.0 {
                if let Some(hit) = exchange_info.get(&ci) {
                    exchange_contrib[ci] =
                        (hit.score / exchange_best) * exchange_anchor * exchange_share * trust_mult;
                }
                // Matching the user role again would give the direct
                // text and cosine a second full vote. A matching date
                // is a separate observation, absent from the exchange.
                let date = direct_match.map_or(0.0, |m| m.date)
                    * config.lexical_weight
                    * damp
                    * trust_mult;
                let mut combined =
                    lexical * (1.0 - exchange_share) + date * exchange_share + exchange_contrib[ci];
                if config.align_exchange_fusion {
                    if let Some(hit) = exchange_info.get(&ci) {
                        if hit.clarification.is_some() || hit.followup.is_some() {
                            let full_ex =
                                (hit.score / exchange_best) * exchange_anchor * trust_mult;
                            let unpenalized = date + full_ex;
                            if unpenalized > combined {
                                exchange_contrib[ci] = full_ex;
                                combined = unpenalized;
                            }
                        }
                    }
                }
                combined
            } else {
                lexical
            };
            lex_eff[ci] = lex;

            // Consistent speaker-polarity gate on first-gen amplification: when
            // a turn explicitly belongs to the NON-target speaker (e.g. an
            // Assistant essay on a user-fact query, or the wrong named person),
            // damp first-gen boosts so verbose off-speaker turns cannot displace
            // target-speaker evidence.
            let off_speaker_mult = if cand_speaker_align[ci] == Some(false) {
                0.30
            } else {
                1.0
            };

            // Spectrography v4: multiplicative epistemic & preference-instruction
            // resonance (damped on pure nearby bystanders) + role-safe Q->A Transfer.
            let epistemic_c = if config.enable_spectrogram && lex > 0.0 && spec_scores[ci] > 0.0 {
                let own_gate = if lex_own > 0.0
                    || (config.align_exchange_fusion && exchange_info.contains_key(&ci))
                {
                    1.0
                } else {
                    0.45
                };
                lex * config.spectrogram_weight * spec_scores[ci] * own_gate * off_speaker_mult
            } else {
                0.0
            };
            let qa_c = qa_transfer[ci].min(0.45 * lex_anchor);
            if qa_c > 0.0 {
                spec_dims[ci].qa_transfer = true;
            }
            let spec_c = epistemic_c + qa_c;
            spec_raw[ci] = spec_c;

            // Constellation v4: speaker-aligned, length-normalized split-evidence lift.
            let const_c = if config.enable_constellation && const_scores[ci] > 0.0 {
                let base = if lex > 0.0 {
                    lex * config.constellation_weight * const_scores[ci]
                } else if const_scores[ci] >= 0.65 {
                    (0.06 * config.constellation_weight * const_scores[ci]).min(0.25 * lex_anchor)
                } else {
                    0.0
                };
                base * off_speaker_mult
            } else {
                0.0
            };
            const_raw[ci] = const_c;

            // Measure score-floor inflation across lexical ranks 1..=24 so rescue
            // channels stay at their exact relative strength when all layers run.
            if let Some(lr) = lex_rank_opt {
                if (1..=24).contains(&lr) && lex > 0.0 {
                    floor_lex_sum += lex;
                    floor_inflated_sum += lex + spec_c + const_c;
                }
            }
        }

        let rescue_scale = if floor_lex_sum > 0.0 {
            (floor_inflated_sum / floor_lex_sum).clamp(1.0, 1.22)
        } else {
            1.0
        };

        for ci in 0..n_cand {
            let lex = lex_eff[ci];
            let spec_c = spec_raw[ci];
            let const_c = const_raw[ci];
            let off_speaker_mult = if cand_speaker_align[ci] == Some(false) {
                0.30
            } else {
                1.0
            };

            // Resonance-gated ACR v4: cross-session rare-landmark unigram/bigram
            // bridges, brain-local episodic PMI co-occurrence bridges, & reply handoffs,
            // speaker-polarity gated and calibrated to the active score floor via
            // `rescue_scale` (separate branches for lexical reinforcement vs. zero-
            // overlap rescue so weak lexical hits never double-count the rescue floor).
            let acr_c = if config.enable_acr && acr_gated[ci] > 0.0 {
                let raw = if lex > 0.0 {
                    let mult = lex * 0.45 * config.acr_weight * acr_gated[ci];
                    let floor = (0.20 * config.acr_weight * acr_gated[ci] * rescue_scale)
                        .min(0.18 * lex_anchor * rescue_scale);
                    mult + floor
                } else {
                    (0.58 * config.acr_weight * acr_gated[ci] * rescue_scale)
                        .min(0.40 * lex_anchor * rescue_scale)
                };
                raw * off_speaker_mult
            } else {
                0.0
            };

            // Deterministic zero-neural Morphology & Concept Lattice Bridge:
            // lifts low-overlap matches and rescues zero-overlap paraphrase hits,
            // calibrated to `rescue_scale` so Spectrography/Constellation floor
            // inflation never buries zero-overlap concept rescues.
            let concept_c = if config.enable_concept_bridge && concept_scores[ci] > 0.0 {
                let is_m = concept_is_morph[ci];
                if lex > 0.0 {
                    let mult = lex * config.concept_weight * concept_scores[ci];
                    let floor = ((if is_m { 0.38 } else { 0.28 })
                        * config.concept_weight
                        * concept_scores[ci]
                        * rescue_scale)
                        .min(0.32 * lex_anchor * rescue_scale);
                    mult + floor
                } else {
                    ((if is_m { 0.50 } else { 0.36 })
                        * config.concept_weight
                        * concept_scores[ci]
                        * rescue_scale)
                        .min(0.35 * lex_anchor * rescue_scale)
                }
            } else {
                0.0
            };

            let amb_c = if ambient_active && lex > 0.0 && ambient_scores[ci] > 0.0 {
                lex * config.ambient_weight * ambient_scores[ci]
            } else {
                0.0
            };

            // Sublinear Harmonic Multi-Layer Fusion + Cross-Session Harmonic Triangle Lock:
            // Preserve each layer's positive contribution and superadditive consensus
            // when orthogonal layers agree on a target-speaker declarative turn (with
            // extra reinforcement when a cross-session ACR bridge independently locks
            // with Spectrography v4 or Concept Bridge).
            let active_layers = usize::from(spec_c > 0.0)
                + usize::from(const_c > 0.0)
                + usize::from(acr_c > 0.0)
                + usize::from(concept_c > 0.0);
            let harmonic_triangle = acr_c > 0.0
                && (concept_c > 0.0 || spec_scores[ci] >= 0.25)
                && cand_assertive[ci]
                && cand_speaker_align[ci] != Some(false);
            let consensus_mult = if cand_assertive[ci] && cand_speaker_align[ci] != Some(false) {
                match active_layers {
                    2 => {
                        if harmonic_triangle {
                            1.18
                        } else {
                            1.12
                        }
                    }
                    3.. => {
                        if harmonic_triangle {
                            1.26
                        } else {
                            1.20
                        }
                    }
                    _ => 1.0,
                }
            } else {
                1.0
            };

            let raw_sum = spec_c + const_c + acr_c + concept_c;
            let raw_max = spec_c.max(const_c).max(acr_c).max(concept_c);
            let combined = (raw_max + 0.65 * (raw_sum - raw_max)) * consensus_mult;
            let cap = if lex > 0.0 {
                (0.75 * lex + 0.30 * lex_anchor * rescue_scale).max(raw_max)
            } else {
                (0.44 * lex_anchor * rescue_scale).min(0.55 * lex_anchor)
            };
            let eff_lift = combined.min(cap);
            let scale = if raw_sum > 0.0 {
                eff_lift / raw_sum
            } else {
                0.0
            };

            spec_contrib[ci] = spec_c * scale;
            const_contrib[ci] = const_c * scale;
            acr_contrib[ci] = acr_c * scale;
            concept_contrib[ci] = concept_c * scale;
            amb_contrib[ci] = amb_c;
            fused[ci] = lex
                + spec_contrib[ci]
                + const_contrib[ci]
                + acr_contrib[ci]
                + concept_contrib[ci]
                + amb_contrib[ci];

            if let Some(prior) = support.get_mut(&ci) {
                // Give the stronger signal its full value plus a quarter of
                // the weaker one. This bounds the effect of correlated use.
                let score = lex_anchor * prior.weight() * off_speaker_mult;
                prior.contribution = (score - fused[ci]).max(0.0) + 0.25 * score.min(fused[ci]);
                fused[ci] += prior.contribution;
            }
        }

        // 5c. Top-Anchor Episode-Level Harmonic Synergy: compute per-episode
        // synergy strictly from high-confidence declarative target-speaker turns
        // (`>= 0.40 * lex_anchor`, eliminating long-session noise bias) and apply it
        // ONLY to the first selected anchor turn of each episode (`ep_count == 0`)
        // during packing so rich multi-turn sessions rise cleanly without stuffing
        // turns #2..#10 of one session into a tight byte budget.
        let has_facets =
            facet_coverage.facet_idfs.len() >= 2 && facet_coverage.candidate_masks.len() == n_cand;
        let mut ep_synergy_mult: Vec<f64> = vec![1.0_f64; n_cand];
        if config.enable_episode_diversity {
            let conf_floor = 0.40 * lex_anchor;
            // ep -> (layer_bits, facet_union, high_conf_turn_count)
            let mut ep_stats: HashMap<usize, (u8, u32, usize)> = HashMap::new();
            for ci in 0..n_cand {
                if fused[ci] < conf_floor
                    || !cand_assertive[ci]
                    || cand_speaker_align[ci] == Some(false)
                    || vetoes[ci]
                {
                    continue;
                }
                let direct = lexical_own(ci) > 0.0
                    || const_contrib[ci] > 0.0
                    || acr_contrib[ci] > 0.0
                    || concept_contrib[ci] > 0.0;
                if !direct {
                    continue;
                }
                let Some(ep) = sources[ci].episode else {
                    continue;
                };
                let mut lbits = 0u8;
                if lexical_own(ci) > 0.0 {
                    lbits |= 1 << 0;
                }
                if spec_scores[ci] >= 0.25 {
                    lbits |= 1 << 1;
                }
                if const_contrib[ci] > 0.0 {
                    lbits |= 1 << 2;
                }
                if acr_contrib[ci] > 0.0 {
                    lbits |= 1 << 3;
                }
                if concept_contrib[ci] > 0.0 {
                    lbits |= 1 << 4;
                }
                let fmask = if has_facets {
                    facet_coverage.candidate_masks[ci]
                } else {
                    0
                };
                let entry = ep_stats.entry(ep).or_insert((0, 0, 0));
                entry.0 |= lbits;
                entry.1 |= fmask;
                entry.2 += 1;
            }
            if !ep_stats.is_empty() {
                for ci in 0..n_cand {
                    if fused[ci] < conf_floor
                        || !cand_assertive[ci]
                        || cand_speaker_align[ci] == Some(false)
                        || vetoes[ci]
                    {
                        continue;
                    }
                    let direct = lexical_own(ci) > 0.0
                        || const_contrib[ci] > 0.0
                        || acr_contrib[ci] > 0.0
                        || concept_contrib[ci] > 0.0;
                    if !direct {
                        continue;
                    }
                    let Some(ep) = sources[ci].episode else {
                        continue;
                    };
                    let Some(&(lbits, funion, gturns)) = ep_stats.get(&ep) else {
                        continue;
                    };
                    let mut m = 1.0_f64;
                    if has_facets {
                        let own_cnt = facet_coverage.candidate_masks[ci].count_ones();
                        let ep_cnt = funion.count_ones();
                        if ep_cnt > own_cnt && ep_cnt >= 2 {
                            m += 0.08;
                        }
                    }
                    if gturns >= 2 && lbits.count_ones() >= 3 {
                        m += 0.06;
                    }
                    if m > 1.0 {
                        ep_synergy_mult[ci] = m.min(1.10);
                    }
                }
            }
        }

        // Admit once, then select under the exact message and byte limits.
        // Compact sparse episode IDs so changing diversity weights never
        // have to re-hash episode names in the greedy loop.
        let mut episode_ids = HashMap::with_capacity(n_cand);
        let mut candidates = Vec::with_capacity(n_cand);
        for ci in 0..n_cand {
            let key = key_order[ci];
            if !fused[ci].is_finite() || fused[ci] > f64::MAX / 2.0 {
                return Err(Error::Schema(
                    "invalid Harmony score, check channel weights".into(),
                ));
            }
            if fused[ci] <= 0.0 {
                continue;
            }
            let cost = sources[ci].cost;
            if cost > max_bytes {
                continue;
            }
            let digest = if config.selection == EvidenceSelection::All {
                None
            } else {
                let Some(hash) = sources[ci].evidence_digest(config.selection) else {
                    continue;
                };
                Some(hash)
            };
            let episode = if config.enable_episode_diversity {
                sources[ci].episode.map(|id| {
                    let next = episode_ids.len();
                    *episode_ids.entry(id).or_insert(next)
                })
            } else {
                None
            };
            let direct = lexical_own(ci) > 0.0
                || exchange_info.contains_key(&ci)
                || support.contains_key(&ci)
                || qa_transfer[ci] > 0.0
                || const_contrib[ci] > 0.0
                || acr_contrib[ci] > 0.0
                || concept_contrib[ci] > 0.0;
            let mask = if has_facets && cand_assertive[ci] && cand_speaker_align[ci] != Some(false)
            {
                facet_coverage.candidate_masks[ci]
            } else {
                0
            };
            candidates.push(pack::Candidate {
                key,
                id: ci,
                cost,
                episode,
                digest,
                direct,
                score: fused[ci],
                first_bonus: ep_synergy_mult[ci],
                covers: if direct { mask } else { 0 },
                earns: if fused[ci] >= 0.55 * lex_anchor && !vetoes[ci] {
                    mask
                } else {
                    0
                },
            });
        }
        let policy = pack::Policy {
            messages: max_messages,
            bytes: max_bytes,
            lexical: lex_pool.len(),
            episodes: episode_ids.len(),
            diversity: config.enable_episode_diversity,
            spread: config.enable_episode_diversity
                && config.enable_spectrogram
                && target.wants_enumeration,
            facets: &facet_coverage.facet_idfs,
        };
        // Audit the counterfactual at the identical budget. Only repeat the
        // cheap packing step if a reported candidate actually changes weight.
        let mut picked_ci = policy.select(&candidates);
        let mut before_ledger = None;
        if deferred.is_some() && !ledger_outcomes.is_empty() {
            let mut changed = false;
            for c in &mut candidates {
                if let Some(summary) = ledger_outcomes.get(c.key) {
                    let weight = summary.turn_multiplier(support.contains_key(&c.id));
                    changed |= weight != 1.0;
                    c.score *= weight;
                }
            }
            if changed {
                before_ledger = Some(picked_ci);
                picked_ci = policy.select(&candidates);
            }
        }

        // One report can be wrong, and a source that is never delivered
        // again has no way to show it. Give the last place
        // of a full delivery to one such source. Its score stays as it is.
        // Like any other source it must have been admitted above.
        if config.keep_suspended_in_view && picked_ci.len() == max_messages {
            suspended.retain(|&(_, ci)| candidates.iter().any(|c| c.id == ci));
            suspended.sort_unstable_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| key_order[a.1].cmp(key_order[b.1]))
            });
            let place = (1..picked_ci.len())
                .rev()
                .find(|&at| !support.contains_key(&picked_ci[at]));
            let digest = |ci: usize| sources[ci].evidence_digest(config.selection);
            let cost = |ci: usize| sources[ci].cost;
            let wanted = suspended.first().map(|&(_, ci)| ci);
            let wanted = wanted.filter(|ci| !picked_ci.contains(ci));
            if let (Some(at), Some(ci)) = (place, wanted) {
                let rest: Vec<usize> = picked_ci
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &ci)| (i != at).then_some(ci))
                    .collect();
                let used_bytes = rest.iter().map(|&ci| cost(ci)).sum::<usize>();
                let distinct = config.selection == EvidenceSelection::All
                    || digest(ci)
                        .is_some_and(|own| rest.iter().all(|&other| digest(other) != Some(own)));
                if distinct && used_bytes.saturating_add(cost(ci)) <= max_bytes {
                    picked_ci = rest;
                    picked_ci.push(ci);
                    if let Some(row) = withheld.get_mut(&ci) {
                        row.kept_in_view = true;
                    }
                }
            }
        }

        if let Some(t) = trace {
            let keys_of = |map_cis: Vec<usize>| -> Vec<String> {
                let mut v = map_cis;
                v.sort_unstable();
                v.into_iter().map(|ci| key_order[ci].to_owned()).collect()
            };
            t.constellation = keys_of(const_info.keys().copied().collect());
            t.acr = keys_of(acr_info.keys().copied().collect());
            t.concept = keys_of(concept_info.keys().copied().collect());
            t.qa_transfer = (0..n_cand)
                .filter(|&ci| qa_transfer[ci] > 0.0)
                .map(|ci| key_order[ci].to_owned())
                .collect();
            t.situation = keys_of(support.keys().copied().collect());

            let mut fusion_order: Vec<usize> = (0..n_cand).collect();
            fusion_order.sort_unstable_by(|&a, &b| {
                fused[b]
                    .total_cmp(&fused[a])
                    .then_with(|| {
                        let ra = if a < lex_pool.len() { a } else { usize::MAX };
                        let rb = if b < lex_pool.len() { b } else { usize::MAX };
                        ra.cmp(&rb)
                    })
                    .then_with(|| key_order[a].cmp(key_order[b]))
            });
            t.fusion = fusion_order
                .into_iter()
                .map(|ci| {
                    let key = key_order[ci];
                    FusionTraceEntry {
                        key: key.to_owned(),
                        fused: fused[ci],
                        lex: lex_eff[ci],
                        exchange: exchange_contrib.get(ci).copied().unwrap_or(0.0),
                        spec: spec_contrib[ci],
                        constellation: const_contrib[ci],
                        acr: acr_contrib[ci],
                        concept: concept_contrib[ci],
                        ambient: amb_contrib[ci],
                        synergy: ep_synergy_mult[ci],
                        cost: sources[ci].cost,
                        direct_rank: (ci < lex_pool.len()).then_some(ci),
                        exchange_rank: exchange_ranks.get(&ci).copied(),
                        vetoed: vetoes[ci],
                        eligible: eligible(key),
                    }
                })
                .collect();
            t.packed = picked_ci
                .iter()
                .map(|&ci| key_order[ci].to_owned())
                .collect();

            // Record explicit drop reasons for candidates not selected during packing.
            let picked_set: HashSet<usize> = picked_ci.iter().copied().collect();
            let mut picked_digests: HashSet<&[u8; 32]> = HashSet::new();
            let mut step_rooms: Vec<(usize, f64)> = Vec::with_capacity(picked_ci.len());
            let mut room = max_bytes;
            for &ci in &picked_ci {
                step_rooms.push((room, fused[ci]));
                let c_cost = sources[ci].cost;
                room = room.saturating_sub(c_cost);
                if let Some(d) = sources[ci].evidence_digest(config.selection) {
                    if config.selection != EvidenceSelection::All {
                        picked_digests.insert(d);
                    }
                }
            }
            let admitted_set: HashSet<usize> = candidates.iter().map(|c| c.id).collect();
            for ci in 0..n_cand {
                let key = key_order[ci];
                if !admitted_set.contains(&ci) {
                    let reason = if fused[ci] <= 0.0 {
                        "non_positive"
                    } else if sources[ci].cost > max_bytes {
                        "oversized"
                    } else {
                        "ineligible"
                    };
                    t.packing_drops.push((key.to_owned(), reason));
                }
            }
            for c in &candidates {
                if picked_set.contains(&c.id) {
                    continue;
                }
                if c.digest.is_some_and(|d| picked_digests.contains(d)) {
                    t.packing_drops.push((c.key.to_owned(), "duplicate"));
                } else {
                    let blocked_by_bytes = (picked_ci.len() < max_messages && c.cost > room)
                        || step_rooms
                            .iter()
                            .any(|&(r, pscore)| c.cost > r && c.score >= pscore);
                    if blocked_by_bytes {
                        t.packing_drops.push((c.key.to_owned(), "byte_limit"));
                    }
                }
            }
        }

        // Project full payloads only after packing. The store guarantees the
        // requested order and rejects the complete read if any row changed.
        let picked_keys: Vec<_> = picked_ci.iter().map(|&ci| key_order[ci]).collect();
        let selected_hits = self
            .sqlite
            .promoted_review_hits(&picked_keys, visibility, context.now, revision)
            .map_err(schema)?;
        let mut selected_matches: Vec<HarmonyMatch> = Vec::with_capacity(picked_ci.len());
        let mut telemetry = HarmonyTelemetry {
            spectral_target_active: target.active,
            spectral_target_dims: target.active_dimensions(),
            lexical_pool_size: lex_pool.len(),
            constellation_candidates: const_info.len(),
            acr_cross_candidates: acr_cross_count,
            acr_episode_candidates: acr_ep_count,
            concept_candidates: concept_info.len(),
            exchange_candidates: exchange_info.len(),
            situation_candidates: support.len(),
            ledger_vetoed: vetoes.iter().filter(|&&v| v).count(),
            ..Default::default()
        };

        for (final_rank, ci) in picked_ci.into_iter().enumerate() {
            let key = key_order[ci];
            debug_assert_eq!(&selected_hits[final_rank].key, key);
            let mut rescued_by = Vec::new();
            if !baseline_selected.get(ci).copied().unwrap_or(false) {
                telemetry.rescued_count += 1;
                if exchange_info.contains_key(&ci) {
                    rescued_by.push(HarmonyLayer::Exchange);
                    telemetry.rescued_by_exchange += 1;
                }
                if spec_contrib[ci] > 0.0 {
                    rescued_by.push(HarmonyLayer::Spectrogram);
                    telemetry.rescued_by_spectrogram += 1;
                }
                if const_contrib[ci] > 0.0 {
                    rescued_by.push(HarmonyLayer::Constellation);
                    telemetry.rescued_by_constellation += 1;
                }
                if acr_contrib[ci] > 0.0 {
                    rescued_by.push(HarmonyLayer::AcrBridge);
                    telemetry.rescued_by_acr += 1;
                }
                if concept_contrib[ci] > 0.0 {
                    rescued_by.push(HarmonyLayer::ConceptBridge);
                    telemetry.rescued_by_concept += 1;
                }
                if support.contains_key(&ci) {
                    rescued_by.push(HarmonyLayer::Situation);
                    telemetry.rescued_by_situation += 1;
                }
                if amb_contrib[ci] > 0.0 {
                    rescued_by.push(HarmonyLayer::Ambient);
                }
            }
            selected_matches.push(HarmonyMatch {
                key: key.to_owned(),
                fused_score: fused[ci],
                lexical_score: lex_pool.get(ci).map_or(0.0, |m| m.score()),
                exchange_score: exchange_contrib.get(ci).copied().unwrap_or(0.0),
                exchange_witness: exchange_info.remove(&ci),
                spectrogram_score: spec_scores[ci].max(if qa_transfer[ci] > 0.0 {
                    0.5
                } else {
                    0.0
                }),
                constellation_score: const_scores[ci],
                acr_score: acr_gated[ci],
                concept_score: concept_scores[ci],
                ambient_score: ambient_scores[ci],
                situation: support.remove(&ci),
                withheld: withheld.remove(&ci),
                lexical_rank: (ci < lex_pool.len()).then_some(ci),
                pre_ledger_rank: before_ledger
                    .as_ref()
                    .map_or(deferred.is_some().then_some(final_rank), |ids| {
                        ids.iter().position(|&id| id == ci)
                    }),
                final_rank,
                matched_cognitive_dims: spec_dims[ci].names(&target, idx, key),
                reply_witness: qa_path[ci].map(|(from, via)| ReplyWitness {
                    question_key: key_refs[from].to_owned(),
                    via_key: via.map(str::to_owned),
                }),
                constellation_witness: const_info.remove(&ci),
                acr_witness: acr_info.remove(&ci),
                concept_witness: concept_info.remove(&ci),
                rescued_by,
            });
        }

        if let Some(audit) = deferred.filter(|_| check_ledger) {
            let mut ledger = ledger_outcomes;
            *audit = Some(
                selected_hits
                    .iter()
                    .filter_map(|hit| ledger.remove_entry(hit.key.as_str()))
                    .collect(),
            );
        }
        Ok(HarmonyHits {
            hits: selected_hits,
            matches: selected_matches,
            telemetry,
            reused_index,
        })
    }

    /// Find structurally analogous prior experiences across distinct episodes or
    /// wings for a live *observation* (not a recall query) using symmetric 7D
    /// cognitive spectrography. Strictly enforces visibility and clock bounds.
    pub fn structural_analogies(
        &self,
        observation: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        limit: usize,
    ) -> Result<Vec<StructuralAnalogy>, Error> {
        self.structural_analogies_with(None, observation, visibility, context, limit)
    }

    /// Use a supplied index only if it still describes the entire visible
    /// history. Otherwise bring the brain's own index up to date.
    pub fn structural_analogies_with(
        &self,
        index: Option<&ConversationIndex>,
        observation: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        limit: usize,
    ) -> Result<Vec<StructuralAnalogy>, Error> {
        if limit == 0 || observation.trim().is_empty() {
            return Ok(Vec::new());
        }
        let search = |idx: &ConversationIndex| {
            self.sqlite
                .structural_analogies(
                    idx,
                    observation,
                    visibility,
                    context.now,
                    context.session_id.as_deref(),
                    limit,
                )
                .map_err(schema)
        };
        if let Some(index) = index {
            if self
                .sqlite
                .conversation_index_is_current(index, visibility, context.now)
                .map_err(schema)?
            {
                return search(index);
            }
        }
        self.with_kept_index(visibility, context, ConversationCues::default(), search)
    }

    /// Persist Shazam-style temporal landmark constellations from the scoped
    /// conversation index into SQLite (`constellation_fingerprints`, inheriting
    /// `ON DELETE CASCADE` under D1–D5 deletion guarantees). Returns the number
    /// of new constellation rows inserted.
    pub fn persist_landmark_constellations(
        &self,
        visibility: Visibility,
        context: &RecognitionContext,
        max_turn_gap: usize,
        max_pairs_per_conv: usize,
    ) -> Result<usize, Error> {
        self.give_way();
        let idx = self.conversation_index(visibility, context, None)?;
        self.sqlite
            .persist_index_landmarks(&idx, context.now, max_turn_gap, max_pairs_per_conv)
            .map_err(schema)
    }

    /// Deterministically distill high-salience cognitive milestones (decisions,
    /// discoveries, state transitions, causal rationales, and dated plans) from
    /// a visible episode, binding every distilled item to its exact source key
    /// and blake3 content hash (zero LLM, read-only, strictly visibility- and
    /// clock-scoped).
    pub fn consolidate_episode(
        &self,
        episode_id: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        max_facts: usize,
    ) -> Result<EpisodeConsolidation, Error> {
        if max_facts == 0 || episode_id.trim().is_empty() {
            return Ok(EpisodeConsolidation {
                episode_id: episode_id.to_owned(),
                source_count: 0,
                distilled: Vec::new(),
            });
        }
        let memories = self
            .sqlite
            .visible_episode_memories(episode_id, visibility, context.now)
            .map_err(schema)?;
        let source_count = memories.len();
        let mut candidates: Vec<ConsolidatedFact> = Vec::new();
        for mem in memories {
            let prof = CognitiveProfile::from_text(&mem.content);
            if prof.is_question || prof.assertiveness < 0.70 {
                continue;
            }
            let mut tags = Vec::new();
            let mut salience = 0.0_f64;
            match prof.action_type {
                spectral_spectrogram::ActionType::Decision => {
                    tags.push("decision");
                    salience += 0.45 + 0.25 * f64::from(prof.decision_polarity.abs());
                }
                spectral_spectrogram::ActionType::Discovery => {
                    tags.push("discovery");
                    salience += 0.42;
                }
                spectral_spectrogram::ActionType::Advice => {
                    tags.push("advice");
                    salience += 0.35;
                }
                spectral_spectrogram::ActionType::Task => {
                    tags.push("plan");
                    salience += 0.32;
                }
                spectral_spectrogram::ActionType::Reflection => {
                    tags.push("reflection");
                    salience += 0.20;
                }
                spectral_spectrogram::ActionType::Observation => {}
            }
            if prof.change_signal >= 0.35 {
                tags.push("belief_update");
                salience += 0.40 * f64::from(prof.change_signal);
            }
            if prof.causal_depth >= 0.35 {
                tags.push("causal");
                salience += 0.30 * f64::from(prof.causal_depth);
            }
            if prof.temporal_specificity >= 0.40 {
                tags.push("dated");
                salience += 0.28 * f64::from(prof.temporal_specificity);
            }
            if tags.is_empty() || salience < 0.35 {
                continue;
            }
            let hash = blake3::hash(mem.content.as_bytes()).to_hex().to_string();
            candidates.push(ConsolidatedFact {
                source_key: mem.key,
                source_content_hash: hash,
                content: mem.content,
                action_type: prof.action_type,
                cognitive_tags: tags,
                salience: salience.min(1.0),
            });
        }
        candidates.sort_by(|a, b| {
            b.salience
                .total_cmp(&a.salience)
                .then_with(|| a.source_key.cmp(&b.source_key))
        });
        candidates.truncate(max_facts);
        Ok(EpisodeConsolidation {
            episode_id: episode_id.to_owned(),
            source_count,
            distilled: candidates,
        })
    }
}
