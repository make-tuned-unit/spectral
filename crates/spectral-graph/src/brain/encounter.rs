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
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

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

/// How long the fingerprints of a note may take to follow it.
const CATCH_UP: Duration = Duration::from_millis(20);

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

/// When each note begins and stops being a prior, in order. A clock finds
/// the few notes it leaves out here and needs no pass over all of them.
struct Edges {
    starts: BTreeSet<(DateTime<Utc>, Arc<str>)>,
    /// Ends before `open` only.
    ends: BTreeSet<(DateTime<Utc>, Arc<str>)>,
    /// The latest end when this was built. Most notes share it.
    open: DateTime<Utc>,
    /// A note without a readable date is a prior for no clock.
    undated: HashSet<Arc<str>>,
}

impl Edges {
    fn of(versions: &Versions) -> Self {
        let windows = || {
            versions
                .iter()
                .filter_map(|(id, row)| Some((id, row.window?)))
        };
        let open = windows().map(|(_, w)| w.end).max();
        let mut edges = Self {
            starts: windows().map(|(id, w)| (w.start, Arc::clone(id))).collect(),
            ends: BTreeSet::new(),
            open: open.unwrap_or(DateTime::<Utc>::MAX_UTC),
            undated: HashSet::new(),
        };
        for (id, row) in versions {
            match row.window {
                Some(w) if w.end != edges.open => drop(edges.ends.insert((w.end, Arc::clone(id)))),
                Some(_) => {}
                None => drop(edges.undated.insert(Arc::clone(id))),
            }
        }
        edges
    }

    fn replace(
        &mut self,
        id: &Arc<str>,
        old: Option<Option<PriorWindow>>,
        new: Option<PriorWindow>,
    ) {
        match old {
            Some(Some(w)) => {
                self.starts.remove(&(w.start, Arc::clone(id)));
                self.ends.remove(&(w.end, Arc::clone(id)));
            }
            Some(None) => drop(self.undated.remove(id)),
            None => {}
        }
        match new {
            Some(w) => {
                self.starts.insert((w.start, Arc::clone(id)));
                if w.end != self.open {
                    self.ends.insert((w.end, Arc::clone(id)));
                }
            }
            None => drop(self.undated.insert(Arc::clone(id))),
        }
    }

    /// The notes whose window does not contain `now`, if they are few.
    fn outside(&self, now: DateTime<Utc>, most: usize) -> Option<Vec<Arc<str>>> {
        // At `open` the notes not listed in `ends` end as well.
        let next = now.checked_add_signed(chrono::Duration::nanoseconds(1))?;
        if now >= self.open {
            return None;
        }
        let first: (DateTime<Utc>, Arc<str>) = (next, Arc::from(""));
        let later = self.starts.range(&first..).map(|edge| &edge.1);
        let ended = self.ends.range(..&first).map(|edge| &edge.1);
        let mut ids = Vec::new();
        for id in self.undated.iter().chain(later).chain(ended) {
            if ids.len() == most {
                return None;
            }
            ids.push(Arc::clone(id));
        }
        Some(ids)
    }
}

struct Scope {
    stamp: Stamp,
    writes: u64,
    versions: Arc<Versions>,
    view: View,
    session_members: HashSet<String>,
    /// The session's notes and those the clock leaves out. Absent while
    /// the clock leaves out none.
    left_out: Option<HashSet<String>>,
}

impl Scope {
    fn hash(&self, id: &str) -> Option<&str> {
        self.versions.get(id)?.hash.as_deref()
    }

