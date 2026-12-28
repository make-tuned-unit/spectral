//! Join recognition to primary history without letting hidden rows take part
//! in scoring. A query is never implicitly treated as a new observation.

use super::{
    str_to_vis, Brain, Error, Recurrence, Visibility, RECURRENCE_MIN_FAMILIARITY,
    RECURRENCE_STRENGTH,
};
use chrono::{DateTime, Utc};
use spectral_cascade::RecognitionContext;
use spectral_ingest::sqlite_store::encounter::{PriorWindow, SequenceEvidence, UseAnchor};
use spectral_recognition::{RecognitionResult, RecognitionScope, Verdict};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub use spectral_ingest::sqlite_store::encounter::{
    Connection, ConnectionSupport, DialogueTurn, EncounterHistory, EncounterMemory, MatchBasis,
    SequenceCompletion, SequenceMatch, UsedTogether,
};

/// The independent fingerprint signal and any history justified by the
/// observation. Exact bytes can establish a prior even without fingerprints.
#[derive(Debug, Clone)]
pub struct Encounter {
    /// Absent if the sidecar is missing or any visible row lacks a current,
    /// versioned enrollment. An incomplete index cannot establish novelty.
    pub recognition: Option<RecognitionResult>,
    /// Exact bytes take precedence over a fingerprint winner. Familiarity
    /// alone never selects an episode.
    pub history: Option<EncounterHistory>,
    /// Up to three companions with at least two committed uses together.
    pub used_together: Vec<UsedTogether>,
}

/// Read-only recognition across the observed window. Only real observations
/// contribute evidence. A completion or companion never becomes a new cue.
#[derive(Debug, Clone, Default)]
pub struct Situation {
    pub recognition: Vec<RecognitionResult>,
    /// A unique consecutive alignment has priority over a partial replay.
    pub sequence: Option<SequenceMatch>,
    /// Available only when there is no consecutive alignment.
    pub completion: Option<SequenceCompletion>,
    /// Shared neighbors supported by at least two identified observations.
    pub connections: Vec<Connection>,
    /// Direct companions of the final identified observation.
    pub used_together: Vec<UsedTogether>,
}

pub(super) type Engine =
    spectral_recognition::RecognitionEngine<spectral_recognition::SqliteRecognitionStore>;

// The one version table is shared by all four projections. Keep
// missing enrollments to distinguish incomplete coverage from novelty.
#[derive(Clone)]
struct Version {
    visibility: Visibility,
    enrolled: bool,
    hash: Option<String>,
    window: Option<PriorWindow>,
}

type Versions = HashMap<Arc<str>, Version>;

#[derive(Clone)]
struct View {
    eligible: RecognitionScope,
    missing: usize,
}

impl View {
    fn project(versions: &Versions, context: Visibility) -> Self {
        Self::select(versions, context, |_| true)
    }

    fn select(
        versions: &Versions,
        context: Visibility,
        mut include: impl FnMut(&Version) -> bool,
    ) -> Self {
        let mut missing = 0;
        let eligible = RecognitionScope::from_shared(versions.iter().filter_map(|(id, row)| {
            if !row.visibility.allows(context) || !include(row) {
                return None;
            }
            if !row.enrolled {
                missing += 1;
                return None;
            }
            Some(Arc::clone(id))
        }));
        Self { eligible, missing }
    }
}

// Membership is constant between consecutive opening or closing edges.
// The same half-open interval works for forward reads and historical replay.
type ClockRange = std::ops::Range<DateTime<Utc>>;

fn full_range() -> ClockRange {
    DateTime::<Utc>::MIN_UTC..DateTime::<Utc>::MAX_UTC
}

fn intersect(range: &mut ClockRange, window: Option<PriorWindow>) {
    if let Some(window) = window {
        range.start = range.start.max(window.start);
        range.end = range.end.min(window.end);
    } else {
        range.end = range.start;
    }
}

struct PriorView {
    visibility: Visibility,
    clocks: ClockRange,
    view: View,
}

struct Scope {
    stamp: Stamp,
    writes: u64,
    versions: Arc<Versions>,
    view: View,
    session_members: HashSet<String>,
}

