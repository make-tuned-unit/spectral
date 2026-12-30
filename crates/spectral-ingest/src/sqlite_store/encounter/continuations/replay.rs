//! Ordered comparison with internal records missing from the observation
//! stream. No outcome, score or fingerprint participates in alignment.
//! Each endpoint is stored once, even if many paths lead to it.

mod fragments;
pub use fragments::{FragmentEnding, FragmentLocation, FragmentPath, FragmentReplay};

mod pattern;
pub use pattern::{
    ParameterRule, PatternEnding, PatternFragmentReplay, PatternPath, PatternReplay,
};

use super::{EncounterMemory, EpisodeIndex};
use std::collections::{BTreeMap, BTreeSet};

// At most sixteen observed and sixteen additional records fit a u32.
// The first and last records on each path must have been observed.
pub(super) const MAX_STEPS: usize = 16;

/// Interned IDs are meaningful only inside their own immutable snapshot.
/// External callers always enter through the byte-exact text path.
pub(super) enum Input<'a> {
    Text(&'a [&'a str]),
    Known(&'a [usize]),
}

/// One compatible explanation of the observed stream. Only the matched
/// records are evidence of what the caller saw. All other records describe
/// the earlier episode alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplayPath<'a> {
    records: &'a [EncounterMemory],
    mask: u32,
    following: &'a [EncounterMemory],
}

impl<'a> ReplayPath<'a> {
    /// Complete historical span from the first match through the last.
    pub fn records(self) -> &'a [EncounterMemory] {
        self.records
    }

    /// Original records corresponding one to one to the supplied cues.
    pub fn matched(self) -> impl Iterator<Item = &'a EncounterMemory> {
        self.records
            .iter()
            .enumerate()
            .filter_map(move |(i, row)| (self.mask & (1 << i) != 0).then_some(row))
    }

    /// Historical records between observations, in order. The index is
    /// the zero-based observation immediately AFTER the omitted record.
    /// Several records can precede the same observation.
    pub fn omitted(self) -> impl Iterator<Item = (usize, &'a EncounterMemory)> {
        self.records.iter().enumerate().filter_map(move |(i, row)| {
            let bit = 1_u32 << i;
            (self.mask & bit == 0).then(|| ((self.mask & (bit - 1)).count_ones() as usize, row))
        })
    }

    /// Later records in this earlier episode. No observation is inferred.
    pub fn following(self) -> &'a [EncounterMemory] {
        self.following
    }
}

/// One possible location of the final observation in a prior episode.
/// The historical next step is known here even if earlier cues can be
/// placed in more than one way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplayEnding<'a> {
    span: &'a [EncounterMemory],
    following: &'a [EncounterMemory],
    earliest: u32,
    latest: u32,
}