    /// What scoring must not see. Counts, ties and winners are those of a
    /// view without these notes.
    fn excluded(&self) -> &HashSet<String> {
        self.left_out.as_ref().unwrap_or(&self.session_members)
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
    edges: Option<Edges>,
}

impl CachedScope {
    fn snapshot(
        &mut self,
        visibility: Visibility,
        context: Option<&RecognitionContext>,
        session_members: HashSet<String>,
        writes: u64,
    ) -> Scope {
        let mut left_out = None;
        let mut view = match context.filter(|ctx| !self.common.contains(&ctx.now)) {
            Some(ctx) => match self.outside(ctx.now) {
                // The view of every note, less the few this clock leaves
                // out. Scoring skips them, so no view of its own is built.
                Some(ids) => {
                    let mut view = self.whole(visibility);
                    for id in &ids {
                        let row = &self.versions[id];
                        if !row.enrolled && row.visibility.allows(visibility) {
                            view.missing -= 1;
                        }
                    }
                    let ids = ids.iter().map(|id| id.to_string());
                    left_out = Some(ids.chain(session_members.iter().cloned()).collect());
                    view
                }
                None => self.prior_view(visibility, ctx.now),
            },
            None => self.whole(visibility),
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
            left_out,
        }
    }

    fn whole(&mut self, visibility: Visibility) -> View {
        self.views
            .entry(visibility)
            .or_insert_with(|| View::project(&self.versions, visibility))
            .clone()
    }

    fn outside(&mut self, now: DateTime<Utc>) -> Option<Vec<Arc<str>>> {
        #[cfg(test)]
        if NO_SHORTCUT.with(std::cell::Cell::get) {
            return None;
        }
        let most = (self.versions.len() / 16).max(64);
        self.edges
            .get_or_insert_with(|| Edges::of(&self.versions))
            .outside(now, most)
    }

    fn prior_view(&mut self, visibility: Visibility, now: DateTime<Utc>) -> View {
        if let Some(prior) = &self.prior {
            if prior.visibility == visibility && prior.clocks.contains(&now) {
                return prior.view.clone();
            }
        }
        #[cfg(test)]
        CLOCK_PASSES.with(|n| n.set(n.get() + 1));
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
        if let Some(edges) = &mut self.edges {
            edges.replace(&id, old.as_ref().map(|row| row.window), window);
        }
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
    Error::from_read(e, |text| format!("recognition: {text}"))
}

#[cfg(test)]
thread_local! {
    /// How often this thread read the versions of every note.
    static FULL_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How often this thread chose among all notes for one clock.
    static CLOCK_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Choose among all notes for every clock, as a reference.
    static NO_SHORTCUT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Brain {
    /// A save calls this once the note is in both stores, while it still
    /// holds the recognition lock. The kept view takes the one step that
    /// the next question would take. A second save before that question
    /// then finds a view that is one step behind again, not two.
    pub(super) fn follow_save(&self, engine: &Engine) {
        let Ok((stamp, _)) = self.stamp(engine) else {
            return;
        };
        let Ok(mut cached) = self.recognition_scope.lock() else {
            return;
        };
        if cached.as_ref().is_none_or(|kept| kept.stamp == stamp) {
            return;
        }
        // A step that cannot be taken leaves no view. The next question
        // reads every note, as it does today.
        *cached = cached
            .take()
            .and_then(|kept| kept.advance(self, engine, stamp).ok().flatten());
    }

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
                    edges: None,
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
            return Err(Error::Changed(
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
            .recognize_prepared_excluding(stimulus, &scope.view.eligible, scope.excluded())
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
                        Error::Changed("recognition winner changed during read".into())
                    })?;
                r.check_winner(stimulus, &prior.content);
            }
        }
        Ok(())
    }

