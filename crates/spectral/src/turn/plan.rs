//! One read path for an agent that wants to inspect the evidence before
//! reporting use. Expensive history and reviewed search are opt-in.
use super::associations::{self, AssociationModel, AssociationTrace};
use super::passages::{PassageModel, PassagePacking};
use super::recurring::{self, CueIndex, RecurringTrace, Secondary};
use super::responses::{self, ResponseRank};
use super::title_reviews::{PreparedReviews, ReviewMode, TitleReviewTrace};
use super::{Brain, Error, ReplyRanking, TurnPolicyVersion, TurnReceipt, TurnRequest, TurnResult};
use crate::{
    CalendarMode, CitedContext, EpisodeComparison, EpisodeIndex, RenderOptions, ReviewJudgment,
    SituationOutcome, SourceRank, SourceReview,
};
use spectral_ingest::sqlite_store::encounter::{DocumentSearch, ReviewedSearch, SituationKey};

/// Configure one delivery. Construct with [Brain::prepare_turn].
#[must_use = "call deliver to run this turn"]
pub struct TurnPlan<'a> {
    brain: &'a Brain,
    request: TurnRequest<'a>,
    documents: Option<DocumentSearch<'a>>,
    conversations: Option<(&'a crate::ConversationIndex, usize, usize)>,
    associations: Option<&'a AssociationModel>,
    prepared_reviews: Option<&'a PreparedReviews<'a>>,
    cue_index: Option<&'a CueIndex<'a>>,
    history: bool,
    graph: bool,
    dialogue: Option<(usize, usize)>,
    replies: Option<ReplyRanking>,
    passages: Option<(&'a PassageModel, PassagePacking)>,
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
    /// Adjustments to the reviewed prefix. No extra lookup or observation.
    pub title_review: Option<TitleReviewTrace>,
    /// Previous explicit reports for exactly these observations.
    pub prior_outcomes: Vec<SituationOutcome>,
    /// Optional graph evidence. Edges never become observations or hits.
    pub graph: Option<crate::RecallResult>,
    /// Bounded, visible conversation records anchored to this shortlist.
    /// Neighbors are context only and cannot receive use credit.
    pub dialogue: Vec<crate::DialogueTurn>,
    history: Option<(EpisodeIndex, Vec<String>)>,
}

impl EvidenceTurn {
    /// Compare historical continuations using only the original observations.
    /// Both a missing match and history being disabled return None.
    pub fn episodes(&self) -> Option<EpisodeComparison<'_>> {
        let (index, observations) = self.history.as_ref()?;
        let steps: Vec<_> = observations.iter().map(String::as_str).collect();
        index.compare(&steps)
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
    /// Start from the same request and policies as [Brain::turn].
    /// Planning has no side effects. Only [TurnPlan::deliver] records a turn.
    pub fn prepare_turn<'a>(&'a self, request: &TurnRequest<'a>) -> TurnPlan<'a> {
        TurnPlan {
            brain: self,
            request: request.clone(),
            documents: None,
            conversations: None,
            associations: None,
            prepared_reviews: None,
            cue_index: None,
            history: false,
            graph: false,
            dialogue: None,
            replies: None,
            passages: None,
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
        self.conversations = Some((index, max_messages, max_bytes));
        self.request.policy = TurnPolicyVersion::for_conversations(
            index.has_speaker_cue(),
            index.has_embedder(),
            index.has_date_cue(),
        );
        self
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

    /// Include prior outcomes and an episode comparison, and link this
    /// delivery for later feedback, as in [Brain::turn_in_situation].
    /// In reviewed search, an earlier rejection or dispute in this exact
    /// situation prevents review bonuses. The direct score stays intact.
    /// Requires a session ID and 2–16 observations with two distinct values.
    pub fn with_history(mut self) -> Self {
        self.history = true;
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

    fn deliver_inner(self, clock: Option<&mut super::TurnClock>) -> Result<EvidenceTurn, Error> {
        let request = &self.request;
        let brain = self.brain;
        let ctx = &request.context;
        let steps = request.observations;
        let visibility = request.visibility;
        let revision = if self.history
            || self.documents.is_some()
            || self.conversations.is_some()
            || request.policy.uses_kept_conversations()
            || self.dialogue.is_some()
            || self.graph
        {
            Some(brain.inner.turn_revision()?)
        } else {
            None
        };
        let (situation, prior_outcomes, history) = if self.history {
            let key = SituationKey::for_session(steps, ctx.session_id.as_deref())
                .map_err(|e| Error::Schema(e.to_string()))?;
            let outcomes = brain.situation_outcomes(steps, visibility, ctx)?;
            // SituationKey already validated the nonempty window.
            let index = brain
                .inner
                .episodes_for_cue(visibility, ctx, steps[steps.len() - 1])?;
            let observed = steps.iter().map(|s| (*s).to_owned()).collect();
            (Some(key), outcomes, Some((index, observed)))
        } else {
            (None, Vec::new(), None)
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
        let (hits, ranks, reused_document_index) = if let Some((index, messages, bytes)) =
            self.conversations
        {
            let query = request
                .query
                .ok_or_else(|| Error::Schema("conversation search requires a query".into()))?;
            let found = brain.inner.conversation_hits(
                Some(index),
                query,
                visibility,
                ctx,
                messages,
                bytes,
            )?;
            conversation = found.matches;
            reused_conversation_index = found.reused_index;
            (found.hits, Vec::new(), false)
        } else if let Some(mut search) = self.documents {
            let query = request
                .query
                .ok_or_else(|| Error::Schema("document delivery requires a query".into()))?;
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
                    if crate::DocumentRanking::for_query(query) == crate::DocumentRanking::TfIdf {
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
                    || (self.prepared_reviews.is_some()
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
                        let prepared = match self.prepared_reviews {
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
                                    revision.expect("document turns have a revision"),
                                )
                            },
                        )?;
                    }
                }
            }
            let mut selected = match (cached, mode) {
                (Some(checked), _) => {
                    reused_reviews = self.prepared_reviews.is_some();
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
                            revision.expect("document turns have a revision"),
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
            (brain.turn_candidates(request)?, Vec::new(), false)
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
        let graph = match (self.graph, request.query) {
            (true, Some(q)) if !q.trim().is_empty() => {
                Some(brain.inner.recall_graph_at(q, visibility, ctx.now)?)
            }
            _ => None,
        };
        let turn = brain.finish_turn(request, situation, hits, revision, clock)?;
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
            title_review,
            prior_outcomes,
            graph,
            dialogue,
            history,
        })
    }
}