impl<'a> ReplayEnding<'a> {
    /// Historical record at the last matched position.
    pub fn last(self) -> &'a EncounterMemory {
        &self.span[self.span.len() - 1]
    }

    /// All later records at this location, in observation order.
    pub fn following(self) -> &'a [EncounterMemory] {
        self.following
    }

    fn shortest_span(self) -> usize {
        self.span.len() - self.latest.trailing_zeros() as usize
    }

    /// Original record a fixed number of steps before the ending. Only
    /// records within every placement at this ending can be checked.
    pub fn prior(self, steps_back: usize) -> Option<&'a EncounterMemory> {
        (steps_back > 0 && steps_back < self.shortest_span())
            .then(|| &self.span[self.span.len() - 1 - steps_back])
    }

    fn path(self, mask: u32) -> ReplayPath<'a> {
        let start = mask.trailing_zeros() as usize;
        ReplayPath {
            records: &self.span[start..],
            mask: mask >> start,
            following: self.following,
        }
    }

    /// Return a reconstruction only when every cue has a unique placement.
    pub fn unique_path(self) -> Option<ReplayPath<'a>> {
        (self.earliest == self.latest).then(|| self.path(self.earliest))
    }

    /// One entry per observation. Keep a record only if every placement
    /// at this ending uses that exact occurrence. The earliest and latest
    /// alignments bound each position, including inside a repeated loop.
    pub fn fixed_records(self) -> impl Iterator<Item = Option<&'a EncounterMemory>> {
        self.path(self.earliest)
            .matched()
            .zip(self.path(self.latest).matched())
            .map(|(first, last)| std::ptr::eq(first, last).then_some(first))
    }

    /// Find one exact path through the supplied memory IDs, in observation
    /// order. Supply one entry per cue. None leaves that cue unconstrained.
    /// A witness does not establish uniqueness or remove other placements.
    pub fn path_through(self, ids: &[Option<&str>]) -> Option<ReplayPath<'a>> {
        if ids.len() != self.earliest.count_ones() as usize {
            return None;
        }
        let last = self.span.len() - 1;
        if ids[ids.len() - 1].is_some_and(|id| id != self.last().id) {
            return None;
        }
        // A feasible earlier choice leaves at least as much room for
        // every later constraint. Walk the span once and pin the ending.
        let mut candidates = self.span[..last].iter().enumerate();
        let mut mask = 1_u32 << last;
        let original = self.path(self.earliest).matched();
        for (required, cue) in ids[..ids.len() - 1].iter().zip(original) {
            let (i, _) = candidates.find(|(_, row)| {
                required.is_none_or(|id| row.id == id) && row.content == cue.content
            })?;
            mask |= 1_u32 << i;
        }
        Some(self.path(mask))
    }

    /// Inspect all compatible paths in lexicographic position order.
    /// Consume this lazily. A long loop can imply millions of paths.
    /// Checking uniqueness never enumerates them.
    pub fn paths(self) -> impl Iterator<Item = ReplayPath<'a>> {
        let choices = self.choices(|_, i, j| {
            // This index is also used by the structural walker. Exact
            // placements must always check the original bytes here.
            self.span[j].content == self.span[i].content
        });
        Masks::new(choices, self.earliest).map(move |mask| self.path(mask))
    }

    fn choices(self, matches: impl Fn(usize, usize, usize) -> bool) -> [u32; MAX_STEPS] {
        let mut choices = [0_u32; MAX_STEPS];
        let mut early = self.earliest;
        let mut late = self.latest;
        let steps = early.count_ones() as usize;
        for (cue, choice) in choices[..steps].iter_mut().enumerate() {
            let a = early.trailing_zeros() as usize;
            let b = late.trailing_zeros() as usize;
            // Every matching position between these bounds has room for
            // both a prefix (from earliest) and a suffix (from latest).
            for j in a..=b {
                if matches(cue, a, j) {
                    *choice |= 1 << j;
                }
            }
            early &= early - 1;
            late &= late - 1;
        }
        choices
    }
}

/// Enumerate placements only once the allowed positions for each cue
/// are independent. All positions have both a valid prefix and suffix.
struct Masks {
    choices: [u32; MAX_STEPS],
    selected: [u32; MAX_STEPS],
    steps: usize,
}

impl Masks {
    fn new(choices: [u32; MAX_STEPS], mut earliest: u32) -> Self {
        let mut selected = [0; MAX_STEPS];
        let steps = earliest.count_ones() as usize;
        for slot in &mut selected[..steps] {
            *slot = earliest & earliest.wrapping_neg();
            earliest &= earliest - 1;
        }
        Self {
            choices,
            selected,
            steps,
        }
    }
}

impl Iterator for Masks {
    type Item = u32;

    fn next(&mut self) -> Option<Self::Item> {
        let Self {
            choices,
            selected,
            steps,
        } = self;
        let n = *steps;
        if n == 0 {
            return None;
        }
        let mask = selected[..n].iter().fold(0, |acc, &bit| acc | bit);
        let after = |bit: u32| !(bit | (bit - 1));
        let lowest = |set: u32| set & set.wrapping_neg();
        // Advance the rightmost movable cue, then place the remaining
        // suffix as early as possible. The final cue is fixed.
        for i in (0..n - 1).rev() {
            let next = choices[i] & after(selected[i]);
            if next == 0 {
                continue;
            }
            selected[i] = lowest(next);
            for j in i + 1..n {
                selected[j] = lowest(choices[j] & after(selected[j - 1]));
            }
            return Some(mask);
        }
        *steps = 0;
        Some(mask)
    }
}