impl Scope {
    fn hash(&self, id: &str) -> Option<&str> {
        self.versions.get(id)?.hash.as_deref()
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Stamp {
    primary: (u64, i64),
    sidecar: (u64, i64),
}

pub(super) struct CachedScope {
    stamp: Stamp,
    versions: Arc<Versions>,
    views: HashMap<Visibility, View>,
    common: ClockRange,
    prior: Option<PriorView>,
}

impl CachedScope {
    fn snapshot(
        &mut self,
        visibility: Visibility,
        context: Option<&RecognitionContext>,
        session_members: HashSet<String>,
        writes: u64,
    ) -> Scope {
        let mut view = match context {
            Some(ctx) if !self.common.contains(&ctx.now) => self.prior_view(visibility, ctx.now),
            _ => self
                .views
                .entry(visibility)
                .or_insert_with(|| View::project(&self.versions, visibility))
                .clone(),
        };
        // Only incomplete, visible, strictly earlier records contributed
        // to this count. Ignore missing fingerprints in the active session.
        if view.missing != 0 {
            if let Some(ctx) = context {
                for id in &session_members {
                    if self.versions.get(id.as_str()).is_some_and(|row| {
                        !row.enrolled
                            && row.visibility.allows(visibility)
                            && row.window.is_some_and(|w| w.contains(ctx.now))
                    }) {
                        view.missing -= 1;
                    }
                }
            }
        }
        Scope {
            stamp: self.stamp,
            writes,
            versions: Arc::clone(&self.versions),
            view,
            session_members,
        }
    }

    fn prior_view(&mut self, visibility: Visibility, now: DateTime<Utc>) -> View {
        if let Some(prior) = &self.prior {
            if prior.visibility == visibility && prior.clocks.contains(&now) {
                return prior.view.clone();
            }
        }
        let mut clocks = full_range();
        let view = View::select(&self.versions, visibility, |row| {
            let Some(window) = row.window else {
                return false;
            };
            if now < window.start {
                clocks.end = clocks.end.min(window.start);
                false
            } else if now >= window.end {
                clocks.start = clocks.start.max(window.end);
                false
            } else {
                intersect(&mut clocks, Some(window));
                true
            }
        });
        self.prior = Some(PriorView {
            visibility,
            clocks,
            view: view.clone(),
        });
        view
    }

    // Only patch a single committed replacement that both stores identify
    // independently. Batch writes, other connections, deletes and repairs
    // without matching primary changes fall back to the full projection.
    fn advance(
        mut self,
        brain: &Brain,
        engine: &Engine,
        next: Stamp,
    ) -> Result<Option<Self>, Error> {
        if self.stamp.primary.1 != next.primary.1
            || self.stamp.primary.0.checked_add(1) != Some(next.primary.0)
        {
            return Ok(None);
        }
        let Some((id, hash)) = engine
            .store()
            .single_replacement(self.stamp.sidecar, next.sidecar)
        else {
            return Ok(None);
        };
        let Some((visibility, window)) = brain
            .sqlite
            .changed_prior_window(next.primary.0, id, hash)
            .map_err(schema)?
        else {
            return Ok(None);
        };
        self.prior = None;
        // Keeping the old intersection can only force an extra projection.
        intersect(&mut self.common, window);
        let id: Arc<str> = Arc::from(id);
        let old = Arc::make_mut(&mut self.versions).insert(
            Arc::clone(&id),
            Version {
                visibility,
                window,
                hash: Some(hash.to_owned()),
                enrolled: true,
            },
        );
        engine.store().update_scopes(
            id,
            self.views.iter_mut().map(|(&context, view)| {
                if old
                    .as_ref()
                    .is_some_and(|row| row.visibility.allows(context) && !row.enrolled)
                {
                    view.missing -= 1;
                }
                (&mut view.eligible, visibility.allows(context))
            }),
            self.stamp.sidecar,
            next.sidecar,
        );
        self.stamp = next;
        Ok(Some(self))
    }
}

fn schema(e: anyhow::Error) -> Error {
    Error::Schema(format!("recognition: {e}"))
}

impl Brain {
    fn stamp(&self, engine: &Engine) -> Result<(Stamp, u64), Error> {
        let (primary, writes) = self.sqlite.recognition_read_state().map_err(schema)?;
        let sidecar = engine.store().revision().map_err(schema)?;
        Ok((Stamp { primary, sidecar }, writes))
    }

    fn scope(
        &self,
        engine: &Engine,
        visibility: Visibility,
        context: Option<&RecognitionContext>,
    ) -> Result<Scope, Error> {
        let (stamp, writes) = self.stamp(engine)?;
        let members = match context.and_then(|ctx| ctx.session_id.as_deref()) {
            Some(session) => self
                .sqlite
                .recognition_session_members(session)
                .map_err(schema)?,
            None => HashSet::new(),
        };
        let mut cached = self
            .recognition_scope
            .lock()
            .map_err(|e| Error::Schema(e.to_string()))?;
        if let Some(hit) = cached.as_mut().filter(|c| c.stamp == stamp) {
            return Ok(hit.snapshot(visibility, context, members, writes));
        }
        // Take before changing membership. A racing commit or read failure
        // must never publish a partially advanced projection.
        let updated = match cached.take() {
            Some(old) => old.advance(self, engine, stamp)?,
            None => None,
        };
        let mut fresh = match updated {
            Some(cache) => cache,
            None => {
                let versions = self.load_versions(engine)?;
                let mut common = full_range();
                for row in versions.values() {
                    intersect(&mut common, row.window);
                }
                CachedScope {
                    stamp,
                    versions: Arc::new(versions),
                    views: HashMap::new(),
                    common,
                    prior: None,
                }
            }
        };
        let scope = fresh.snapshot(visibility, context, members, writes);
        self.validate_scope(engine, &scope)?;
        *cached = Some(fresh);
        Ok(scope)
    }

    // A batch can span multiple SQLite statements. Discard its evidence if
    // a writer changed either store between projection and the last score.
    fn validate_scope(&self, engine: &Engine, scope: &Scope) -> Result<(), Error> {
        if self.stamp(engine)?.0 != scope.stamp {
            return Err(Error::Schema(
                "recognition scope changed during read".into(),
            ));
        }
        Ok(())
    }

    fn score_observation(
        &self,
        engine: &Engine,
        scope: &Scope,
        stimulus: &str,
    ) -> Result<RecognitionResult, Error> {
        let mut r = engine
            .recognize_prepared_excluding(stimulus, &scope.view.eligible, &scope.session_members)
            .map_err(schema)?;
        self.verify_observation(scope, stimulus, &mut r)?;
        Ok(r)
    }

    fn verify_observation(
        &self,
        scope: &Scope,
        stimulus: &str,
        r: &mut RecognitionResult,
    ) -> Result<(), Error> {
        if let Verdict::Recognized { memory_id } = &r.verdict {
            let hash = scope.hash(memory_id);
            if hash != Some(blake3::hash(stimulus.as_bytes()).to_hex().as_str()) {
                let prior = self
                    .get_memory(memory_id)?
                    .filter(|m| m.content_hash.as_deref() == hash)
                    .ok_or_else(|| {
                        Error::Schema("recognition winner changed during read".into())
                    })?;
                r.check_winner(stimulus, &prior.content);
            }
        }
        Ok(())
    }

    fn load_versions(&self, engine: &Engine) -> Result<Versions, Error> {
        let mut versions = Versions::new();
        self.sqlite
            .visit_prior_windows(|id, visibility, hash, window| {
                versions.insert(
                    Arc::from(id),
                    Version {
                        visibility,
                        window,
                        hash: hash.map(str::to_owned),
                        enrolled: false,
                    },
                );
            })
            .map_err(schema)?;
        engine
            .store()
            .visit_enrolled_versions(|id, hash| {
                if let Some(row) = versions.get_mut(id) {
                    row.enrolled = hash.is_some() && hash == row.hash.as_deref();
                }
            })
            .map_err(schema)?;
        Ok(versions)
    }

    // The new primary row has already been written but is not a prior.
    // Never reinforce on partial evidence: an unavailable runner-up can
    // turn an ambiguous match into a spurious winner.
    pub(super) fn reinforce_recurrence(
        &self,
        memory: &spectral_ingest::Memory,
        visibility: Visibility,
    ) -> Result<Option<Recurrence>, Error> {
        let engine = self
            .recognition
            .lock()
            .map_err(|e| Error::Schema(e.to_string()))?;
        let (stamp, writes) = self.stamp(&engine)?;
        let mut versions = self.load_versions(&engine)?;
        versions.remove(memory.id.as_str());
        let scope = Scope {
            stamp,
            writes,
            view: View::project(&versions, visibility),
            versions: Arc::new(versions),
            session_members: HashSet::new(),
        };
        if scope.view.missing != 0 {
            return Ok(None);
        }
        let rec = self.score_observation(&engine, &scope, &memory.content)?;
        self.validate_scope(&engine, &scope)?;
        drop(engine);
        let Verdict::Recognized { memory_id } = rec.verdict else {
            return Ok(None);
        };
        if rec.familiarity < RECURRENCE_MIN_FAMILIARITY {
            return Ok(None);
        }
        let Some(prior) = self.get_memory(&memory_id)? else {
            return Ok(None);
        };
        if !str_to_vis(&prior.visibility).allows(visibility)
            || prior.content_hash.as_deref() != scope.hash(&memory_id)
        {
            return Ok(None);
        }
        self.reinforce_by_id(&prior.key, RECURRENCE_STRENGTH)?;
        Ok(Some(Recurrence {
            matched_memory_id: memory_id,
            familiarity: rec.familiarity,
        }))
    }

    /// Score only live, visible, version-matched fingerprints. Like recall,
    /// Private includes all levels. Unlike unscoped recognition, a missing
    /// sidecar is an error. Use encounter to distinguish incomplete coverage.
    pub fn recognize_scoped(
        &self,
        stimulus: &str,
        visibility: Visibility,
    ) -> Result<RecognitionResult, Error> {
        Ok(self
            .recognize_observations(&[stimulus], visibility)?
            .remove(0))
    }

    /// Resolve eligibility once per observation batch, never for query-only turns.
    pub fn recognize_observations(
        &self,
        observations: &[&str],
        visibility: Visibility,
    ) -> Result<Vec<RecognitionResult>, Error> {
        if observations.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self.score_batch(observations, visibility, None)?.0)
    }

    fn begin_scoring(
        &self,
        visibility: Visibility,
        context: Option<&RecognitionContext>,
    ) -> Result<(std::sync::MutexGuard<'_, Engine>, Scope), Error> {
        if self.recognition_degraded() {
            return Err(Error::Schema("recognition index unavailable".into()));
        }
        let engine = self
            .recognition
            .lock()
            .map_err(|e| Error::Schema(e.to_string()))?;
        let scope = self.scope(&engine, visibility, context)?;
        if scope.view.missing != 0 {
            return Err(Error::Schema(
                "incomplete recognition index; run repair_derivations on a writable brain".into(),
            ));
        }
        Ok((engine, scope))
    }

    fn score_batch(
        &self,
        observations: &[&str],
        visibility: Visibility,
        context: Option<&RecognitionContext>,
    ) -> Result<(Vec<RecognitionResult>, Scope), Error> {
        let (engine, scope) = self.begin_scoring(visibility, context)?;
        let mut results = engine
            .recognize_prepared_batch_excluding(
                observations,
                &scope.view.eligible,
                &scope.session_members,
            )
            .map_err(schema)?;
        for (stimulus, result) in observations.iter().zip(&mut results) {
            self.verify_observation(&scope, stimulus, result)?;
        }
        self.validate_scope(&engine, &scope)?;
        Ok((results, scope))
    }

    // Do not attach history to a stale winner. Local metadata edits can
    // leave the content revision unchanged, while another connection's
    // commits always invalidate it. Only re-read links after local writes.
    fn validate_situation(&self, scope: &Scope, session: Option<&str>) -> Result<(), Error> {
        let state = self.sqlite.recognition_read_state().map_err(schema)?;
        let changed = || Error::Schema("recognition scope changed during situation lookup".into());
        if state.0 != scope.stamp.primary {
            return Err(changed());
        }
        if let Some(id) = session.filter(|_| scope.writes != state.1) {
            let current = self
                .sqlite
                .recognition_session_members(id)
                .map_err(schema)?;
            // An unrelated ledger write is harmless. A write during the
            // recheck leaves the result uncertain, so discard it.
            if current != scope.session_members
                || self.sqlite.recognition_read_state().map_err(schema)? != state
            {
                return Err(changed());
            }
        }
        Ok(())
    }

    /// Read-only word-order evidence on the actual prior candidates. The
    /// clearance, clock and excluded session apply before the top five are
    /// chosen. A model score never changes the winner or bypasses a veto.
    pub fn review_recognition(
        &self,
        observed: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        model: &spectral_recognition::order::OrderModel,
    ) -> Result<(RecognitionResult, spectral_recognition::order::TraceReviews), Error> {
        let (mut results, scope) = self.score_batch(&[observed], visibility, Some(context))?;
        let result = results.remove(0);
        let review = self.review_checked(
            &scope,
            visibility,
            context,
            result.traces.iter().take(5),
            |texts| model.review_traces(observed, &result, |id| texts.get(id).map(String::as_str)),
        )?;
        Ok((result, review))
    }

    /// Review complete groups of equally strong candidates in a separate
    /// window. Keep the ordinary winner, conflict check and displayed traces.
    pub fn review_consensus(
        &self,
        observed: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        model: &spectral_recognition::order::OrderModel,
    ) -> Result<(RecognitionResult, spectral_recognition::order::Consensus), Error> {
        let (mut engine, scope) = self.begin_scoring(visibility, Some(context))?;
        let (mut result, window) = engine
            .recognize_prepared_for_review(observed, &scope.view.eligible, &scope.session_members)
            .map_err(schema)?;
        self.verify_observation(&scope, observed, &mut result)?;
        self.validate_scope(&engine, &scope)?;
        drop(engine);
        let review = self.review_checked(
            &scope,
            visibility,
            context,
            window.traces().iter(),
            |texts| window.review(observed, model, |id| texts.get(id).map(String::as_str)),
        )?;
        Ok((result, review))
    }

    fn review_checked<'a, T>(
        &self,
        scope: &Scope,
        visibility: Visibility,
        context: &RecognitionContext,
        traces: impl Iterator<Item = &'a spectral_recognition::TraceMatch>,
        review: impl FnOnce(&HashMap<&str, String>) -> Option<T>,
    ) -> Result<T, Error> {
        let changed = || Error::Schema("recognition candidate changed during review".into());
        let mut sources = Vec::new();
        for trace in traces {
            let id = trace.memory_id.as_str();
            let expected = scope.hash(id).ok_or_else(changed)?;
            if scope.session_members.contains(id) {
                return Err(changed());
            }
            sources.push((id, expected));
        }
        let texts = self
            .sqlite
            .review_texts(visibility, &sources)
            .map_err(schema)?;
        let checked = review(&texts).ok_or_else(changed)?;
        let engine = self
            .recognition
            .lock()
            .map_err(|e| Error::Schema(e.to_string()))?;
        self.validate_scope(&engine, scope)?;
        self.validate_situation(scope, context.session_id.as_deref())?;
        Ok(checked)
    }

