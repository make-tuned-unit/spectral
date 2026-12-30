//! Keep whole-window evidence separate from repeated suffixes and from
//! the independent stream. A later record is never a new observation.

use super::EvidenceTurn;
use crate::{FragmentLocation, ReplayLocation, Verdict, WorkflowReplay};
use std::fmt::Write as _;

pub(super) fn position(turn: &EvidenceTurn, gap: usize, majority: Option<(usize, &str)>) -> String {
    let steps = turn
        .history
        .as_ref()
        .unwrap()
        .with_cues(|_, cues| cues.len());
    let mut block = format!(
        "[Turn observations (inspect-only, non-receipt)]\nAll {steps} inputs in order, allowing up to {gap} missing records between them."
    );
    match turn.replay_location(gap) {
        Some(ReplayLocation::Unique(end)) => {
            let _ = write!(block, "\nOne exact ending at {:?}.", end.last().key);
            if end.unique_path().is_none() {
                block.push_str(" Earlier positions are ambiguous.");
            }
            let mut winners = [None; 16];
            for (slot, result) in winners[..steps].iter_mut().zip(&turn.turn.recognition) {
                if let Verdict::Recognized { memory_id } = &result.verdict {
                    *slot = Some(memory_id.as_str());
                }
            }
            if end.path_through(&winners[..steps]).is_none() {
                block.push_str("\nThe fingerprint matches cannot all belong to this sequence.");
            }
            if let Some(next) = end.following().first() {
                let _ = write!(
                    block,
                    "\nThe next record was {:?} ({:?}). Outcome unknown.",
                    next.content, next.key
                );
                if majority.is_some_and(|(size, text)| size < steps && text != next.content) {
                    block.push_str(" The shorter exact majority differs from this run.");
                }
            } else {
                block.push_str(" No later record in that run.");
            }
        }
        Some(ReplayLocation::Ambiguous([a, b])) => {
            let _ = write!(
                block,
                "\nMultiple exact endings include {:?} and {:?}. No unique position.",
                a.last().key,
                b.last().key
            );
        }
        None => {
            block.push_str("\nNo exact ending for the full window.");
            match turn.fragment_location(gap) {
                Some(FragmentLocation::Unique(map)) => {
                    block.push_str("\nOne possible fragment ending in closed runs. Verify omitted words before use.");
                    for (i, item) in map.observations.iter().enumerate() {
                        let _ = write!(block, "\n- Input {} ({:?})", i + 1, item.relation);
                        if let Some(record) = item.position.fixed {
                            let _ = write!(
                                block,
                                " at {:?} with text {:?}.",
                                record.key, record.content
                            );
                        }
                    }
                }
                Some(FragmentLocation::Ambiguous([a, b])) => {
                    let _ = write!(block, "\nPossible fragment endings in closed runs include {:?} and {:?}. No unique position.", a.key, b.key);
                }
                None => {}
            }
        }
    }
    block
}

pub(super) fn workflow(block: &mut String, subset: &WorkflowReplay<'_>) {
    // Always show the last cue as a control. Show intermediate windows
    // only where adding an earlier observation changes the majority.
    let mut previous = None;
    for window in subset.windows.iter().take(subset.observed_steps - 1) {
        let action = window.majority.map(|m| m.action);
        if window.steps == 1 || action != previous {
            let _ = write!(
                block,
                "\n- Trailing inputs {}, matching runs {}, unfinished {}.",
                window.steps, window.episodes, window.unfinished
            );
            if let Some(m) = window.majority {
                let _ = write!(
                    block,
                    " Majority for {:?} ({} votes). Example record {:?}.",
                    m.action, m.votes, m.example.memory.key
                );
            } else {
                block.push_str(" No majority.");
            }
        }
        previous = action;
    }
    let n = subset.episodes();
    let _ = write!(block, "\n{n}/{} workflow runs match all {} turn inputs immediately before the next action or end of run. {} unfinished. Do not add these votes to the totals above.",
        subset.considered, subset.observed_steps, subset.unfinished.len());
    if let Some(branch) = subset.majority() {
        let _ = write!(
            block,
            "\nWindow majority ({}/{n}) for {:?}.",
            branch.witnesses.len(),
            branch.action
        );
        if let Some(other) = subset.workflow_majority.filter(|&a| a != branch.action) {
            let _ = write!(block, " The overall workflow majority differs ({other:?}).");
        }
        if let Some(other) = subset.workflow_leader.filter(|&a| a != branch.action) {
            let _ = write!(block, " The contextual leader differs ({other:?}).");
        }
    } else {
        block.push_str("\nNo window majority.");
    }
    for branch in subset.branches.iter().take(4) {
        let _ = write!(
            block,
            "\n- {:?} followed in {}/{n} matching runs. Example record {:?}.",
            branch.action,
            branch.witnesses.len(),
            branch.witnesses[0].next.memory.key
        );
    }
    if subset.branches.len() > 4 {
        let _ = write!(
            block,
            "\n{} more alternatives in the window.",
            subset.branches.len() - 4
        );
    }
}