    fn load_versions(&self, engine: &Engine) -> Result<Versions, Error> {
        #[cfg(test)]
        FULL_PASSES.with(|n| n.set(n.get() + 1));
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
        engine: Option<&Engine>,
        memory: &spectral_ingest::Memory,
        visibility: Visibility,
    ) -> Result<Option<Recurrence>, Error> {
        let engine = engine.ok_or_else(|| Error::Schema("recognition lock poisoned".into()))?;
        let (stamp, writes) = self.stamp(engine)?;
        let mut versions = self.load_versions(engine)?;
        versions.remove(memory.id.as_str());
        let scope = Scope {
            stamp,
            writes,
            view: View::project(&versions, visibility),
            versions: Arc::new(versions),
            session_members: HashSet::new(),
            left_out: None,
        };
        if scope.view.missing != 0 {
            return Ok(None);
        }
        let rec = self.score_observation(engine, &scope, &memory.content)?;
        self.validate_scope(engine, &scope)?;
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
        // Everyone who may read the earlier memory shares its score. Do not
        // let them see that a memory they may not read repeats it.
        if str_to_vis(&prior.visibility) <= visibility {
            self.reinforce_by_id(&prior.key, RECURRENCE_STRENGTH)?;
        }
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
        let start = Instant::now();
        loop {
            let engine = self
                .recognition
                .lock()
                .map_err(|e| Error::Schema(e.to_string()))?;
            let scope = self.scope(&engine, visibility, context)?;
            if scope.view.missing == 0 {
                return Ok((engine, scope));
            }
            // Another program saves a note first and its fingerprints next.
            if start.elapsed() >= CATCH_UP {
                return Err(Error::Schema(
                    "incomplete recognition index; run repair_derivations on a writable brain"
                        .into(),
                ));
            }
            drop(engine);
            std::thread::sleep(Duration::from_millis(1));
        }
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
                scope.excluded(),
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
        let changed = || Error::Changed("recognition scope changed during situation lookup".into());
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
            .recognize_prepared_for_review(observed, &scope.view.eligible, scope.excluded())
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
        let changed = || Error::Changed("recognition candidate changed during review".into());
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
    /// neighbors from the same episodes. Observations must precede the cutoff.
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
        if context.session_id.is_none() {
            return self
                .sqlite
                .dialogue_context(
                    &ranked.merged_hits,
                    visibility,
                    context.now,
                    max_turns,
                    max_bytes,
                )
                .map_err(schema);
        }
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
            .dialogue_context_in_session(
                hits,
                visibility,
                context.now,
                context.session_id.as_deref(),
                true,
                max_turns,
                max_bytes,
            )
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
            .dialogue_windows_in_session(
                hits,
                visibility,
                context.now,
                context.session_id.as_deref(),
            )
            .map_err(schema)
    }

    /// When the current text of each memory was observed, by memory ID. A
    /// corrected memory keeps its `created_at`, which its signature covers.
    pub fn observed_at(&self, ids: &[&str]) -> Result<HashMap<String, String>, Error> {
        self.sqlite.observed_at(ids).map_err(schema)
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
            .rank_turn_sources_in_session(
                query,
                visibility,
                context.now,
                context.session_id.as_deref(),
                search,
                prior,
            )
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
            .conversation_hits_in_session(
                index,
                query,
                visibility,
                context.now,
                context.session_id.as_deref(),
                true,
                max_messages,
                max_bytes,
            )
            .map_err(schema)
    }