    /// Match a short episode and inspect the use history of the identified
    /// observations. No recall, delivery receipt, or feedback is created.
    pub fn recognize_situation(
        &self,
        observations: &[&str],
        visibility: Visibility,
        context: &spectral_cascade::RecognitionContext,
        limit: usize,
    ) -> Result<Situation, Error> {
        if observations.is_empty() {
            return Ok(Situation::default());
        }
        let (recognition, scope) = self.score_batch(observations, visibility, Some(context))?;
        let evidence = self
            .sqlite
            .sequence_evidence(
                observations,
                visibility,
                context.now,
                context.session_id.as_deref(),
                limit,
                true,
            )
            .map_err(schema)?;
        let (sequence, completion) = match evidence {
            Some(SequenceEvidence::Consecutive(run)) => (Some(run), None),
            Some(SequenceEvidence::Completion(run)) => (None, Some(run)),
            None => (None, None),
        };
        let matched = sequence
            .as_ref()
            .map(|s| &s.matched)
            .or_else(|| completion.as_ref().map(|s| &s.matched));
        // An aligned record has byte or formatting proof even if its
        // independent fingerprint verdict was ambiguous. Never use the
        // recovered step, the follow-ups or an unverified runner-up.
        let identify = |i: usize| {
            if let Some(records) = matched {
                return Some(records[i].id.as_str());
            }
            match &recognition[i].verdict {
                Verdict::Recognized { memory_id } => Some(memory_id.as_str()),
                _ => None,
            }
        };
        let used_together = match identify(observations.len() - 1) {
            Some(id) => self
                .sqlite
                .used_together_in_context(
                    id,
                    visibility,
                    context.now,
                    context.session_id.as_deref(),
                    limit.min(3),
                )
                .map_err(schema)?,
            None => Vec::new(),
        };
        let mut connections = Vec::new();
        if (2..=16).contains(&observations.len()) && limit > 0 {
            let anchors: Vec<_> = (0..observations.len())
                .filter_map(|observation| {
                    let id = identify(observation)?;
                    Some(UseAnchor {
                        observation,
                        cue: observations[observation],
                        id,
                        hash: scope.hash(id)?,
                    })
                })
                .collect();
            connections = self
                .sqlite
                .shared_connections(
                    &anchors,
                    visibility,
                    context.now,
                    context.session_id.as_deref(),
                    limit.min(3),
                )
                .map_err(schema)?;
        }
        self.validate_situation(&scope, context.session_id.as_deref())?;
        Ok(Situation {
            recognition,
            sequence,
            completion,
            connections,
            used_together,
        })
    }