/// Evidence for a fast decision about the last observed location. Multiple
/// placements of earlier cues at one ending do not imply multiple locations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayLocation<'a> {
    /// No other historical record can be the final observation.
    Unique(ReplayEnding<'a>),
    /// The first two distinct matches in snapshot order prove ambiguity.
    /// They may be in a single loop. They are neither votes nor a ranking.
    Ambiguous([ReplayEnding<'a>; 2]),
}

/// Account for all compatible endings in one independent episode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayOutcome<'a> {
    /// All placements have the same immediate successor content.
    /// A loop supplies one witness, chosen in chronological order.
    Recorded(&'a EncounterMemory),
    /// Two or more different successors were recorded.
    Conflict,
    /// At least one placement has no successor and the rest do not conflict.
    Unfinished,
}

/// All compatible endpoints in one historical episode, in time order.
#[derive(Debug, PartialEq, Eq)]
pub struct ReplayEpisode<'a, E = ReplayEnding<'a>> {
    pub endings: Vec<E>,
    pub outcome: ReplayOutcome<'a>,
}

impl<'a> ReplayEpisode<'a> {
    fn from_endings(endings: Vec<ReplayEnding<'a>>) -> Self {
        Self::group(endings, |end| end.following.first())
    }
}

impl<'a, E> ReplayEpisode<'a, E> {
    fn group(endings: Vec<E>, next: impl Fn(&E) -> Option<&'a EncounterMemory>) -> Self {
        let mut recorded: Option<&EncounterMemory> = None;
        let mut tail = false;
        for end in &endings {
            if let Some(next) = next(end) {
                if recorded.is_some_and(|old| old.content != next.content) {
                    return Self {
                        endings,
                        outcome: ReplayOutcome::Conflict,
                    };
                }
                recorded.get_or_insert(next);
            } else {
                tail = true;
            }
        }
        let outcome = match recorded {
            Some(row) if !tail => ReplayOutcome::Recorded(row),
            _ => ReplayOutcome::Unfinished,
        };
        Self { endings, outcome }
    }
}

/// One value to check in an independent log. Counts refer to possible
/// historical ending positions, which need not be independent episodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplayChoice<'a> {
    /// One actual occurrence at the requested offset.
    pub witness: &'a EncounterMemory,
    pub endings: usize,
    /// Distinct immediate successors (counting an absent one separately).
    pub remaining: usize,
}

/// A historical position whose value distinguishes competing follow-ups.
/// Only useful when the caller has an independent observation at this
/// exact offset in a complete record stream.
#[derive(Debug, PartialEq, Eq)]
pub struct ReplayCheck<'a> {
    /// Number of records before the last observation, starting at one.
    pub steps_back: usize,
    /// Distinct successor possibilities before doing the check.
    pub alternatives: usize,
    /// Maximum still possible for any of the listed answers.
    pub worst_remaining: usize,
    pub choices: Vec<ReplayChoice<'a>>,
}

/// Every episode compatible with all supplied observations in order.
/// Exposes individual records without publishing internal episode IDs.
#[derive(Debug, PartialEq, Eq)]
pub struct EpisodeReplay<'a> {
    pub episodes: Vec<ReplayEpisode<'a>>,
    /// Extra positions checked after the original query, in confirmation order.
    pub checks: Vec<(usize, &'a str)>,
    /// Successor content and independent episode counts, descending.
    /// Conflicts and unfinished episodes abstain but stay in the denominator.
    pub branches: Vec<(&'a str, usize)>,
}

fn branches<'a, E>(episodes: &[ReplayEpisode<'a, E>]) -> Vec<(&'a str, usize)> {
    let mut votes = BTreeMap::<_, usize>::new();
    for run in episodes {
        if let ReplayOutcome::Recorded(next) = run.outcome {
            *votes.entry(next.content.as_str()).or_default() += 1;
        }
    }
    let mut branches: Vec<_> = votes.into_iter().collect();
    branches.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
    branches
}

