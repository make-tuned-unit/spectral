//! Scoped, clock-bounded streaming routine recognition over visible prior
//! episodes.
//!
//! Bridges `spectral_recognition::StreamTracker` to the live `Brain` store:
//! references come strictly from visible, clock-bounded (`< context.now`),
//! non-active-session episodes with unambiguous timestamps. Every emitted event
//! carries verified `EncounterMemory` records so an agent can inspect both what
//! matched and what historically followed (or where the current run diverged)
//! without exposing raw episode/session IDs or triggering reinforcement.

use chrono::{DateTime, Datelike, Timelike, Utc};
use spectral_cascade::RecognitionContext;
use spectral_core::visibility::Visibility;
use spectral_ingest::sqlite_store::encounter::{
    EncounterMemory, EpisodeReplay, ReplayLocation, RoutineHistory,
};
use spectral_recognition::{
    extract_landmarks, make_cue, RecognitionConfig, Segment, StreamConfig, StreamEvent,
    StreamTracker,
};

use super::{Brain, Error};

/// Edge-triggered routine recognition event grounded in verified prior records.
#[derive(Debug, Clone, PartialEq)]
pub enum RoutineEvent {
    /// Live observations locked onto a recurring prior episode pattern.
    Locked {
        score: f64,
        /// Last matched historical step in that prior episode.
        matched_step: EncounterMemory,
        /// The next visible record in that prior episode, if any.
        next_expected: Option<EncounterMemory>,
    },
    /// Evidence shifted decisively to a different recurring prior episode.
    Transferred {
        score: f64,
        matched_step: EncounterMemory,
        next_expected: Option<EncounterMemory>,
    },
    /// The live stream diverged from the previously locked routine.
    Diverged {
        /// The historical step that was expected next when the routine broke.
        expected_step: Option<EncounterMemory>,
    },
}

/// A tentative position in a prior run. This is a topic and rhythm
/// match. Use [RoutineTracker::replay_location] to verify exact bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoutinePosition<'a> {
    pub matched_step: &'a EncounterMemory,
    pub next_expected: Option<&'a EncounterMemory>,
    /// Positive while holding the old match through an interruption.
    pub consecutive_misses: usize,
}

/// Frozen evidence from an independent observation stream. Tentative topic
/// matches and byte-exact placement are deliberately separate. No historical
/// record here is a delivery or an instruction to perform an action.
#[derive(Clone)]
pub struct RoutineEvidence {
    history: RoutineHistory,
    position: Option<(usize, usize, usize)>,
    range: Option<(DateTime<Utc>, DateTime<Utc>)>,
    steps: usize,
    max_skipped: usize,
}

impl RoutineEvidence {
    /// (Required recent inputs, maximum missing historical records).
    pub fn window(&self) -> (usize, usize) {
        (self.steps, self.max_skipped)
    }

    /// A tentative match may be held through a miss or disagree with the
    /// exact comparison. It never resolves an ambiguous placement.
    pub fn current_position(&self) -> Option<RoutinePosition<'_>> {
        position(&self.history, self.position)
    }

    /// Exact placement, stopping at the second distinct historical ending.
    pub fn replay_location(&self) -> Option<ReplayLocation<'_>> {
        self.history.replay_location(self.steps, self.max_skipped)
    }

    /// Shared catalogue for a turn ending in this observation. The caller
    /// must first verify the evidence at that turn's scope. A missing
    /// catalogue requires the regular prefix lookup.
    pub fn index_for_turn(
        &self,
        cue: &str,
    ) -> Option<std::sync::Arc<spectral_ingest::sqlite_store::encounter::EpisodeIndex>> {
        self.history.index_for_turn(cue)
    }

    /// Closed runs only, for fragment lookup at the original scope.
    /// Use [Self::index_for_turn] to check coverage of turn prefixes.
    pub fn closed_index(
        &self,
    ) -> std::sync::Arc<spectral_ingest::sqlite_store::encounter::EpisodeIndex> {
        self.history.closed_index()
    }

    /// Inspect all compatible paths, including disagreement and missing outcomes.
    pub fn replay(&self) -> Option<EpisodeReplay<'_>> {
        self.history.replay(self.steps, self.max_skipped)
    }
}

fn position(
    history: &RoutineHistory,
    slot: Option<(usize, usize, usize)>,
) -> Option<RoutinePosition<'_>> {
    let (episode, next, consecutive_misses) = slot?;
    Some(RoutinePosition {
        matched_step: history.record(episode, next.checked_sub(1)?)?,
        next_expected: history.record(episode, next),
        consecutive_misses,
    })
}

