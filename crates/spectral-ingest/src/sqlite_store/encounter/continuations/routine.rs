//! A continuous routine and an exact replay share one ordered catalogue.
//! The live window holds only IDs found by byte equality in this snapshot.
//! A familiar topic or a predicted continuation cannot enter the window.
use super::replay::{Input, MAX_STEPS};
use super::{
    EncounterMemory, EpisodeIndex, EpisodeReplay, ReplayLocation, RoutineEpisodeStep, SqliteStore,
};
use crate::sqlite_store::encounter::revision::EpisodeScope;
use anyhow::Result;
use chrono::{DateTime, Utc};
use spectral_core::visibility::Visibility;
use std::collections::HashSet;
use std::sync::Arc;

/// A strict run catalogue can answer turn comparisons only if every
/// possible final cue has been accounted for. Keep no singleton text.
/// A hash collision merely sends the question back to the store.
#[derive(Default)]
pub(in crate::sqlite_store::encounter) struct PrefixCoverage {
    pub(super) partial: bool,
    singletons: HashSet<blake3::Hash>,
}

impl PrefixCoverage {
    fn template(text: &str) -> blake3::Hash {
        blake3::hash(super::template_only(text).as_bytes())
    }

    pub(super) fn singleton(&mut self, text: &str) {
        self.singletons.insert(Self::template(text));
    }

    fn covers(&self, cue: &str) -> bool {
        !self.partial
            && (self.singletons.is_empty() || !self.singletons.contains(&Self::template(cue)))
    }
}

/// Eligible records and up to sixteen consecutive, known observations.
/// The local episode and step numbers identify slots in this snapshot only.
#[derive(Clone)]
pub struct RoutineHistory {
    index: Arc<EpisodeIndex>,
    scope: Arc<EpisodeScope>,
    coverage: Arc<PrefixCoverage>,
    recent: [usize; MAX_STEPS],
    known: usize,
}

impl SqliteStore {
    /// Enroll each coherent, eligible run once. The callback sees exactly
    /// the records and offsets used for replay. No database lock is held
    /// during enrollment. A change during construction invalidates the read.
    pub fn routine_history(
        &self,
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
        mut enroll: impl FnMut(usize, &[RoutineEpisodeStep]),
    ) -> Result<RoutineHistory> {
        let mut scope = EpisodeScope::start(self, visibility, active_session)?;
        let mut coverage = PrefixCoverage::default();
        let episodes = self.ordered_episodes(
            visibility,
            before,
            active_session,
            2,
            |window| scope.include(window, before),
            Some(&mut coverage),
        )?;
        let mut index = EpisodeIndex::default();
        for (i, steps) in episodes.into_iter().enumerate() {
            enroll(i, &steps);
            index.add(steps.into_iter().map(|s| s.memory).collect());
        }
        scope.verify_built(self)?;
        Ok(RoutineHistory {
            index: Arc::new(index),
            scope: Arc::new(scope),
            coverage: Arc::new(coverage),
            recent: [0; MAX_STEPS],
            known: 0,
        })
    }
}

impl RoutineHistory {
    /// Limits for exact replay within the retained observation window.
    pub fn valid_window(steps: usize, max_skipped: usize) -> bool {
        (2..=MAX_STEPS).contains(&steps) && max_skipped <= MAX_STEPS
    }

    /// Check that the same set of earlier runs is still eligible.
    pub fn verify(
        &self,
        store: &SqliteStore,
        visibility: Visibility,
        now: DateTime<Utc>,
        active_session: Option<&str>,
    ) -> Result<()> {
        self.scope.verify(store, visibility, now, active_session)
    }

    /// Share only after verifying this frozen history at the turn's scope.
    /// Completeness applies to comparisons ending at this cue or its template.
    pub fn index_for_turn(&self, cue: &str) -> Option<Arc<EpisodeIndex>> {
        self.coverage.covers(cue).then(|| self.index.clone())
    }

    /// Share this snapshot's closed runs at their original scope. This
    /// catalogue covers non-literal endings, but may omit open prefixes.
    pub fn closed_index(&self) -> Arc<EpisodeIndex> {
        self.index.clone()
    }

    /// Borrow a catalogue record by the local coordinates used at enrollment.
    pub fn record(&self, episode: usize, step: usize) -> Option<&EncounterMemory> {
        self.index.episodes.get(episode)?.get(step)
    }

    /// Observe one independent input. Return the first record with those
    /// exact bytes for reusing text features only. This is not evidence of
    /// a unique occurrence. Unknown and blank inputs break the exact run.
    pub fn observe(&mut self, text: &str) -> Option<(usize, usize)> {
        let id = if text.trim_start().is_empty() {
            None
        } else {
            self.index.literals.id(&self.index.episodes, text)
        };
        let Some(id) = id else {
            self.known = 0;
            return None;
        };
        self.recent.copy_within(1.., 0);
        self.recent[MAX_STEPS - 1] = id;
        self.known = (self.known + 1).min(MAX_STEPS);
        let first = self.index.literals.positions(id)[0];
        Some((first.episode, first.end))
    }

    fn input(&self, steps: usize) -> Option<Input<'_>> {
        if !(2..=self.known).contains(&steps) {
            return None;
        }
        Some(Input::Known(&self.recent[MAX_STEPS - steps..]))
    }

    /// Verify exactly the last 2–16 inputs. Never shrink the requested
    /// window on an unknown observation. Gaps apply only to prior records.
    pub fn replay(&self, steps: usize, max_skipped: usize) -> Option<EpisodeReplay<'_>> {
        self.index.replay_input(self.input(steps)?, max_skipped)
    }

    /// Same comparison as [Self::replay], stopping at the second ending.
    pub fn replay_location(&self, steps: usize, max_skipped: usize) -> Option<ReplayLocation<'_>> {
        self.index
            .replay_location_input(self.input(steps)?, max_skipped)
    }
}