impl<'a> EpisodeReplay<'a> {
    fn summarize(episodes: Vec<ReplayEpisode<'a>>, checks: Vec<(usize, &'a str)>) -> Self {
        let branches = branches(&episodes);
        Self {
            episodes,
            branches,
            checks,
        }
    }

    fn endings(&self) -> impl Iterator<Item = ReplayEnding<'a>> + '_ {
        self.episodes
            .iter()
            .flat_map(|run| run.endings.iter().copied())
    }

    /// Find a prior position that reduces immediate successor ambiguity
    /// for every recorded answer. A missing successor is a possibility.
    /// Prefer the smallest worst-case number of remaining alternatives,
    /// then the smallest worst-case number of endings, then the nearest
    /// position. Do not suggest a check outside even one compatible path.
    pub fn next_check(&self) -> Option<ReplayCheck<'a>> {
        let mut alternatives = BTreeSet::new();
        let mut depth = usize::MAX;
        for end in self.endings() {
            alternatives.insert(end.following.first().map(|m| m.content.as_str()));
            depth = depth.min(end.shortest_span() - 1);
        }
        if alternatives.len() < 2 {
            return None;
        }
        let mut best = None;
        let mut bound = (alternatives.len(), 0, 0);
        'offset: for steps_back in 1..=depth {
            let mut groups = BTreeMap::new();
            for end in self.endings() {
                let witness = end.prior(steps_back)?;
                if witness.content.trim().is_empty() {
                    // Every answer must itself be valid confirmation evidence.
                    continue 'offset;
                }
                let (_, count, outcomes) = groups
                    .entry(witness.content.as_str())
                    .or_insert_with(|| (witness, 0_usize, BTreeSet::new()));
                *count += 1;
                outcomes.insert(end.following.first().map(|m| m.content.as_str()));
                // Adding more endings cannot shrink a group or its outcome set.
                if (outcomes.len(), *count, steps_back) >= bound {
                    continue 'offset;
                }
            }
            let worst_remaining = groups
                .values()
                .map(|(_, _, outcomes)| outcomes.len())
                .max()?;
            let largest = groups.values().map(|(_, n, _)| *n).max()?;
            let key = (worst_remaining, largest, steps_back);
            if key < bound {
                bound = key;
                let choices = groups
                    .into_values()
                    .map(|(witness, endings, outcomes)| ReplayChoice {
                        witness,
                        endings,
                        remaining: outcomes.len(),
                    })
                    .collect();
                best = Some(ReplayCheck {
                    steps_back,
                    alternatives: alternatives.len(),
                    worst_remaining,
                    choices,
                });
                if largest == 1 {
                    break;
                }
            }
        }
        best
    }

    /// Restrict this comparison with an independently verified earlier
    /// record. Count *all* intervening records in the same stream, including
    /// actions. Never supply a guessed value or an automatically replayed
    /// step. This creates a new view, without updating the original history.
    ///
    /// None if the offset lies outside any possible span, the value is
    /// blank, or no prior ending has that value. No formatting equivalence.
    pub fn confirm_prior(&self, steps_back: usize, observation: &str) -> Option<Self> {
        if observation.trim().is_empty() {
            return None;
        }
        let mut verified = None;
        let mut episodes = Vec::new();
        for run in &self.episodes {
            let mut kept = Vec::new();
            for &end in &run.endings {
                let record = end.prior(steps_back)?;
                if record.content == observation {
                    verified = Some(record.content.as_str());
                    kept.push(end);
                }
            }
            if !kept.is_empty() {
                episodes.push(ReplayEpisode::from_endings(kept));
            }
        }
        let mut checks = self.checks.clone();
        let check = (steps_back, verified?);
        if !checks.contains(&check) {
            checks.push(check);
        }
        Some(Self::summarize(episodes, checks))
    }

    /// Exactly one historical endpoint, possibly with ambiguous earlier cues.
    pub fn unique_ending(&self) -> Option<ReplayEnding<'a>> {
        let [episode] = self.episodes.as_slice() else {
            return None;
        };
        let [ending] = episode.endings.as_slice() else {
            return None;
        };
        Some(*ending)
    }

    /// The only complete alignment in the entire eligible snapshot.
    pub fn unique_path(&self) -> Option<ReplayPath<'a>> {
        self.unique_ending()?.unique_path()
    }

    /// Longest prefix of successor text shared by *every* compatible
    /// ending, including loops. Stops at the first disagreement or missing
    /// record. Inspect the individual endings for the concrete sources.
    /// These are facts about prior runs, never instructions to act.
    pub fn common_following(&self) -> impl Iterator<Item = &'a str> + '_ {
        let mut rest = self
            .episodes
            .iter()
            .flat_map(|run| run.endings.iter().copied());
        let first = rest.next().map(ReplayEnding::following).unwrap_or_default();
        first
            .iter()
            .enumerate()
            .take_while(move |(i, row)| {
                rest.clone().all(|end| {
                    end.following
                        .get(*i)
                        .is_some_and(|m| m.content == row.content)
                })
            })
            .map(|(_, row)| row.content.as_str())
    }

    /// Require at least two independent supporting episodes and more
    /// than half of all compatible episodes.
    pub fn majority(&self) -> Option<(&'a str, usize)> {
        let &(content, votes) = self.branches.first()?;
        (votes >= 2 && votes > self.episodes.len() / 2).then_some((content, votes))
    }
}