/// Read-only streaming routine tracker for one clearance, session and clock.
///
/// Feed independent observations in chronological order via [`Self::observe`].
/// Never feed retrieved memory text or predicted next steps back into it.
/// Discard and rebuild when records, clearance, clock or session change.
pub struct RoutineTracker {
    tracker: StreamTracker,
    history: RoutineHistory,
    rec_config: RecognitionConfig,
    // Only timestamps of nonblank observations, never the raw live text.
    range: Option<(DateTime<Utc>, DateTime<Utc>)>,
    reordered: bool,
}

impl RoutineTracker {
    /// Number of eligible prior episodes enrolled in this tracker.
    pub fn enrolled_episodes(&self) -> usize {
        self.tracker.segments().len()
    }

    /// Feed one independent live observation with its wing and timestamp.
    /// Returns any edge-triggered lock, transfer, or divergence events backed
    /// by the verified prior records.
    pub fn observe(
        &mut self,
        observation: &str,
        wing: &str,
        at: DateTime<Utc>,
    ) -> Vec<RoutineEvent> {
        if observation.trim_start().is_empty() || self.enrolled_episodes() == 0 {
            return Vec::new();
        }
        let (_, last) = self.range.get_or_insert((at, at));
        self.reordered |= at < *last;
        *last = at;
        let cue = match self.history.observe(observation) {
            Some((episode, step)) => self.tracker.segments()[episode].cues[step].in_context(
                wing,
                at.weekday().num_days_from_monday() as u8,
                at.hour() as u8,
            ),
            None => step_cue(observation, wing, at, &self.rec_config),
        };
        let raw_events = self.tracker.observe(&cue);
        let mut out = Vec::with_capacity(raw_events.len());
        for ev in raw_events {
            match ev {
                StreamEvent::LockAcquired {
                    segment_id,
                    offset,
                    score,
                } => {
                    if let Some((matched_step, next_expected)) = self.lookup(&segment_id, offset) {
                        out.push(RoutineEvent::Locked {
                            score,
                            matched_step,
                            next_expected,
                        });
                    }
                }
                StreamEvent::LockTransferred { to, score, .. } => {
                    if let Some((_, offset)) = self.tracker.current_lock() {
                        if let Some((matched_step, next_expected)) = self.lookup(&to, offset) {
                            out.push(RoutineEvent::Transferred {
                                score,
                                matched_step,
                                next_expected,
                            });
                        }
                    }
                }
                StreamEvent::LockLost {
                    segment_id,
                    at_offset,
                } => {
                    let expected_step = parse_seg_idx(&segment_id)
                        .and_then(|idx| self.history.record(idx, at_offset))
                        .cloned();
                    out.push(RoutineEvent::Diverged { expected_step });
                }
            }
        }
        out
    }

    /// Borrow the last tentative match. A positive miss count indicates
    /// that it is being held through an interruption.
    pub fn current_position(&self) -> Option<RoutinePosition<'_>> {
        position(&self.history, self.tracker.current_position())
    }

    /// Freeze a tentative position and one exact window. Cloning the
    /// bounded set of observation IDs shares the immutable catalogue.
    /// Delivery verifies the brain, audience, session and time interval.
    pub fn snapshot(&self, steps: usize, max_skipped: usize) -> Result<RoutineEvidence, Error> {
        if !RoutineHistory::valid_window(steps, max_skipped) {
            return Err(Error::Schema(
                "routine evidence requires 2–16 observations and 0–16 skipped records".into(),
            ));
        }
        if self.reordered {
            return Err(Error::Schema(
                "routine observations must be chronological".into(),
            ));
        }
        Ok(RoutineEvidence {
            history: self.history.clone(),
            position: self.tracker.current_position(),
            range: self.range,
            steps,
            max_skipped,
        })
    }

    /// Current locked routine step and its historical next record, if locked.
    pub fn current_lock(&self) -> Option<(EncounterMemory, Option<EncounterMemory>)> {
        let position = self.current_position()?;
        Some((
            position.matched_step.clone(),
            position.next_expected.cloned(),
        ))
    }

    /// Compare exactly the last 2–16 nonblank observations, with up to
    /// 16 missing historical steps. The tentative lock casts no vote.
    pub fn replay(&self, steps: usize, max_skipped: usize) -> Option<EpisodeReplay<'_>> {
        self.history.replay(steps, max_skipped)
    }

    /// Verify location with the same rules as [Self::replay], stopping as
    /// soon as two separate historical endings prove ambiguity.
    pub fn replay_location(&self, steps: usize, max_skipped: usize) -> Option<ReplayLocation<'_>> {
        self.history.replay_location(steps, max_skipped)
    }

    fn lookup(
        &self,
        segment_id: &str,
        next_offset: usize,
    ) -> Option<(EncounterMemory, Option<EncounterMemory>)> {
        let idx = parse_seg_idx(segment_id)?;
        let matched = self
            .history
            .record(idx, next_offset.checked_sub(1)?)?
            .clone();
        let next_expected = self.history.record(idx, next_offset).cloned();
        Some((matched, next_expected))
    }
}

