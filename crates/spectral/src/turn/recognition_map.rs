//! Place independent fingerprint verdicts on byte-exact historical paths.
//! No winner, ranking decision or tentative routine lock prunes the replay.

use super::{DeliveredHit, EvidenceTurn};
use crate::{
    EncounterMemory, EpisodeReplay, FragmentReplay, RecognitionConflict, RecognitionResult,
    ReplayPath, Verdict,
};

/// Evidence for one live observation, in the original input order.
#[derive(Debug, Clone, Copy)]
pub struct ObservationPosition<'a> {
    /// Original verdict, including weak evidence, conflicts and alternatives.
    pub recognition: &'a RecognitionResult,
    /// A historical occurrence shared by every path in every matching run.
    /// Repeated text at different positions cannot establish a single source.
    pub fixed: Option<&'a EncounterMemory>,
    /// The fixed occurrence's receipt entry, if it was also delivered.
    pub delivered: Option<&'a DeliveredHit>,
}

/// Can all individually recognized IDs occur together in this exact replay?
/// Familiar and novel verdicts place no constraints on the historical IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WinnerAgreement<'a> {
    /// No observation identified an individual record by fingerprint.
    NoWinners,
    /// No single exact placement satisfies all the identified records.
    Incompatible,
    /// One compatible witness. Other placements disagree with at least one ID.
    SomePaths(ReplayPath<'a>),
    /// Every possible path contains all identified IDs at their positions.
    /// Other observations may still have several possible sources.
    EveryPath,
}

/// Inspect-only evidence at a single turn's clearance and clock.
#[derive(Debug)]
pub struct RecognitionMap<'a> {
    /// Every exact placement, including contrary and unfinished episodes.
    pub replay: EpisodeReplay<'a>,
    /// One entry per live input. A gap never receives an observation slot.
    pub observations: Vec<ObservationPosition<'a>>,
    /// Joint agreement concerns occurrence IDs only. It gives no use credit.
    pub agreement: WinnerAgreement<'a>,
}

/// How much of the possible source was observed at this position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FragmentRelation {
    /// Several records fit. No single source was checked.
    Ambiguous,
    /// The fixed record matches the full observation byte for byte.
    Verbatim,
    /// Only the word subsequence was established. Check the full source.
    Partial,
    /// A known change survives the word match, for example an omitted negation.
    Conflict(RecognitionConflict),
}

/// A source position and a comparison with its original text.
#[derive(Debug, Clone, Copy)]
pub struct FragmentObservation<'a> {
    pub position: ObservationPosition<'a>,
    pub relation: FragmentRelation,
}

/// Partial-text placements are possible locations only. Even a single
/// location can contradict the observation. Check each relation before use.
#[derive(Debug)]
pub struct FragmentMap<'a> {
    pub replay: FragmentReplay<'a>,
    pub observations: Vec<FragmentObservation<'a>>,
}