    /// Rank up to 40 direct hits without feedback, then mix in visible
    /// neighbors from the same episodes. The cutoff is inclusive.
    pub fn recall_dialogue(
        &self,
        query: &str,
        visibility: Visibility,
        context: &spectral_cascade::RecognitionContext,
        max_turns: usize,
        max_bytes: usize,
    ) -> Result<Vec<DialogueTurn>, Error> {
        if max_turns == 0 || max_bytes == 0 || query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let config = crate::cascade_layers::CascadePipelineConfig {
            apply_ambient_boost: false,
            write_back: false,
            ..Default::default()
        };
        let ranked = self.recall_cascade_scoped(query, context, &config, visibility)?;
        self.dialogue_for_hits(
            &ranked.merged_hits,
            visibility,
            context,
            max_turns,
            max_bytes,
        )
    }

    /// Reuse the selected order. A reviewed turn must not seed its dialogue
    /// with the results of a different candidate search.
    pub fn dialogue_for_hits(
        &self,
        hits: &[spectral_ingest::MemoryHit],
        visibility: Visibility,
        context: &spectral_cascade::RecognitionContext,
        max_turns: usize,
        max_bytes: usize,
    ) -> Result<Vec<DialogueTurn>, Error> {
        self.sqlite
            .dialogue_context(hits, visibility, context.now, max_turns, max_bytes)
            .map_err(schema)
    }