fn parse_seg_idx(segment_id: &str) -> Option<usize> {
    segment_id.strip_prefix("ep-")?.parse().ok()
}

fn step_cue(
    text: &str,
    wing: &str,
    at: DateTime<Utc>,
    rec_config: &RecognitionConfig,
) -> spectral_recognition::Cue {
    let peaks = extract_landmarks(text, rec_config);
    let mut keys = [""; 4];
    for (key, peak) in keys.iter_mut().zip(&peaks) {
        *key = peak.key.as_str();
    }
    let dow = at.weekday().num_days_from_monday() as u8;
    let hour = at.hour() as u8;
    make_cue(
        wing,
        dow,
        hour,
        &keys[..peaks.len().min(keys.len())],
        text.len(),
    )
}

impl Brain {
    /// Reject a tracker if the brain, clearance, session, clock interval or
    /// underlying records have changed since it was built.
    pub fn verify_routine(
        &self,
        tracker: &RoutineTracker,
        visibility: Visibility,
        context: &RecognitionContext,
    ) -> Result<(), Error> {
        tracker
            .history
            .verify(
                &self.sqlite,
                visibility,
                context.now,
                context.session_id.as_deref(),
            )
            .map_err(|e| Error::Schema(e.to_string()))
    }

    /// Check both ends of the observation interval. A run that became
    /// eligible partway through cannot be used to explain the earlier cues.
    pub fn verify_routine_evidence(
        &self,
        evidence: &RoutineEvidence,
        visibility: Visibility,
        context: &RecognitionContext,
    ) -> Result<(), Error> {
        let verify = |now| {
            evidence
                .history
                .verify(&self.sqlite, visibility, now, context.session_id.as_deref())
                .map_err(|e| Error::Schema(e.to_string()))
        };
        if let Some((first, last)) = evidence.range {
            if last > context.now {
                return Err(Error::Schema(
                    "routine observations extend beyond the turn clock".into(),
                ));
            }
            if first != context.now {
                verify(first)?;
            }
        }
        verify(context.now)
    }

    /// Build a read-only, visibility- and clock-scoped streaming routine tracker
    /// from eligible prior episodes using default stream parameters.
    pub fn routine_tracker(
        &self,
        visibility: Visibility,
        context: &RecognitionContext,
    ) -> Result<RoutineTracker, Error> {
        self.routine_tracker_with_config(visibility, context, StreamConfig::default())
    }

    /// Like [`Self::routine_tracker`] with custom [`StreamConfig`] thresholds.
    pub fn routine_tracker_with_config(
        &self,
        visibility: Visibility,
        context: &RecognitionContext,
        config: StreamConfig,
    ) -> Result<RoutineTracker, Error> {
        let rec_config = RecognitionConfig::default();
        let mut tracker = StreamTracker::new(config);
        let history = self
            .sqlite
            .routine_history(
                visibility,
                context.now,
                context.session_id.as_deref(),
                |idx, steps| {
                    let cues = steps
                        .iter()
                        .map(|s| step_cue(&s.memory.content, &s.wing, s.at, &rec_config))
                        .collect();
                    let wing = steps
                        .first()
                        .map(|s| s.wing.clone())
                        .unwrap_or_else(|| "general".to_owned());
                    tracker.enroll_segment(Segment {
                        id: format!("ep-{idx}"),
                        cues,
                        wing,
                    });
                },
            )
            .map_err(|e| Error::from_read(e, |text| format!("routine tracker: {text}")))?;
        Ok(RoutineTracker {
            tracker,
            history,
            rec_config,
            range: None,
            reordered: false,
        })
    }
}