impl EvidenceTurn {
    fn positions<'a, I>(
        &'a self,
        mut endings: impl Iterator<Item = I>,
    ) -> Option<Vec<ObservationPosition<'a>>>
    where
        I: Iterator<Item = Option<&'a EncounterMemory>>,
    {
        let mut observations: Vec<_> = self
            .turn
            .recognition
            .iter()
            .zip(endings.next()?)
            .map(|(recognition, fixed)| ObservationPosition {
                recognition,
                fixed,
                delivered: None,
            })
            .collect();
        // Each endpoint contributes its two extremal placements. Intersect
        // their fixed positions, never enumerate all combinations inside loops.
        for end in endings {
            for (point, record) in observations.iter_mut().zip(end) {
                if point.fixed.map(|r| &r.id) != record.map(|r| &r.id) {
                    point.fixed = None;
                }
            }
        }
        for point in &mut observations {
            if let Some(record) = point.fixed {
                point.delivered = self
                    .turn
                    .receipt
                    .delivered
                    .iter()
                    .find(|d| d.id == record.id);
            }
        }
        Some(observations)
    }

    /// Inspect clipped templates under a single consistent relabeling.
    /// Requires history and a verified routine catalogue. Use only if the
    /// observed records preserve all parameter slots. Check the original
    /// source and differences, especially for quantities or negations.
    /// This inspection cannot change the verdicts, receipt or workflow.
    pub fn pattern_fragment_location(
        &self,
        max_skipped: usize,
    ) -> Option<crate::FragmentLocation<'_, crate::PatternFragmentReplay<'_>>> {
        let history = self.history.as_ref()?;
        let closed = history.closed.as_ref()?;
        history.with_cues(|_, steps| closed.pattern_fragment_location(steps, max_skipped))
    }

    /// All compatible placements under [Self::pattern_fragment_location].
    pub fn replay_pattern_fragments(
        &self,
        max_skipped: usize,
    ) -> Option<crate::PatternFragmentReplay<'_>> {
        let history = self.history.as_ref()?;
        let closed = history.closed.as_ref()?;
        history.with_cues(|_, steps| closed.replay_pattern_fragments(steps, max_skipped))
    }

    /// Locate shortened turn observations on the verified routine catalogue.
    /// Requires both history and a routine. Uses the original observations
    /// even when the independent stream has moved. Only closed runs count.
    /// Unlike [Self::recognition_map], this allows omitted words. It never
    /// upgrades a verdict or adds a source to the receipt.
    pub fn fragment_map(&self, max_skipped: usize) -> Option<FragmentMap<'_>> {
        let history = self.history.as_ref()?;
        let closed = history.closed.as_ref()?;
        history.with_cues(|_, steps| {
            // The turn's usual cue-filtered index can miss shortened endings.
            let replay = closed.replay_fragments(steps, max_skipped)?;
            self.map_fragments(steps, replay)
        })
    }

    /// Check for a single possible final record before requesting a full
    /// [Self::fragment_map]. A unique result includes that same map, with
    /// all its fixed sources, alternative paths and conflict checks.
    /// An ambiguous result gives only two witnesses, with no inferred
    /// agreement or action. Uses the original scope and observations.
    pub fn fragment_location(
        &self,
        max_skipped: usize,
    ) -> Option<crate::FragmentLocation<'_, FragmentMap<'_>>> {
        let history = self.history.as_ref()?;
        let closed = history.closed.as_ref()?;
        history.with_cues(|_, steps| {
            use crate::FragmentLocation::{Ambiguous, Unique};
            Some(match closed.fragment_location(steps, max_skipped)? {
                Unique(replay) => Unique(self.map_fragments(steps, replay)?),
                Ambiguous(records) => Ambiguous(records),
            })
        })
    }

    fn map_fragments<'a>(
        &'a self,
        steps: &[&str],
        replay: FragmentReplay<'a>,
    ) -> Option<FragmentMap<'a>> {
        let positions = self.positions(
            replay
                .episodes
                .iter()
                .flat_map(|run| &run.endings)
                .map(|end| end.fixed_records()),
        )?;
        let observations = steps
            .iter()
            .zip(positions)
            .map(|(&text, position)| {
                let relation = match position.fixed {
                    None => FragmentRelation::Ambiguous,
                    Some(row) if row.content == text => FragmentRelation::Verbatim,
                    Some(row) => spectral_recognition::detect_conflict(text, &row.content)
                        .map_or(FragmentRelation::Partial, FragmentRelation::Conflict),
                };
                FragmentObservation { position, relation }
            })
            .collect();
        Some(FragmentMap {
            replay,
            observations,
        })
    }

    /// Map fingerprint verdicts to exact occurrences without another lookup.
    /// Requires turn history and a full byte-exact placement of the supplied
    /// observations within the gap budget, just like [Self::replay].
    /// Returns None when either is missing. This never uses the independent
    /// routine stream as a substitute for the turn's own observations.
    pub fn recognition_map(&self, max_skipped: usize) -> Option<RecognitionMap<'_>> {
        let replay = self.replay(max_skipped)?;
        let observations = self.positions(
            replay
                .episodes
                .iter()
                .flat_map(|run| &run.endings)
                .map(|end| end.fixed_records()),
        )?;
        let mut winners = [None; 16];
        let winners = &mut winners[..observations.len()];
        let mut identified = false;
        let mut forced = true;
        for (point, slot) in observations.iter().zip(winners.iter_mut()) {
            if let Verdict::Recognized { memory_id } = &point.recognition.verdict {
                identified = true;
                *slot = Some(memory_id.as_str());
                forced &= point.fixed.is_some_and(|r| r.id == *memory_id);
            }
        }
        let agreement = if !identified {
            WinnerAgreement::NoWinners
        } else if forced {
            WinnerAgreement::EveryPath
        } else {
            replay
                .episodes
                .iter()
                .flat_map(|run| &run.endings)
                .find_map(|end| end.path_through(winners))
                .map_or(WinnerAgreement::Incompatible, WinnerAgreement::SomePaths)
        };
        Some(RecognitionMap {
            replay,
            observations,
            agreement,
        })
    }
}