    /// Chronological neighborhoods from this same shortlist and clock.
    pub fn windows_for_hits(
        &self,
        hits: &[spectral_ingest::MemoryHit],
        visibility: Visibility,
        context: &spectral_cascade::RecognitionContext,
    ) -> Result<Vec<Vec<DialogueTurn>>, Error> {
        self.sqlite
            .dialogue_windows(hits, visibility, context.now)
            .map_err(schema)
    }

    /// Repeated, version-matched co-use, independent of episode membership.
    pub fn used_together(
        &self,
        id: &str,
        visibility: Visibility,
        before: chrono::DateTime<chrono::Utc>,
        limit: usize,
    ) -> Result<Vec<UsedTogether>, Error> {
        self.sqlite
            .used_together(id, visibility, before, limit)
            .map_err(schema)
    }

    /// Both sets of independent reports used to prepare an observed turn.
    pub fn situation_history(
        &self,
        observations: &[&str],
        visibility: Visibility,
        context: &RecognitionContext,
    ) -> Result<spectral_ingest::sqlite_store::encounter::SituationHistory, Error> {
        self.sqlite
            .situation_history(
                observations,
                visibility,
                context.now,
                context.session_id.as_deref(),
            )
            .map_err(schema)
    }

    /// Explicit feedback for the exact observed situation, outside the live session.
    pub fn situation_outcomes(
        &self,
        observations: &[&str],
        visibility: Visibility,
        context: &spectral_cascade::RecognitionContext,
    ) -> Result<Vec<spectral_ingest::sqlite_store::encounter::SituationOutcome>, Error> {
        self.sqlite
            .situation_outcomes(
                observations,
                visibility,
                context.now,
                context.session_id.as_deref(),
            )
            .map_err(schema)
    }

    /// Explicit feedback for prior sessions matching the same normalized
    /// structural template (e.g. differing only in row numbers, host indices,
    /// timestamps or IDs). Kept separate from exact [Self::situation_outcomes].
    pub fn situation_outcomes_by_template(
        &self,
        observations: &[&str],
        visibility: Visibility,
        context: &spectral_cascade::RecognitionContext,
        exclude_exact: bool,
    ) -> Result<Vec<spectral_ingest::sqlite_store::encounter::SituationOutcome>, Error> {
        self.sqlite
            .situation_outcomes_by_template(
                observations,
                visibility,
                context.now,
                context.session_id.as_deref(),
                exclude_exact,
            )
            .map_err(schema)
    }

    /// Scoped, version-bound summary of committed outcomes in the durable turn
    /// ledger for candidate memory keys at this clock, excluding the active
    /// session. Read-only.
    pub fn ledger_outcomes_for_keys(
        &self,
        keys: &[&str],
        visibility: Visibility,
        context: &spectral_cascade::RecognitionContext,
    ) -> Result<
        HashMap<String, spectral_ingest::sqlite_store::encounter::LedgerOutcomeSummary>,
        Error,
    > {
        self.flush_turn_deliveries()?;
        self.sqlite
            .ledger_outcomes_for_keys(keys, visibility, context.now, context.session_id.as_deref())
            .map_err(schema)
    }

    /// Track primary changes across a multi-stage turn, including external
    /// writers. Evidence collected across a revision must be retried.
    pub fn turn_revision(&self) -> Result<(u64, i64), Error> {
        self.sqlite.recognition_revision().map_err(schema)
    }

    /// Retrieve only promoted keys from the original scoped turn revision.
    pub fn promoted_review_hits(
        &self,
        keys: &[&str],
        visibility: Visibility,
        context: &RecognitionContext,
        revision: (u64, i64),
    ) -> Result<Vec<spectral_ingest::MemoryHit>, Error> {
        self.sqlite
            .promoted_review_hits(keys, visibility, context.now, revision)
            .map_err(schema)
    }

