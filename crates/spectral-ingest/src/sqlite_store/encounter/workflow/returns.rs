//! An action path can match later than the first occurrence of its final
//! action. Keep these cases separate from ordinary workflow votes.
use super::{Endings, RoutineEpisodeStep, WorkflowCursor, WorkflowEvidence, WorkflowIndex};
use std::{borrow::Cow, collections::HashMap};

/// One episode at its first occurrence of the entire action path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorkflowReturnWitness<'a> {
    /// Starts at the earlier action and includes intervening observations
    /// through the record just before the next action, or the end of the run.
    pub prior: &'a [RoutineEpisodeStep],
    /// The very next action, including alternatives to the proposed return.
    pub next: Option<&'a RoutineEpisodeStep>,
}

/// Historical evidence for revisiting a specific earlier action. Episodes
/// can overlap across comparisons. Obtain the denominator with [Self::episodes].
pub struct WorkflowReturn<'a> {
    /// Number of actions from the last visit through the current action.
    pub span: usize,
    records: &'a [Vec<RoutineEpisodeStep>],
    hits: Cow<'a, Matches>,
}

impl<'a> WorkflowReturn<'a> {
    /// Includes unfinished runs and runs that continued differently.
    pub fn episodes(&self) -> usize {
        self.hits.windows.len()
    }

    /// How many episodes immediately returned to the earlier action.
    pub fn returning(&self) -> usize {
        self.hits.returning
    }

    /// How many had no subsequent action on record.
    pub fn unfinished(&self) -> usize {
        self.hits.unfinished
    }

    /// Visit every source once in historical episode order. Checking the
    /// counts alone does not require materializing any source records.
    pub fn witnesses(&self) -> impl ExactSizeIterator<Item = WorkflowReturnWitness<'a>> + '_ {
        let records = self.records;
        self.hits.windows.iter().map(move |w| {
            let episode = &records[w.episode];
            WorkflowReturnWitness {
                prior: &episode[w.start..w.stop],
                next: episode.get(w.stop),
            }
        })
    }
}

impl<'a> WorkflowCursor<'a> {
    /// Did a run follow these same actions and then go back to `action`?
    /// Start at its most recent visit. Match action bytes and order exactly,
    /// ignoring observations. Choose the first full match in each episode
    /// before looking at what followed, even if an earlier partial match
    /// was used by [Self::compare]. This never changes ranking or feedback.
    ///
    /// Requires a valid LatestAction cursor and a previously observed action
    /// different from the current one. Otherwise returns None. A valid path
    /// with no precedent returns an empty comparison. The first eligible
    /// call builds an index shared by snapshots of this workflow.
    pub fn return_path(&self, action: &str) -> Option<WorkflowReturn<'a>> {
        self.position?;
        self.index.return_path(&self.observed.path, action)
    }
}

impl WorkflowEvidence {
    /// Apply [WorkflowCursor::return_path] to the frozen live run.
    pub fn return_path(&self, action: &str) -> Option<WorkflowReturn<'_>> {
        self.position?;
        self.index.return_path(&self.observed.path, action)
    }
}

#[derive(Clone, Copy)]
struct Window {
    episode: usize,
    start: usize,
    stop: usize,
}

#[derive(Default, Clone)]
struct Matches {
    returning: usize,
    unfinished: usize,
    windows: Vec<Window>,
}

impl Matches {
    fn record(&mut self, id: usize, path: &[usize], offsets: &[usize], start: usize, span: usize) {
        if self.windows.last().is_some_and(|w| w.episode == id) {
            return;
        }
        let end = start + span;
        self.returning += usize::from(path.get(end) == Some(&path[start]));
        self.unfinished += usize::from(end == path.len());
        self.windows.push(Window {
            episode: id,
            start: offsets[start],
            stop: offsets[end],
        });
    }
}

#[derive(Default)]
struct Pair {
    // Longer paths may first match at a later occurrence of this pair.
    positions: Vec<(usize, usize)>,
    first: Matches,
}

#[derive(Default)]
pub(super) struct Pairs {
    postings: HashMap<(usize, usize), Pair>,
    // Original action offsets plus an end sentinel for unfinished cases.
    offsets: Vec<Vec<usize>>,
}

impl Pairs {
    fn build(book: &Endings, episodes: &[Vec<RoutineEpisodeStep>]) -> Self {
        let mut index = Self::default();
        for (id, path) in book.paths.iter().enumerate() {
            let offsets: Vec<_> = episodes[id]
                .iter()
                .enumerate()
                .filter_map(|(i, step)| (step.wing == book.action_wing).then_some(i))
                .chain([episodes[id].len()])
                .collect();
            for (pos, pair) in path.windows(2).enumerate() {
                let bucket = index.postings.entry((pair[0], pair[1])).or_default();
                bucket.positions.push((id, pos));
                bucket.first.record(id, path, &offsets, pos, 2);
            }
            index.offsets.push(offsets);
        }
        index
    }

    fn anchor(&self, path: &[usize]) -> Option<(usize, &Pair)> {
        let mut best = None;
        let mut shortest = usize::MAX;
        for (i, pair) in path.windows(2).enumerate() {
            let bucket = self.postings.get(&(pair[0], pair[1]))?;
            if bucket.positions.len() < shortest {
                best = Some((i, bucket));
                shortest = bucket.positions.len();
            }
        }
        best
    }

    fn lookup(&self, book: &Endings, path: &[usize]) -> Cow<'_, Matches> {
        let mut hits = Matches::default();
        if let Some((shift, bucket)) = self.anchor(path) {
            if path.len() == 2 {
                return Cow::Borrowed(&bucket.first);
            }
            for &(id, pos) in &bucket.positions {
                let Some(start) = pos.checked_sub(shift) else {
                    continue;
                };
                let recorded = &book.paths[id];
                if recorded[start..].starts_with(path) {
                    hits.record(id, recorded, &self.offsets[id], start, path.len());
                }
            }
        }
        Cow::Owned(hits)
    }
}

impl WorkflowIndex {
    fn return_path(&self, live: &[usize], action: &str) -> Option<WorkflowReturn<'_>> {
        let book = self.endings.as_ref()?;
        let &target = book.ids.get(action)?;
        let path = &live[live.iter().rposition(|&id| id == target)?..];
        if path.len() < 2 {
            return None;
        }
        let pairs = book
            .returns
            .get_or_init(|| Pairs::build(book, &self.episodes));
        Some(WorkflowReturn {
            span: path.len(),
            hits: pairs.lookup(book, path),
            records: &self.episodes,
        })
    }
}