// Test a fixed endpoint in two linear walks. Each cue's earliest feasible
// position and latest feasible position bound every valid placement. Equal
// masks therefore prove a single path, even in a loop.
fn align(
    history: &[EncounterMemory],
    end: usize,
    n: usize,
    skipped: usize,
    mut matches: impl FnMut(usize, usize) -> bool,
) -> Option<ReplayEnding<'_>> {
    if end + 1 < n {
        return None;
    }
    let start = (end + 1).saturating_sub(n + skipped);
    let span = &history[start..=end];
    let last = span.len() - 1;
    let mut earliest = 1_u32 << last;
    let mut latest = earliest;
    // The posting or the literal ID already proves the final cue. No
    // placement can put a cue earlier than its own ordinal.
    let mut right = last;
    for cue in (0..n - 1).rev() {
        right = (cue..right).rfind(|&step| matches(start + step, cue))?;
        latest |= 1 << right;
    }
    // Stop at each proven match. In a gapless span the entire second
    // pass disappears. Identical long records need only one byte check.
    if last + 1 == n {
        earliest = latest;
    } else {
        let mut left = 0;
        let mut remaining = latest;
        for cue in 0..n - 1 {
            let limit = remaining.trailing_zeros() as usize;
            while left < limit && !matches(start + left, cue) {
                left += 1;
            }
            earliest |= 1 << left;
            left += 1;
            remaining &= remaining - 1;
        }
    }
    let lead = earliest.trailing_zeros() as usize;
    Some(ReplayEnding {
        span: &span[lead..],
        following: &history[end + 1..],
        earliest: earliest >> lead,
        latest: latest >> lead,
    })
}