    pub fn rank_turn_sources<'a>(
        &self,
        query: &str,
        visibility: Visibility,
        context: &spectral_cascade::RecognitionContext,
        search: impl Into<spectral_ingest::sqlite_store::encounter::DocumentSearch<'a>>,
        prior: &[spectral_ingest::sqlite_store::encounter::SituationOutcome],
    ) -> Result<spectral_ingest::sqlite_store::encounter::RankedSources, Error> {
        self.sqlite
            .rank_turn_sources(query, visibility, context.now, search, prior)
            .map_err(schema)
    }

    /// Snapshot the messages visible at this clock for conversation search.
    pub fn conversation_index(
        &self,
        visibility: Visibility,
        context: &RecognitionContext,
        embedder: Option<std::sync::Arc<dyn spectral_ingest::document::Embedder>>,
    ) -> Result<spectral_ingest::document::ConversationIndex, Error> {
        self.sqlite
            .conversation_index(visibility, context.now, embedder)
            .map_err(schema)
    }

    /// Snapshot visible messages with persistent per-memory vector caching in
    /// `memory_vectors`, keyed by `(memory_id, model_id, content_hash)`.
    pub fn conversation_index_cached(
        &self,
        visibility: Visibility,
        context: &RecognitionContext,
        model_id: &str,
        embedder: std::sync::Arc<dyn spectral_ingest::document::Embedder>,
    ) -> Result<spectral_ingest::document::ConversationIndex, Error> {
        self.sqlite
            .conversation_index_cached(visibility, context.now, model_id, embedder)
            .map_err(schema)
    }

    /// Bring a conversation index up to date, as a fresh one would be.
    pub fn refresh_conversation_index(
        &self,
        index: &mut spectral_ingest::document::ConversationIndex,
        context: &RecognitionContext,
    ) -> Result<spectral_ingest::document::ConversationChanges, Error> {
        self.sqlite
            .refresh_conversation_index(index, context.now)
            .map_err(schema)
    }

    /// Search conversations and read the selected messages at this clock.
    pub fn conversation_hits(
        &self,
        index: Option<&spectral_ingest::document::ConversationIndex>,
        query: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        max_messages: usize,
        max_bytes: usize,
    ) -> Result<spectral_ingest::sqlite_store::encounter::ConversationHits, Error> {
        self.sqlite
            .conversation_hits(
                index,
                query,
                visibility,
                context.now,
                max_messages,
                max_bytes,
            )
            .map_err(schema)
    }

    /// Search conversations with the index this brain keeps for the
    /// audience. The first search builds it. Each later one refreshes it at
    /// `context.now` first, so it costs about what a refresh does.
    /// `cues` chooses the rule. Searches by different threads wait for each
    /// other.
    pub fn kept_conversation_hits(
        &self,
        query: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        cues: ConversationCues,
        max_messages: usize,
        max_bytes: usize,
    ) -> Result<spectral_ingest::sqlite_store::encounter::ConversationHits, Error> {
        self.with_kept_index(visibility, context, cues, |index| {
            self.conversation_hits(
                Some(index),
                query,
                visibility,
                context,
                max_messages,
                max_bytes,
            )
        })
    }

    /// The retained rows belong to an audience. Scoring settings belong to
    /// a single request, including when switching between retrieval policies.
    pub(super) fn with_kept_index<T>(
        &self,
        visibility: Visibility,
        context: &RecognitionContext,
        cues: ConversationCues,
        search: impl FnOnce(&spectral_ingest::document::ConversationIndex) -> Result<T, Error>,
    ) -> Result<T, Error> {
        // An index is out of the list while it changes, so the list is whole
        // even after a panic. After a failed refresh the next search starts
        // from a new index.
        let mut kept = match self.kept_conversations.lock() {
            Ok(kept) => kept,
            Err(poisoned) => poisoned.into_inner(),
        };
        let held = kept.iter().position(|i| i.visibility() == visibility);
        let mut index = match held.map(|at| kept.swap_remove(at)) {
            Some(mut index) => {
                self.refresh_conversation_index(&mut index, context)?;
                index
            }
            None => self.conversation_index(visibility, context, None)?,
        };
        index.set_speaker_cue(cues.speaker);
        index.set_date_cue(cues.dates);
        index.set_event_date_cue(cues.event_dates);
        index.set_isolate_notes(cues.isolate_notes);
        let found = search(&index);
        kept.push(index);
        found
    }

    /// Forget every kept conversation index. The next search builds anew.
    pub(crate) fn drop_kept_conversations(&self) {
        let mut kept = match self.kept_conversations.lock() {
            Ok(kept) => kept,
            Err(poisoned) => poisoned.into_inner(),
        };
        kept.clear();
    }

    /// Verify the requested citation prefix, including deferred receipts.
    pub fn citation_sources(
        &self,
        occurrence: &str,
        visibility: Visibility,
        count: usize,
    ) -> Result<Vec<EncounterMemory>, Error> {
        self.flush_turn_deliveries()?;
        self.sqlite
            .citation_sources(occurrence, visibility, count)
            .map_err(schema)
    }

    pub fn review_delivery(
        &self,
        occurrence: &str,
        query: &str,
        visibility: Visibility,
        judgments: &[(&str, spectral_ingest::document::ReviewJudgment)],
    ) -> Result<spectral_ingest::document::SourceReview, Error> {
        self.flush_turn_deliveries()?;
        self.sqlite
            .review_delivery(occurrence, query, visibility, judgments)
            .map_err(schema)
    }

    /// Remove the link only. This is a local whole-brain operation.
    pub fn unlink_situation(&self, observations: &[&str]) -> Result<usize, Error> {
        self.ensure_writable("unlink_situation")?;
        self.flush_turn_deliveries()?;
        self.sqlite.unlink_situation(observations).map_err(schema)
    }

    /// Remove template-matched situation links across all scopes and sessions.
    pub fn unlink_situation_template(&self, observations: &[&str]) -> Result<usize, Error> {
        self.ensure_writable("unlink_situation_template")?;
        self.flush_turn_deliveries()?;
        self.sqlite
            .unlink_situation_template(observations)
            .map_err(schema)
    }

    /// Snapshot the visible, current records outside this session for
    /// read-only review. No receipt is created and no score is updated.
    pub fn review_snapshot(
        &self,
        visibility: Visibility,
        context: &RecognitionContext,
    ) -> Result<Vec<spectral_core::review::ReviewRecord>, Error> {
        self.sqlite
            .review_snapshot(visibility, context.now, context.session_id.as_deref())
            .map_err(schema)
    }

    /// Compare outcomes across recurring visible episodes at this clock.
    pub fn episode_index(
        &self,
        visibility: Visibility,
        context: &spectral_cascade::RecognitionContext,
    ) -> Result<spectral_ingest::sqlite_store::encounter::EpisodeIndex, Error> {
        self.sqlite
            .episode_index(visibility, context.now, context.session_id.as_deref())
            .map_err(schema)
    }

    /// Compare historical actions taken in similar observed circumstances.
    /// Both wing names are explicit. Unrelated or ambiguous episodes are omitted.
    pub fn workflow_index(
        &self,
        visibility: Visibility,
        context: &spectral_cascade::RecognitionContext,
        observation_wing: &str,
        action_wing: &str,
    ) -> Result<spectral_ingest::sqlite_store::encounter::WorkflowIndex, Error> {
        self.sqlite
            .workflow_index(
                visibility,
                context.now,
                context.session_id.as_deref(),
                observation_wing,
                action_wing,
            )
            .map_err(schema)
    }

    /// Build a workflow snapshot with an explicit action comparison rule.
    pub fn workflow_index_with(
        &self,
        visibility: Visibility,
        context: &spectral_cascade::RecognitionContext,
        observation_wing: &str,
        action_wing: &str,
        config: spectral_ingest::sqlite_store::encounter::WorkflowConfig,
    ) -> Result<spectral_ingest::sqlite_store::encounter::WorkflowIndex, Error> {
        self.sqlite
            .workflow_index_with(
                visibility,
                context.now,
                context.session_id.as_deref(),
                observation_wing,
                action_wing,
                config,
            )
            .map_err(schema)
    }

    /// Guard inspect-only workflow evidence with the same owner, clearance,
    /// session and historical view as the delivery.
    pub fn verify_workflow(
        &self,
        evidence: &spectral_ingest::sqlite_store::encounter::WorkflowEvidence,
        visibility: Visibility,
        context: &spectral_cascade::RecognitionContext,
    ) -> Result<(), Error> {
        self.sqlite
            .verify_workflow(
                evidence,
                visibility,
                context.now,
                context.session_id.as_deref(),
            )
            .map_err(schema)
    }

    /// Restricted snapshot for one final cue. Use episode_index for arbitrary queries.
    pub fn episodes_for_cue(
        &self,
        visibility: Visibility,
        context: &spectral_cascade::RecognitionContext,
        cue: &str,
    ) -> Result<spectral_ingest::sqlite_store::encounter::EpisodeIndex, Error> {
        self.sqlite
            .episodes_for_cue(visibility, context.now, context.session_id.as_deref(), cue)
            .map_err(schema)
    }

    /// Restricted snapshot for both exact and structural matches of this cue.
    pub fn episodes_for_pattern(
        &self,
        visibility: Visibility,
        context: &spectral_cascade::RecognitionContext,
        cue: &str,
    ) -> Result<spectral_ingest::sqlite_store::encounter::EpisodeIndex, Error> {
        self.sqlite
            .episodes_for_pattern(visibility, context.now, context.session_id.as_deref(), cue)
            .map_err(schema)
    }

    /// Find a single prior run without scanning the recognition sidecar.
    /// Pass independent observations from this session in chronological order.
    pub fn recognize_sequence(
        &self,
        observations: &[&str],
        visibility: Visibility,
        context: &spectral_cascade::RecognitionContext,
        max_following: usize,
    ) -> Result<Option<SequenceMatch>, Error> {
        self.sqlite
            .recognize_sequence(
                observations,
                visibility,
                context.now,
                context.session_id.as_deref(),
                max_following,
            )
            .map_err(schema)
    }

    /// What happened after the latest exact occurrence, or after a single
    /// recognized trace? Pure read. No episode summaries or unrelated recalls.
    pub fn encounter(
        &self,
        stimulus: &str,
        visibility: Visibility,
        max_following: usize,
    ) -> Result<Encounter, Error> {
        let engine = self
            .recognition
            .lock()
            .map_err(|e| Error::Schema(e.to_string()))?;
        let scope = self.scope(&engine, visibility, None)?;
        let recognition = if !self.recognition_degraded() && scope.view.missing == 0 {
            Some(self.score_observation(&engine, &scope, stimulus)?)
        } else {
            None
        };
        self.validate_scope(&engine, &scope)?;
        drop(engine);
        let winner = match recognition.as_ref().map(|r| &r.verdict) {
            Some(Verdict::Recognized { memory_id }) => {
                Some((memory_id.as_str(), scope.hash(memory_id)))
            }
            _ => None,
        };
        let history = self
            .sqlite
            .encounter_history(stimulus, visibility, winner, max_following)
            .map_err(schema)?;
        let used_together = match &history {
            Some(h) if !matches!(h.basis, MatchBasis::Exact { occurrences } if occurrences > 1) => {
                self.used_together(
                    &h.prior.id,
                    visibility,
                    chrono::Utc::now(),
                    max_following.min(3),
                )?
            }
            _ => Vec::new(),
        };
        Ok(Encounter {
            recognition,
            history,
            used_together,
        })
    }
}

