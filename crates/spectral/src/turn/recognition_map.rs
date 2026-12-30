//! Place independent fingerprint verdicts on byte-exact historical paths.
//! No winner, ranking decision or tentative routine lock prunes the replay.

use super::{DeliveredHit, EvidenceTurn};
use crate::{EncounterMemory, EpisodeReplay, RecognitionResult, ReplayPath, Verdict};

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

impl EvidenceTurn {
    /// Map fingerprint verdicts to exact occurrences without another lookup.
    /// Requires turn history and a full byte-exact placement of the supplied
    /// observations within the gap budget, just like [Self::replay].
    /// Returns None when either is missing. This never uses the independent
    /// routine stream as a substitute for the turn's own observations.
    pub fn recognition_map(&self, max_skipped: usize) -> Option<RecognitionMap<'_>> {
        let replay = self.replay(max_skipped)?;
        let mut endings = replay.episodes.iter().flat_map(|run| &run.endings);
        let first = endings.next()?;
        let mut observations: Vec<_> = self
            .turn
            .recognition
            .iter()
            .zip(first.fixed_records())
            .map(|(recognition, fixed)| ObservationPosition {
                recognition,
                fixed,
                delivered: None,
            })
            .collect();
        // Each endpoint contributes its two extremal placements. Intersect
        // their fixed positions, never enumerate all combinations inside loops.
        for end in endings {
            for (point, record) in observations.iter_mut().zip(end.fixed_records()) {
                if point.fixed.map(|r| &r.id) != record.map(|r| &r.id) {
                    point.fixed = None;
                }
            }
        }
        let mut winners = [None; 16];
        let winners = &mut winners[..observations.len()];
        let mut identified = false;
        let mut forced = true;
        for (point, slot) in observations.iter_mut().zip(winners.iter_mut()) {
            if let Some(record) = point.fixed {
                point.delivered = self
                    .turn
                    .receipt
                    .delivered
                    .iter()
                    .find(|d| d.id == record.id);
            }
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