impl EpisodeIndex {
    /// Inspect every ordered alignment of 2–16 nonblank, byte-exact
    /// observations. Allow at most 0–16 skipped historical records in
    /// total, strictly between observations. Each cue must match once.
    /// No suffix fallback, ranking, rewriting, or automatically added cue.
    ///
    /// Returns None for an invalid request or no compatible episode.
    /// More than one placement is never silently reduced to a single run.
    pub fn replay(&self, observations: &[&str], max_skipped: usize) -> Option<EpisodeReplay<'_>> {
        self.replay_input(Input::Text(observations), max_skipped)
    }

    pub(super) fn replay_input(
        &self,
        input: Input<'_>,
        max_skipped: usize,
    ) -> Option<EpisodeReplay<'_>> {
        let mut episodes = Vec::new();
        let mut current = Vec::new();
        let mut active = None;
        self.visit_endings(input, max_skipped, |episode, placement| {
            if active != Some(episode) {
                if !current.is_empty() {
                    episodes.push(ReplayEpisode::from_endings(std::mem::take(&mut current)));
                }
                active = Some(episode);
            }
            current.push(placement);
            true
        });
        if current.is_empty() {
            return None;
        }
        episodes.push(ReplayEpisode::from_endings(current));
        Some(EpisodeReplay::summarize(episodes, Vec::new()))
    }

    /// Test location uniqueness with the same evidence rules as [Self::replay].
    /// Invalid requests and absent matches return None. An ambiguous result
    /// stops as soon as two distinct historical endings have been verified.
    /// Inspect the full replay for votes, shared next steps or further checks.
    pub fn replay_location(
        &self,
        observations: &[&str],
        max_skipped: usize,
    ) -> Option<ReplayLocation<'_>> {
        self.replay_location_input(Input::Text(observations), max_skipped)
    }

    pub(super) fn replay_location_input(
        &self,
        input: Input<'_>,
        max_skipped: usize,
    ) -> Option<ReplayLocation<'_>> {
        let mut location = None;
        self.visit_endings(input, max_skipped, |_, end| {
            if let Some(ReplayLocation::Unique(first)) = location {
                location = Some(ReplayLocation::Ambiguous([first, end]));
                return false;
            }
            location = Some(ReplayLocation::Unique(end));
            true
        });
        location
    }

    /// Visit every possible location once, stopping when the consumer has
    /// enough evidence. Neither lookup nor uniqueness needs a heap allocation.
    fn visit_endings<'a>(
        &'a self,
        input: Input<'_>,
        max_skipped: usize,
        mut visit: impl FnMut(usize, ReplayEnding<'a>) -> bool,
    ) {
        if max_skipped > MAX_STEPS {
            return;
        }
        let observations = match input {
            Input::Known(cues) => return self.visit_symbols(cues, max_skipped, visit),
            Input::Text(observations) => observations,
        };
        if !(2..=MAX_STEPS).contains(&observations.len())
            || observations.iter().any(|s| s.trim_start().is_empty())
        {
            return;
        }
        let n = observations.len();
        let last = n - 1;
        let Some(final_id) = self.literals.id(&self.episodes, observations[last]) else {
            return;
        };
        let ends = self.literals.positions(final_id);
        // With a short final posting, checking a handful of bounded
        // spans directly avoids looking up every other observation.
        if ends.len() <= 4 {
            for p in ends {
                let history = &self.episodes[p.episode];
                let same = |step: usize, cue: usize| history[step].content == observations[cue];
                if let Some(end) = align(history, p.end, n, max_skipped, same) {
                    if !visit(p.episode, end) {
                        return;
                    }
                }
            }
            return;
        }
        let mut symbols = [0; MAX_STEPS];
        symbols[last] = final_id;
        for (id, &word) in symbols.iter_mut().zip(&observations[..last]) {
            let Some(symbol) = self.literals.id(&self.episodes, word) else {
                return;
            };
            *id = symbol;
        }
        self.visit_symbols(&symbols[..n], max_skipped, visit);
    }

    fn visit_symbols<'a>(
        &'a self,
        cues: &[usize],
        max_skipped: usize,
        visit: impl FnMut(usize, ReplayEnding<'a>) -> bool,
    ) {
        self.visit_postings(
            cues,
            max_skipped,
            |id| self.literals.positions(id),
            |id| id,
            visit,
        )
    }

    // Share the rarest-posting walk, including its de-duplication and
    // strict bounds. For patterns this is only the template prefilter.
    fn visit_postings<'a>(
        &'a self,
        cues: &[usize],
        max_skipped: usize,
        positions: impl Fn(usize) -> &'a [super::Position],
        symbol: impl Fn(usize) -> usize,
        mut visit: impl FnMut(usize, ReplayEnding<'a>) -> bool,
    ) {
        let n = cues.len();
        debug_assert!((2..=MAX_STEPS).contains(&n));
        let last = n - 1;
        let ends = positions(cues[last]);
        let mut rarest = ends;
        let mut offset = last;
        for (i, &cue) in cues[..last].iter().enumerate() {
            let rows = positions(cue);
            if rows.len() < rarest.len() {
                rarest = rows;
                offset = i;
            }
        }

        self.visit_anchors(rarest, offset, last, max_skipped, |episode, end| {
            let row = self.literals.row(episode);
            let same = |step: usize, cue: usize| symbol(row[step]) == cues[cue];
            // A final-cue posting already established this symbol.
            if offset != last && !same(end, last) {
                return true;
            }
            let Some(placement) = align(&self.episodes[episode], end, n, max_skipped, same) else {
                return true;
            };
            visit(episode, placement)
        });
    }

    // A required posting at observation "offset" bounds all possible ending
    // positions. Overlapping spans in the same episode are visited once.
    fn visit_anchors(
        &self,
        anchors: &[super::Position],
        offset: usize,
        last: usize,
        max_skipped: usize,
        mut visit: impl FnMut(usize, usize) -> bool,
    ) {
        if offset == last {
            for p in anchors {
                if !visit(p.episode, p.end) {
                    return;
                }
            }
            return;
        }
        let mut scanned = None;
        for p in anchors {
            if p.end < offset {
                continue;
            }
            let low = p.end + (last - offset);
            let high = (low + max_skipped + 1).min(self.episodes[p.episode].len());
            let from = match scanned {
                Some((episode, cursor)) if episode == p.episode => low.max(cursor),
                _ => low,
            };
            for end in from..high {
                if !visit(p.episode, end) {
                    return;
                }
            }
            scanned = Some((p.episode, high));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn episode(id: usize, text: &str) -> Vec<EncounterMemory> {
        text.chars()
            .enumerate()
            .map(|(i, c)| {
                let key = format!("{id}/{i}");
                EncounterMemory {
                    id: key.clone(),
                    key,
                    content: c.to_string(),
                    created_at: None,
                    source: None,
                    visibility: "public".into(),
                }
            })
            .collect()
    }

    #[test]
    fn every_small_subsequence_matches_an_exhaustive_oracle() {
        // Independently enumerate all subsets, including repeated cues,
        // overlapping anchor ranges and ends repeated in the same episode.
        let mut index = EpisodeIndex::default();
        let mut expected = BTreeMap::<(String, usize), Vec<Vec<String>>>::new();
        for bits in 2_usize..512 {
            let mut text = format!("{bits:b}")[1..].to_string();
            if bits % 7 == 0 {
                text.insert(bits % text.len(), 'x');
            }
            let rows = episode(bits, &text);
            for subset in 1_u32..(1 << rows.len()) {
                let count = subset.count_ones() as usize;
                if !(2..=5).contains(&count) {
                    continue;
                }
                let ids: Vec<_> = (0..rows.len()).filter(|i| subset & (1 << i) != 0).collect();
                let skipped = ids[count - 1] + 1 - ids[0] - count;
                let key: String = ids.iter().map(|&i| rows[i].content.as_str()).collect();
                for budget in skipped..=3 {
                    let path = ids.iter().map(|&i| rows[i].key.clone()).collect();
                    expected
                        .entry((key.clone(), budget))
                        .or_default()
                        .push(path);
                }
            }
            index.add(rows);
        }
        let mut checked = 0;
        for n in 2..=5 {
            for code in 0..3_usize.pow(n) {
                let cues: Vec<_> = (0..n)
                    .map(|j| ["0", "1", "x"][code / 3_usize.pow(j) % 3])
                    .collect();
                for skipped in 0..=3 {
                    let mut paths = expected
                        .remove(&(cues.concat(), skipped))
                        .unwrap_or_default();
                    let result = index.replay(&cues, skipped);
                    assert_eq!(
                        result.is_none(),
                        paths.is_empty(),
                        "{cues:?}, gap {skipped}"
                    );
                    let expected_location = result.as_ref().map(|found| {
                        let mut endings = found.endings();
                        let first = endings.next().unwrap();
                        match endings.next() {
                            None => ReplayLocation::Unique(first),
                            Some(second) => ReplayLocation::Ambiguous([first, second]),
                        }
                    });
                    assert_eq!(index.replay_location(&cues, skipped), expected_location);
                    checked += 1;
                    let Some(observed) = result else { continue };
                    assert_eq!(observed.unique_path().is_some(), paths.len() == 1);
                    let mut got = Vec::new();
                    for ep in observed.episodes {
                        for ending in ep.endings {
                            let mut prior = Vec::new();
                            let mut count = 0;
                            for path in ending.paths() {
                                assert_eq!(path.following(), ending.following());
                                assert_eq!(path.records().last(), Some(ending.last()));
                                assert!(path.omitted().count() <= skipped);
                                assert_eq!(
                                    path.matched()
                                        .map(|r| r.content.as_str())
                                        .collect::<Vec<_>>(),
                                    cues
                                );
                                let ids: Vec<_> = path.matched().map(|r| r.key.clone()).collect();
                                assert!(prior < ids);
                                prior = ids.clone();
                                got.push(ids);
                                count += 1;
                            }
                            assert_eq!(ending.unique_path().is_some(), count == 1);
                        }
                    }
                    paths.sort();
                    got.sort();
                    assert_eq!(got, paths, "{cues:?}, gap {skipped}");
                }
            }
        }
        assert_eq!(checked, 1440);
        assert!(expected.is_empty());
    }

    #[test]
    fn direct_and_indexed_anchors_recover_identical_repeated_paths() {
        // A one-record episode cannot support a two-cue replay. Adding
        // such episodes forces the common-ending branch without adding
        // any possible answer. Exercise every binary history of length 6.
        for bits in 0..64 {
            let mut row: String = (0..6)
                .map(|i| if bits & (1 << i) == 0 { 'A' } else { 'B' })
                .collect();
            row.push_str("ZX");
            let mut few = EpisodeIndex::default();
            let mut many = EpisodeIndex::default();
            few.add(episode(0, &row));
            many.add(episode(0, &row));
            for i in 1..=9 {
                many.add(episode(i, "Z"));
            }
            for code in 0..8 {
                let mut cues: Vec<_> = (0..3)
                    .map(|i| if code & (1 << i) == 0 { "A" } else { "B" })
                    .collect();
                cues.push("Z");
                for gaps in 0..=4 {
                    assert_eq!(few.replay(&cues, gaps), many.replay(&cues, gaps));
                    assert_eq!(
                        few.replay_location(&cues, gaps),
                        many.replay_location(&cues, gaps)
                    );
                }
            }
        }
    }

    #[test]
    fn the_maximal_window_preserves_its_high_bit_without_expanding_all_paths() {
        let mut index = EpisodeIndex::default();
        index.add(episode(1, &format!("{}Z!", "A".repeat(31))));
        let mut cues = ["A"; 16];
        cues[15] = "Z";
        let r = index.replay(&cues, 16).unwrap();
        let e = r.unique_ending().unwrap();
        assert_eq!(e.last().key, "1/31");
        assert_eq!(e.following()[0].content, "!");
        assert!(e.unique_path().is_none());
        let paths: Vec<_> = e.paths().take(3).collect();
        assert_eq!(paths.len(), 3);
        assert_eq!(paths[0].omitted().count(), 16);
        assert!(paths[0].omitted().all(|(n, _)| n == 15));
        assert!(paths[0].matched().ne(paths[1].matched()));
        let exact = index.replay(&cues, 0).unwrap().unique_path().unwrap();
        assert_eq!(exact.records()[0].key, "1/16");
        assert!(exact.omitted().next().is_none());
        assert!(index.replay(&cues, 17).is_none());
        assert!(index.replay(&["A"; 17], 0).is_none());
        assert!(index.replay(&["A", " "], 0).is_none());
        assert!(index.replay(&["A"], 1).is_none());
        assert!(index.replay(&[], usize::MAX).is_none());
    }

    #[test]
    fn joint_id_constraints_and_fixed_records_agree_with_exhaustive_replay() {
        // Short binary runs include identical cues, alternatives across
        // multiple endpoints, gaps, wrong IDs and out-of-order constraints.
        for bits in 32..64 {
            let mut index = EpisodeIndex::default();
            index.add(episode(0, &format!("{bits:b}")[1..]));
            for pattern in 8..16 {
                let words = ["0", "1"];
                let cues = [0, 1, 2].map(|i| words[(pattern >> i) & 1]);
                let Some(replay) = index.replay(&cues, 2) else {
                    continue;
                };
                for end in replay.endings() {
                    let paths = end.paths().collect::<Vec<_>>();
                    for (i, fixed) in end.fixed_records().enumerate() {
                        let first = paths[0].matched().nth(i).unwrap();
                        assert_eq!(
                            fixed,
                            paths
                                .iter()
                                .all(|p| p.matched().nth(i) == Some(first))
                                .then_some(first)
                        );
                    }
                    let ids = [
                        None,
                        Some("0/0"),
                        Some("0/1"),
                        Some("0/2"),
                        Some("0/3"),
                        Some("0/4"),
                    ];
                    for a in ids {
                        for b in ids {
                            for c in ids {
                                let query = [a, b, c];
                                let expected = paths.iter().copied().find(|p| {
                                    p.matched()
                                        .zip(query)
                                        .all(|(r, id)| id.is_none_or(|id| r.id == id))
                                });
                                assert_eq!(end.path_through(&query), expected);
                            }
                        }
                    }
                    assert!(end.path_through(&[]).is_none());
                    assert!(end.path_through(&[None; 4]).is_none());
                }
            }
        }
    }

    #[test]
    fn fixed_records_and_joint_paths_do_not_expand_a_large_loop() {
        let mut index = EpisodeIndex::default();
        index.add(episode(1, &format!("{}Z!", "A".repeat(31))));
        let mut cues = ["A"; 16];
        cues[15] = "Z";
        let end = index.replay(&cues, 16).unwrap().unique_ending().unwrap();
        assert_eq!(
            end.fixed_records()
                .flatten()
                .map(|r| r.key.as_str())
                .collect::<Vec<_>>(),
            ["1/31"]
        );
        // The very last of 300,540,195 possible placements.
        let mut ids = [None; 16];
        ids[0] = Some("1/16");
        let p = end.path_through(&ids).unwrap();
        assert_eq!(p.records().len(), 16);
        assert_eq!(p.following()[0].key, "1/32");
        ids[1] = Some("1/15");
        assert!(end.path_through(&ids).is_none());
    }

    #[test]
    fn check_compares_groups_including_blank_offsets_and_unfinished_runs() {
        // The nearer record 'x' is common across every ending and the one
        // before that is blank in one run. Neither can be used as a test.
        let mut index = EpisodeIndex::default();
        for (i, seq) in ["A1 xBY", "A2rxBN", "A3sxB"].iter().enumerate() {
            index.add(episode(i, seq));
        }
        let r = index.replay(&["A", "B"], 3).unwrap();
        let ask = r.next_check().unwrap();
        assert_eq!(
            (ask.steps_back, ask.alternatives, ask.worst_remaining),
            (3, 3, 1)
        );
        assert_eq!(
            r.confirm_prior(3, "3").unwrap().episodes[0].outcome,
            ReplayOutcome::Unfinished
        );
        assert!(r.confirm_prior(2, " ").is_none());
    }

    #[test]
    fn check_minimizes_possible_outcomes_then_group_size_then_distance() {
        // Each of the first two offsets yields two possible outcomes in
        // the worst case. At offset 1 a single answer retains four endings.
        // At offsets 2 and 3 only three are left, so favor offset 2.
        let mut index = EpisodeIndex::default();
        for (i, seq) in ["A11pBY", "A11pBY", "A11pBN", "A22pBN", "A22qBZ", "A22qBZ"]
            .iter()
            .enumerate()
        {
            index.add(episode(i, seq));
        }
        let r = index.replay(&["A", "B"], 3).unwrap();
        let ask = r.next_check().unwrap();
        assert_eq!(
            (ask.steps_back, ask.alternatives, ask.worst_remaining),
            (2, 3, 2)
        );
        assert_eq!(ask.choices.len(), 2);
        let after = r.confirm_prior(2, "2").unwrap();
        assert_eq!(after.next_check().unwrap().steps_back, 1);
        assert_eq!(
            after
                .confirm_prior(1, "p")
                .unwrap()
                .unique_path()
                .unwrap()
                .following()[0]
                .content,
            "N"
        );
    }
}