#[cfg(test)]
mod situation_validation_tests {
    use super::*;
    use crate::brain::{BrainConfig, RememberOpts};

    #[test]
    fn recheck_links_if_metadata_changes_after_scoring() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let brain = Brain::open(BrainConfig {
            data_dir: root.path().to_owned(),
            ontology_path: "tests/fixtures/brain_ontology.toml".into(),
            ..Default::default()
        })?;
        let cue = "The ferry entered the harbour before the storm";
        let save = |session: Option<&str>| {
            brain.remember_with(
                "ferry",
                cue,
                RememberOpts {
                    visibility: Visibility::Public,
                    session_id: session.map(str::to_owned),
                    created_at: Some("2024-02-01T00:00:00Z".parse().unwrap()),
                    episode_id: Some("episode".into()),
                    ..Default::default()
                },
            )
        };
        save(None)?;
        let ctx = RecognitionContext::empty()
            .with_session("current")
            .with_now("2025-01-01T00:00:00Z".parse()?);
        let (_, scope) = brain.score_batch(&[cue], Visibility::Public, Some(&ctx))?;
        brain.validate_situation(&scope, Some("current"))?;
        // The same primary connection wrote a different session. Neither
        // the content revision nor this request's exclusions changed.
        save(Some("elsewhere"))?;
        let (revision, writes) = brain.sqlite.recognition_read_state()?;
        assert_eq!(revision, scope.stamp.primary);
        assert_ne!(writes, scope.writes);
        brain.validate_situation(&scope, Some("current"))?;
        // A new association for the caller invalidates the earlier score,
        // even though the winning observation has exactly the same hash.
        save(Some("current"))?;
        assert_eq!(brain.sqlite.recognition_revision()?, scope.stamp.primary);
        assert!(brain.validate_situation(&scope, Some("current")).is_err());
        let next = brain.recognize_situation(&[cue], Visibility::Public, &ctx, 0)?;
        assert_eq!(next.recognition[0].verdict, Verdict::Novel);
        Ok(())
    }
}

