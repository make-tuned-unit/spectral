//! Locate a short observed sequence at the decision boundary in each run.

use super::{RoutineEpisodeStep, WorkflowComparison, WorkflowWitness};
use crate::sqlite_store::encounter::RoutineHistory;

/// One action in the subset of runs that also match the observation window.
#[derive(Debug, PartialEq)]
pub struct WorkflowReplayBranch<'a> {
    pub action: &'a str,
    /// One per matching episode. Similarity and weight still refer to the
    /// original comparison. Neither influences the counts here.
    pub witnesses: Vec<WorkflowWitness<'a>>,
}

/// A strict majority and one matching next-action record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorkflowMajority<'a> {
    pub action: &'a str,
    pub votes: usize,
    pub example: &'a RoutineEpisodeStep,
}

/// How much support remains when matching only the last `steps` inputs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorkflowWindow<'a> {
    pub steps: usize,
    pub episodes: usize,
    pub unfinished: usize,
    pub majority: Option<WorkflowMajority<'a>>,
}

/// An unweighted subset of a workflow comparison at the same decision points.
/// The two populations overlap. Never add their votes.
#[derive(Debug, PartialEq)]
pub struct WorkflowReplay<'a> {
    /// Size of the original comparison, including unfinished episodes.
    pub considered: usize,
    pub observed_steps: usize,
    pub max_skipped: usize,
    /// One entry per suffix, from the final cue alone through the entire
    /// window. These are nested subsets at the same workflow boundary.
    pub windows: Vec<WorkflowWindow<'a>>,
    /// Most witnesses first, then byte order of the action on ties.
    pub branches: Vec<WorkflowReplayBranch<'a>>,
    /// These runs ended at a matching observation without a next action.
    pub unfinished: Vec<&'a [RoutineEpisodeStep]>,
    /// Original contextual leader, before restricting the window.
    pub workflow_leader: Option<&'a str>,
    /// Original unweighted majority, before restricting the window.
    pub workflow_majority: Option<&'a str>,
}

impl WorkflowReplay<'_> {
    /// Number of matching runs, including those with no next action.
    pub fn episodes(&self) -> usize {
        self.unfinished.len()
            + self
                .branches
                .iter()
                .map(|b| b.witnesses.len())
                .sum::<usize>()
    }

    /// Require at least two independent runs and a strict majority of all
    /// matches. A recorded action carries no evidence of success by itself.
    pub fn majority(&self) -> Option<&WorkflowReplayBranch<'_>> {
        let half = self.episodes() / 2;
        self.branches
            .iter()
            .find(|b| b.witnesses.len() >= 2 && b.witnesses.len() > half)
    }
}