    /// A snapshot lookup includes an observation at its clock. A request
    /// with an active session instead uses the same prior evidence as a turn.
    pub fn lookup_conversation(
        &self,
        index: Option<&spectral_ingest::document::ConversationIndex>,
        query: &str,
        visibility: Visibility,
        context: &RecognitionContext,
        max_messages: usize,
        max_bytes: usize,
    ) -> Result<spectral_ingest::sqlite_store::encounter::ConversationHits, Error> {
        if context.session_id.is_some() {
            return self.conversation_hits(
                index,
                query,
                visibility,
                context,
                max_messages,
                max_bytes,
            );
        }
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
    /// `cues` chooses the rule. Only searches at the same visibility share
    /// the lock that protects refresh and request-local scoring settings.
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
        // Take the index out while it changes. A failed refresh or a panic
        // leaves just this audience's slot empty for the next reader.
        let mut kept = self.kept_conversations[visibility as usize]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut index = match kept.take() {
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
        *kept = Some(index);
        found
    }

    /// Forget every kept conversation index. The next search builds anew.
    pub(crate) fn drop_kept_conversations(&self) {
        for slot in &self.kept_conversations {
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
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

    /// Return replacement judgments if a receipt has lost any of its sources.
    pub fn current_reviews(
        &self,
        reviews: &[spectral_ingest::document::SourceReview],
        visibility: Visibility,
    ) -> Result<Option<Vec<spectral_ingest::document::SourceReview>>, Error> {
        self.sqlite
            .current_reviews(reviews, visibility)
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

    /// Only the episode prefixes available to a live turn.
    pub fn episode_prefixes(
        &self,
        visibility: Visibility,
        context: &RecognitionContext,
        cue: &str,
        patterns: bool,
    ) -> Result<spectral_ingest::sqlite_store::encounter::EpisodeIndex, Error> {
        self.sqlite
            .episode_prefixes(
                visibility,
                context.now,
                context.session_id.as_deref(),
                cue,
                patterns,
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
    fn different_audiences_can_score_at_the_same_time() -> anyhow::Result<()> {
        use std::sync::mpsc;
        let root = tempfile::tempdir()?;
        let brain = Brain::open(BrainConfig {
            data_dir: root.path().to_owned(),
            ontology_path: "tests/fixtures/brain_ontology.toml".into(),
            ..Default::default()
        })?;
        let ctx = RecognitionContext::empty();
        let cues = ConversationCues::default();
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|threads| {
            brain.with_kept_index(Visibility::Private, &ctx, cues, |_| {
                threads.spawn(|| {
                    brain
                        .with_kept_index(Visibility::Public, &ctx, cues, |idx| {
                            tx.send(idx.visibility()).unwrap();
                            Ok(())
                        })
                        .unwrap()
                });
                // Holding the private lock until this point forces overlap.
                assert_eq!(
                    rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(),
                    Visibility::Public
                );
                Ok(())
            })
        })?;
        Ok(())
    }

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
        let kept = || {
            brain
                .kept_conversations
                .iter()
                .filter(|s| s.lock().unwrap().is_some())
                .count()
        };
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
        for minute in [60, 0, 1, 60] {
            let found = search(minute)?;
            assert!(found.reused_index);
            // An observation at the exact cutoff becomes prior evidence
            // on the next tick without invalidating the retained index.
            assert_eq!(found.hits.len(), minute.min(2) as usize);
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

#[cfg(test)]
mod following_saves_tests {
    use super::*;
    use crate::brain::{BrainConfig, RememberOpts};
    use Visibility::{Private, Public, Team};

    const TEXTS: [&str; 10] = [
        "The ferry entered the harbour before the storm reached the coast",
        "Ana booked two seats on the night train to the northern border",
        "The printer on the second floor needs a new drum and black toner",
        "Ben moved the weekly review from Tuesday morning to Thursday noon",
        "The garden gate is locked after eight and the key hangs in the shed",
        "Invoices above four thousand need a second signature from finance",
        "The backup of the archive server runs every night at half past two",
        "Carla prefers the window desk and brings her own keyboard and lamp",
        "The lighthouse tour starts at the old pier and takes ninety minutes",
        "Spare bulbs for the projector are in the grey cabinet by the stairs",
    ];

    fn open(dir: &std::path::Path, read_only: bool) -> Brain {
        Brain::open(BrainConfig {
            data_dir: dir.to_owned(),
            ontology_path: "tests/fixtures/brain_ontology.toml".into(),
            read_only,
            ..Default::default()
        })
        .unwrap()
    }

    fn start() -> DateTime<Utc> {
        "2026-03-01T09:00:00Z".parse().unwrap()
    }

    fn save(
        brain: &Brain,
        key: &str,
        text: &str,
        minute: i64,
        visibility: Visibility,
        session: Option<&str>,
    ) -> Result<(), Error> {
        let opts = RememberOpts {
            visibility,
            created_at: Some(start() + chrono::Duration::minutes(minute)),
            session_id: session.map(str::to_owned),
            ..Default::default()
        };
        brain.remember_with(key, text, opts).map(|_| ())
    }

    /// Everything recognition says to one audience, with and without a
    /// clock and a running session.
    fn answers(
        brain: &Brain,
        cues: &[&str],
        visibility: Visibility,
        minute: i64,
        session: Option<&str>,
    ) -> Result<String, Error> {
        let now = start() + chrono::Duration::minutes(minute);
        answers_at(brain, cues, visibility, now, session)
    }

    fn answers_at(
        brain: &Brain,
        cues: &[&str],
        visibility: Visibility,
        now: DateTime<Utc>,
        session: Option<&str>,
    ) -> Result<String, Error> {
        let mut context = RecognitionContext::empty().with_now(now);
        if let Some(id) = session {
            context = context.with_session(id);
        }
        Ok(format!(
            "{:?}\n{:?}",
            brain.recognize_observations(cues, visibility)?,
            brain.recognize_situation(cues, visibility, &context, 3)?
        ))
    }

    fn full_passes() -> usize {
        FULL_PASSES.with(std::cell::Cell::get)
    }

    fn clock_passes() -> usize {
        CLOCK_PASSES.with(std::cell::Cell::get)
    }

    /// What a brain opened just now answers, without counting its reading.
    /// It chooses among all notes for its clock and takes no shortcut.
    fn fresh(
        dir: &std::path::Path,
        cues: &[&str],
        visibility: Visibility,
        minute: i64,
        session: Option<&str>,
    ) -> Result<String, Error> {
        let now = start() + chrono::Duration::minutes(minute);
        fresh_at(dir, cues, visibility, now, session)
    }

    fn fresh_at(
        dir: &std::path::Path,
        cues: &[&str],
        visibility: Visibility,
        now: DateTime<Utc>,
        session: Option<&str>,
    ) -> Result<String, Error> {
        let before = (full_passes(), clock_passes());
        NO_SHORTCUT.with(|on| on.set(true));
        let said = answers_at(&open(dir, true), cues, visibility, now, session);
        NO_SHORTCUT.with(|on| on.set(false));
        FULL_PASSES.with(|n| n.set(before.0));
        CLOCK_PASSES.with(|n| n.set(before.1));
        said
    }

    /// Agents ask with the clock of their request. The notes saved since
    /// are left out, and no question chooses among all notes again.
    #[test]
    fn an_earlier_clock_leaves_out_the_later_notes() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let brain = open(root.path(), false);
        let told = |i: usize| format!("{} (told again, {i})", TEXTS[i % 10]);
        for i in 0..90 {
            let session = (i % 7 == 0).then_some("live");
            let audience = [Public, Private, Team][i % 3];
            save(
                &brain,
                &format!("n{i}"),
                &told(i),
                i as i64,
                audience,
                session,
            )?;
        }
        let (early, late) = (told(30), told(84));
        let cues = [early.as_str(), late.as_str(), "Nobody has said this before"];
        let heard = std::cell::RefCell::new(std::collections::HashSet::new());
        // A clock one nanosecond after a note is the first that knows it.
        let ask = |minute: i64, nanos: i64, audience, session, passes| -> anyhow::Result<()> {
            let now =
                start() + chrono::Duration::minutes(minute) + chrono::Duration::nanoseconds(nanos);
            let before = clock_passes();
            let kept = answers_at(&brain, &cues, audience, now, session)?;
            let name = format!("minute {minute} and {nanos} ns, {audience:?}, {session:?}");
            assert_eq!(clock_passes() - before, passes, "{name}");
            let whole = fresh_at(root.path(), &cues, audience, now, session)?;
            assert_eq!(kept, whole, "{name}");
            heard.borrow_mut().insert(kept);
            Ok(())
        };
        // Up to 64 later notes are left out, one more is a pass over all.
        for minute in [5_000, 89, 90, 85, 84, 60, 31, 30, 27, 26] {
            for nanos in [0, 1, 2] {
                ask(minute, nanos, Private, None, 0)?;
                ask(minute, nanos, Public, Some("live"), 0)?;
            }
        }
        ask(25, 1, Private, None, 0)?;
        ask(25, 0, Private, None, 1usize)?;
        ask(-5, 0, Team, Some("live"), 1)?;
        let different = heard.borrow().len();
        assert!(different > 12, "{different} different answers");
        // Notes saved, corrected and ended since then are left out as well.
        save(&brain, "n90", &told(84), 90, Public, None)?;
        save(&brain, "n70", &told(30), 91, Private, Some("live"))?;
        for (minute, nanos) in [(88, 0), (90, 0), (90, 1), (91, 0), (91, 1)] {
            ask(minute, nanos, Private, None, 0)?;
            ask(minute, nanos, Public, Some("live"), 0)?;
        }
        let other = rusqlite::Connection::open(root.path().join("memory.db"))?;
        let ends = (start() + chrono::Duration::minutes(86)).to_rfc3339();
        other.execute("UPDATE memories SET valid_to=?1 WHERE key='n84'", [&ends])?;
        let text = "The ferry left the old pier at noon";
        save(&brain, "n92", text, 92, Public, None)?;
        for minute in [84, 85, 86, 87, 5_000] {
            ask(minute, 0, Private, None, 0)?;
            ask(minute, -1, Private, None, 0)?;
        }
        // From the open end on every note has ended.
        let open_end = "9999-12-31T23:59:59.999Z".parse::<DateTime<Utc>>()? - start();
        let minute = open_end.num_minutes();
        let rest = open_end - chrono::Duration::minutes(minute);
        ask(minute, rest.num_nanoseconds().unwrap(), Private, None, 1)?;
        ask(4_200_000_000, 0, Private, None, 0)?;
        // A note that another program saved, still without fingerprints,
        // holds up no question dated before it.
        let later = (start() + chrono::Duration::minutes(95)).to_rfc3339();
        other.execute(
            "INSERT INTO memories(id,key,content,visibility,created_at)
             VALUES('raw','raw','A kettle nobody has described','public',?1)",
            [&later],
        )?;
        let earlier = RecognitionContext::empty().with_now(start() + chrono::Duration::minutes(93));
        let said = |brain: &Brain| brain.recognize_situation(&cues, Private, &earlier, 3);
        let kept = format!("{:?}", said(&brain)?);
        NO_SHORTCUT.with(|on| on.set(true));
        let whole = format!("{:?}", said(&open(root.path(), true))?);
        NO_SHORTCUT.with(|on| on.set(false));
        assert_eq!(kept, whole);
        assert!(answers(&brain, &cues, Private, 5_000, None).is_err());
        Ok(())
    }

    /// An agent saves what was said and what it answered, then asks. The
    /// second save must not send the question back to every note.
    #[test]
    fn saves_between_questions_cost_no_pass_over_every_note() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let brain = open(root.path(), false);
        for (i, text) in TEXTS.iter().enumerate() {
            save(&brain, &format!("old{i}"), text, i as i64, Public, None)?;
        }
        answers(&brain, &[TEXTS[0]], Public, 5_000, None)?;
        answers(&brain, &[TEXTS[0]], Private, 5_000, None)?;
        let before = full_passes();
        assert!(before > 0, "the counter does not see the first reading");
        for round in 0..12_usize {
            // One, two or three new notes, for either audience.
            for part in 0..=round % 3 {
                let text = format!(
                    "{} (told again, {round}.{part})",
                    TEXTS[(round + part) % 10]
                );
                let audience = [Public, Private, Team][(round + part) % 3];
                let minute = 100 + (round * 3 + part) as i64;
                save(
                    &brain,
                    &format!("new{round}-{part}"),
                    &text,
                    minute,
                    audience,
                    None,
                )?;
            }
            for audience in [Public, Private] {
                let cues = [
                    TEXTS[round % 10],
                    "Nobody has said anything like this before",
                ];
                let kept = answers(&brain, &cues, audience, 5_000, None)?;
                assert_eq!(full_passes(), before, "round {round} read every note again");
                assert_eq!(
                    kept,
                    fresh(root.path(), &cues, audience, 5_000, None)?,
                    "round {round}"
                );
            }
        }
        // The check above can fail: a deletion does send the next question
        // back to every note.
        brain.forget("new0-0")?;
        answers(&brain, &[TEXTS[0]], Public, 5_000, None)?;
        assert_eq!(full_passes(), before + 1);
        Ok(())
    }

    /// Saves, corrections, repeated saves and deletions in any order, asked
    /// at clocks before and after them: the kept view answers as a brain
    /// that was opened just now.
    #[test]
    fn any_mix_of_writes_answers_like_a_fresh_brain() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let brain = open(root.path(), false);
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut pick = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below as u64) as usize
        };
        let sessions = [None, Some("morning"), Some("evening")];
        let audiences = [Public, Team, Private];
        // A key keeps the audience it was first saved for.
        let mut keys: Vec<(String, Visibility)> = Vec::new();
        let (mut asked, mut differing) = (0, std::collections::HashSet::new());
        let mut made = 0;
        for round in 0..70 {
            for _ in 0..=pick(3) {
                let (text, minute) = (TEXTS[pick(10)], pick(2_000) as i64);
                let (audience, session) = (audiences[pick(3)], sessions[pick(3)]);
                match pick(10) {
                    0..=4 => {
                        made += 1;
                        let key = format!("k{made}");
                        let text = format!("{text} (version {round})");
                        save(&brain, &key, &text, minute, audience, session)?;
                        keys.push((key, audience));
                    }
                    5..=6 if !keys.is_empty() => {
                        let (key, audience) = &keys[pick(keys.len())];
                        let text = format!("{text} (corrected in {round})");
                        save(&brain, key, &text, minute, *audience, session)?;
                    }
                    7 if !keys.is_empty() => {
                        // The same words under the same key once more.
                        let (key, audience) = keys[pick(keys.len())].clone();
                        if let Some(stored) = brain.get_memory_by_key(&key)? {
                            save(&brain, &key, &stored.content, minute, audience, session)?;
                        }
                    }
                    8 if !keys.is_empty() => {
                        let (key, _) = keys.swap_remove(pick(keys.len()));
                        brain.forget(&key)?;
                    }
                    9 if !keys.is_empty() => {
                        // Another program ends a note.
                        let ends = (start() + chrono::Duration::minutes(minute)).to_rfc3339();
                        let key = &keys[pick(keys.len())].0;
                        rusqlite::Connection::open(root.path().join("memory.db"))?.execute(
                            "UPDATE memories SET valid_to=?1 WHERE key=?2",
                            [&ends, key],
                        )?;
                    }
                    _ => save(&brain, &format!("plain{round}"), text, minute, Public, None)?,
                }
            }
            for _ in 0..2 {
                let (audience, session) = (audiences[pick(3)], sessions[pick(3)]);
                let minute = match pick(8) {
                    // Often the very minute of some note.
                    0..=2 => pick(2_000) as i64,
                    n => [-5, 400, 1_000, 1_600, 5_000][n - 3],
                };
                let edited = format!("{} (version {})", TEXTS[pick(10)], pick(round + 1));
                let cues = [TEXTS[pick(10)], edited.as_str()];
                let kept = answers(&brain, &cues, audience, minute, session)?;
                let anew = fresh(root.path(), &cues, audience, minute, session)?;
                assert_eq!(kept, anew, "round {round}, {audience:?}, minute {minute}");
                asked += 1;
                differing.insert(kept);
            }
        }
        // Not a test of one answer given 140 times.
        assert!(
            differing.len() > asked / 3,
            "{} of {asked}",
            differing.len()
        );
        Ok(())
    }
}