/// The optional parts of conversation search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConversationCues {
    /// Who said each message.
    pub speaker: bool,
    /// A day or month the question names (matched against observation time).
    pub dates: bool,
    /// Mentioned or relative event dates inside message text.
    pub event_dates: bool,
    /// Prevent unlabeled note episodes from sharing neighbor or episode scores.
    pub isolate_notes: bool,
}

#[cfg(test)]
mod kept_conversation_tests {
    use super::*;
    use crate::brain::{BrainConfig, RememberOpts};

    #[test]
    fn the_kept_index_stays_current_and_forgetting_drops_it() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let brain = Brain::open(BrainConfig {
            data_dir: root.path().to_owned(),
            ontology_path: "tests/fixtures/brain_ontology.toml".into(),
            ..Default::default()
        })?;
        let start: DateTime<Utc> = "2026-03-01T09:00:00Z".parse()?;
        let say = |key: &str, minute: i64, text: &str| {
            brain.remember_with(
                key,
                text,
                RememberOpts {
                    visibility: Visibility::Public,
                    episode_id: Some("trip".into()),
                    created_at: Some(start + chrono::Duration::minutes(minute)),
                    ..Default::default()
                },
            )
        };
        let at = |minute| {
            RecognitionContext::empty().with_now(start + chrono::Duration::minutes(minute))
        };
        let kept = || brain.kept_conversations.lock().unwrap().len();
        let cues = ConversationCues {
            speaker: true,
            dates: false,
            ..Default::default()
        };
        let search = |minute| {
            brain.kept_conversation_hits("ferry", Visibility::Public, &at(minute), cues, 40, 6_000)
        };
        say("a", 0, "Ana: When does the ferry leave?")?;
        assert!(search(60)?.reused_index);
        say("b", 1, "Ben: The ferry leaves at nine.")?;
        // A save, then an earlier and a later clock: each search refreshes
        // the kept index first, so it never needs a copy of its own.
        for minute in [60, 0, 60] {
            let found = search(minute)?;
            assert!(found.reused_index);
            assert_eq!(found.hits.len(), if minute == 0 { 1 } else { 2 });
        }
        let private =
            brain.kept_conversation_hits("ferry", Visibility::Private, &at(60), cues, 40, 6_000)?;
        assert!(private.reused_index);
        assert_eq!(kept(), 2);
        brain.forget("b")?;
        assert_eq!(kept(), 0);
        assert_eq!(search(60)?.hits.len(), 1);
        assert_eq!(kept(), 1);
        brain.vacuum()?;
        assert_eq!(kept(), 0);
        Ok(())
    }

    /// `forget` searches for the deleted text to check that it is gone.
    /// Those words must not stay behind as the words of a search.
    #[test]
    fn forgetting_keeps_no_words_of_any_search() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let brain = Brain::open(BrainConfig {
            data_dir: root.path().to_owned(),
            ontology_path: "tests/fixtures/brain_ontology.toml".into(),
            ..Default::default()
        })?;
        let now = RecognitionContext::empty().with_now("2100-01-01T00:00:00Z".parse()?);
        let kept = || brain.sqlite_store().kept_word_count();
        for (key, text) in [
            ("a", "the ferry timetable"),
            ("b", "the ferry leaves at nine"),
        ] {
            brain.remember(key, text, Visibility::Private)?;
        }
        for key in ["a", "b"] {
            brain.recall("ferry timetable", Visibility::Private)?;
            assert_eq!(kept(), 2);
            brain.recall_cascade_scoped(
                "ferry at nine",
                &now,
                &Default::default(),
                Visibility::Private,
            )?;
            assert!(kept() > 2);
            brain.forget(key)?;
            assert_eq!(kept(), 0);
        }
        Ok(())
    }
}