impl<'a> WorkflowComparison<'a> {
    /// Which of these decisions immediately followed all the supplied texts?
    ///
    /// Supply 2–16 nonblank records in order, including observed actions if
    /// desired. Match the bytes of either wing. Allow 0–16 omitted records
    /// total *between* observations. The last must end the prior prefix.
    /// The selected action state, including the first occurrence rule for
    /// LatestAction, stays fixed. No next action or later record can match.
    ///
    /// Returns None for invalid input. A valid window with zero matches
    /// returns an empty report. No scoring, tokenization or database reads.
    pub fn replay(&self, observations: &[&str], max_skipped: usize) -> Option<WorkflowReplay<'a>> {
        if !RoutineHistory::valid_window(observations.len(), max_skipped)
            || observations.iter().any(|s| s.trim_start().is_empty())
        {
            return None;
        }
        let n = observations.len();
        let mut windows: Vec<_> = (1..=n)
            .map(|steps| WorkflowWindow {
                steps,
                episodes: 0,
                unfinished: 0,
                majority: None,
            })
            .collect();
        let longest = |prior: &[RoutineEpisodeStep]| {
            matched_suffix(
                prior.iter().map(|s| s.memory.content.as_str()),
                observations,
                max_skipped,
            )
        };
        // Count only the longest match per run. Reverse cumulative counts
        // give every shorter window without re-reading a single record.
        let mut counts = vec![0usize; n + 1];
        let mut unfinished = Vec::new();
        for &prior in &self.unfinished {
            let len = longest(prior);
            counts[len] += 1;
            if len == n {
                unfinished.push(prior);
            }
        }
        let mut total = 0;
        for window in windows.iter_mut().rev() {
            total += counts[window.steps];
            window.unfinished = total;
            window.episodes = total;
        }
        let mut branches = Vec::new();
        for branch in &self.branches {
            counts.fill(0);
            let mut witnesses = Vec::new();
            let mut best = 0;
            let mut example = None;
            for w in &branch.witnesses {
                let len = longest(w.prior);
                counts[len] += 1;
                if len > best {
                    best = len;
                    example = Some(w.next);
                }
                if len == n {
                    witnesses.push(*w);
                }
            }
            let Some(example) = example else { continue };
            // The longest witness also fits every shorter suffix. Keep the
            // largest group provisionally, then apply the final denominator.
            let mut votes = 0;
            for window in windows[..best].iter_mut().rev() {
                votes += counts[window.steps];
                window.episodes += votes;
                if votes >= 2 && votes > window.majority.map_or(0, |m| m.votes) {
                    window.majority = Some(WorkflowMajority {
                        action: branch.action,
                        votes,
                        example,
                    });
                }
            }
            if !witnesses.is_empty() {
                branches.push(WorkflowReplayBranch {
                    action: branch.action,
                    witnesses,
                });
            }
        }
        for window in &mut windows {
            window.majority = window.majority.filter(|m| m.votes > window.episodes / 2);
        }
        branches.sort_unstable_by(|a, b| {
            b.witnesses
                .len()
                .cmp(&a.witnesses.len())
                .then_with(|| a.action.cmp(b.action))
        });
        Some(WorkflowReplay {
            considered: self.episodes,
            observed_steps: observations.len(),
            max_skipped,
            branches,
            windows,
            unfinished,
            workflow_leader: self.leading().map(|b| b.action),
            workflow_majority: self.majority().map(|b| b.action),
        })
    }
}

fn matched_suffix<'a>(
    mut prior: impl DoubleEndedIterator<Item = &'a str>,
    observations: &[&str],
    max_skipped: usize,
) -> usize {
    let (&last, mut rest) = observations.split_last().unwrap();
    if prior.next_back() != Some(last) {
        return 0;
    }
    // Taking the latest available occurrence leaves the largest prefix
    // for earlier cues. The gap allowance is shared across all of them.
    let mut skipped = 0;
    for step in prior.rev() {
        if step == rest[rest.len() - 1] {
            rest = &rest[..rest.len() - 1];
            if rest.is_empty() {
                break;
            }
        } else if skipped == max_skipped {
            break;
        } else {
            skipped += 1;
        }
    }
    observations.len() - rest.len()
}

#[cfg(test)]
mod tests {
    use super::matched_suffix;
    use std::collections::HashSet;

    #[test]
    fn reverse_scan_agrees_with_every_placement_in_short_loops() {
        let words = |n: usize, bits: usize| {
            (0..n)
                .map(|i| if bits & (1 << i) == 0 { "a" } else { "b" })
                .collect::<Vec<_>>()
        };
        let cues: Vec<_> = (2..=5)
            .flat_map(|n| (0..1 << n).map(move |bits| words(n, bits)))
            .collect();
        for n in 0..=7 {
            for bits in 0..1 << n {
                let prior = words(n, bits);
                for gap in 0..=4 {
                    let mut possible = HashSet::new();
                    for mask in 1usize..1 << n {
                        if mask >> (n - 1) == 0
                            || n - mask.trailing_zeros() as usize > mask.count_ones() as usize + gap
                        {
                            continue;
                        }
                        possible.insert(
                            (0..n)
                                .filter(|i| mask & (1 << i) != 0)
                                .map(|i| prior[i])
                                .collect::<Vec<_>>(),
                        );
                    }
                    for obs in &cues {
                        assert_eq!(
                            matched_suffix(prior.iter().copied(), obs, gap),
                            (1..=obs.len())
                                .rev()
                                .find(|&len| possible.contains(&obs[obs.len() - len..]))
                                .unwrap_or(0),
                            "{prior:?} {obs:?} {gap}"
                        );
                    }
                }
            }
        }
    }
}
