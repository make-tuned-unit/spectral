//! Structural alignments with a bounded number of internal gaps. Templates
//! locate possibilities. A caller can also require all extracted values to
//! agree under a single renaming, including across the missing records.
use super::super::{normalize_template, NormalizedObservation, Patterns, StepVariation};
use super::{
    branches, EncounterMemory, EpisodeIndex, Masks, ReplayEnding, ReplayEpisode, ReplayPath,
    MAX_STEPS,
};
use std::{collections::HashMap, fmt, sync::Arc};

mod fragments;
pub use fragments::PatternFragmentReplay;

/// Which differences may be ignored when aligning a sequence of templates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParameterRule {
    /// Only the sequence of templates must agree. All values can change.
    Independent,
    /// Two extracted values are equal in the observations if and only if
    /// the corresponding historical values are equal. The comparison uses
    /// exact parameter bytes throughout this window. For example, the '7'
    /// in 'worker-7' and the '7' in 'row 7' are the same parameter value.
    /// Use this only when consistent relabeling is an appropriate assumption.
    OneToOne,
}

/// An ordered structural match. The raw historical records and every
/// non-identical step are available even if the template matches perfectly.
#[derive(Debug, PartialEq, Eq)]
pub struct PatternPath<'a> {
    placement: ReplayPath<'a>,
    /// True only if all matched records equal the observations byte for byte.
    pub exact: bool,
    /// One entry per non-identical step, including case-only changes.
    pub variations: Vec<StepVariation>,
}

impl<'a> PatternPath<'a> {
    /// Full prior span including any intervening records.
    pub fn records(&self) -> &'a [EncounterMemory] {
        self.placement.records()
    }

    /// Historical counterparts in observation order.
    pub fn matched(&self) -> impl Iterator<Item = &'a EncounterMemory> {
        self.placement.matched()
    }

    /// Omitted prior records and the index of the next observation.
    pub fn omitted(&self) -> impl Iterator<Item = (usize, &'a EncounterMemory)> {
        self.placement.omitted()
    }

    /// Actual subsequent records in this history, without any rewriting.
    pub fn following(&self) -> &'a [EncounterMemory] {
        self.placement.following()
    }
}

struct Query {
    steps: Vec<(String, NormalizedObservation)>,
    ids: Vec<Vec<usize>>,
    pending: u16,
    // Each bit marks another step sharing a concrete parameter.
    shared: [u16; MAX_STEPS],
    distinct: usize,
    single_values: bool,
}

impl Query {
    fn new(steps: Vec<(String, NormalizedObservation)>, rule: ParameterRule) -> Self {
        let mut pending = 0;
        let mut ids: Vec<Vec<usize>> = Vec::new();
        if rule == ParameterRule::OneToOne {
            let mut names = HashMap::new();
            for (i, (_, row)) in steps.iter().enumerate() {
                if !row.parameters.is_empty() {
                    pending |= 1 << i;
                }
                ids.push(
                    row.parameters
                        .iter()
                        .map(|value| {
                            let id = names.len();
                            *names.entry(value).or_insert(id)
                        })
                        .collect(),
                );
            }
        }
        // A repeated name near the end of a large window may invalidate
        // millions of earlier placements. Map the dependency once per query.
        let mut shared = [0u16; MAX_STEPS];
        let mut uses = Vec::<u16>::new();
        for (i, values) in ids.iter().enumerate() {
            for &id in values {
                if id == uses.len() {
                    uses.push(0);
                }
                uses[id] |= 1 << i;
            }
        }
        for positions in &uses {
            if positions.count_ones() > 1 {
                for step in bits(u32::from(*positions)) {
                    shared[step] |= positions & !(1 << step);
                }
            }
        }
        let single_values = ids.iter().all(|values| values.len() <= 1);
        Self {
            steps,
            ids,
            pending,
            shared,
            distinct: uses.len(),
            single_values,
        }
    }
}

/// All locations still possible under the selected parameter rule. Each
/// historical episode has one outcome regardless of loops or path count.
/// Successor votes compare actual text, never a proposed substitution.
#[derive(Debug)]
pub struct PatternReplay<'a> {
    pub rule: ParameterRule,
    pub episodes: Vec<ReplayEpisode<'a, PatternEnding<'a>>>,
    pub branches: Vec<(&'a str, usize)>,
}

impl<'a> PatternReplay<'a> {
    /// A single compatible historical endpoint, even if several paths fit.
    pub fn unique_ending(&self) -> Option<&PatternEnding<'a>> {
        let [run] = self.episodes.as_slice() else {
            return None;
        };
        let [end] = run.endings.as_slice() else {
            return None;
        };
        Some(end)
    }

    /// A single compatible placement of all observations.
    pub fn unique_path(&self) -> Option<PatternPath<'a>> {
        self.unique_ending()?.unique_path()
    }

    /// A strict majority from at least two independent episodes. Conflicts
    /// and unfinished episodes remain in the denominator.
    pub fn majority(&self) -> Option<(&'a str, usize)> {
        let &(content, votes) = self.branches.first()?;
        (votes >= 2 && votes > self.episodes.len() / 2).then_some((content, votes))
    }
}

/// A possible ending. Only paths satisfying the selected rule can be
/// inspected. The underlying template prefilter is never itself evidence.
pub struct PatternEnding<'a> {
    bounds: ReplayEnding<'a>,
    inputs: Arc<Query>,
    patterns: &'a Patterns,
    row: &'a [usize],
    parameters: &'a [Box<[usize]>],
    single: Option<u32>,
    // A shortened cue can fit more than one template within these bounds.
    // Only ambiguous fragment alignments need their own position masks.
    fragment_choices: Option<Box<[u32; MAX_STEPS]>>,
}

impl fmt::Debug for PatternEnding<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The lookup tables also contain nonparticipating histories.
        f.debug_struct("PatternEnding")
            .field("last", &self.last().key)
            .field("single_path", &self.single.is_some())
            .finish_non_exhaustive()
    }
}

impl<'a> PatternEnding<'a> {
    /// Original final record of this alignment.
    pub fn last(&self) -> &'a EncounterMemory {
        self.bounds.last()
    }

    /// Later records in the same prior history.
    pub fn following(&self) -> &'a [EncounterMemory] {
        self.bounds.following()
    }

    fn path(&self, mask: u32) -> PatternPath<'a> {
        let placement = self.bounds.path(mask);
        let mut variations = Vec::new();
        for (step, ((raw, norm), mem)) in self
            .inputs
            .steps
            .iter()
            .zip(placement.matched())
            .enumerate()
        {
            if *raw != mem.content {
                variations.push(StepVariation {
                    step,
                    // Matched templates may omit words. All parameter
                    // slots still correspond, in order and with the same type.
                    parameter_diffs: norm
                        .parameters
                        .iter()
                        .zip(normalize_template(&mem.content).parameters)
                        .filter(|(a, b)| *a != b)
                        .map(|(a, b)| (a.clone(), b))
                        .collect(),
                });
            }
        }
        PatternPath {
            placement,
            exact: variations.is_empty(),
            variations,
        }
    }

    /// Return a reconstruction only if all steps have a unique position.
    pub fn unique_path(&self) -> Option<PatternPath<'a>> {
        self.single.map(|mask| self.path(mask))
    }

    /// Lazily enumerate every placement, grouped by compatible substitutions.
    /// Do not infer recency or strength from the order.
    pub fn paths(&self) -> impl Iterator<Item = PatternPath<'a>> + '_ {
        self.placements().map(|mask| self.path(mask))
    }

    fn placements(&self) -> impl Iterator<Item = u32> + '_ {
        self.single.into_iter().chain(
            self.single
                .is_none()
                .then(|| self.masks())
                .into_iter()
                .flatten(),
        )
    }

    // A single placement needs one walk over the values. Local query
    // symbols are dense. For a small vocabulary, use indexed assignment
    // and a bounded reverse scan without creating two maps.
    fn accepts_fixed(&self, mask: u32) -> bool {
        let mut matched = [usize::MAX; MAX_STEPS];
        let keys = &mut matched[..self.inputs.distinct];
        for (i, j) in bits(mask).enumerate() {
            let names = &self.inputs.ids[i];
            let values = &self.parameters[self.row[j]];
            if names.len() != values.len() {
                return false;
            }
            for (&q, &h) in names.iter().zip(values.iter()) {
                if keys[q] == usize::MAX {
                    if keys.contains(&h) {
                        return false;
                    }
                    keys[q] = h;
                } else if keys[q] != h {
                    return false;
                }
            }
        }
        true
    }

    fn enough_values(&self, choices: &[u32; MAX_STEPS]) -> bool {
        let n = self.inputs.distinct;
        // This is a necessary condition only. Do the additional set walk
        // on wide, branching searches. A single path costs less to test.
        if n < 3
            || self.inputs.pending.count_ones() < 5
            || choices.iter().map(|v| v.count_ones()).sum::<u32>() <= 32
        {
            return true;
        }
        let slots = bits(u32::from(self.inputs.pending)).fold(0, |set, i| set | choices[i]);
        // Most traces have only a handful of identifiers. Count unique
        // local symbols on the stack before considering a larger table.
        if n <= MAX_STEPS {
            let mut seen = [0; MAX_STEPS];
            let mut len = 0;
            for pos in bits(slots) {
                for &id in &self.parameters[self.row[pos]] {
                    if !seen[..len].contains(&id) {
                        seen[len] = id;
                        len += 1;
                        if len == n {
                            return true;
                        }
                    }
                }
            }
            return false;
        }
        let mut available = std::collections::HashSet::new();
        for pos in bits(slots) {
            for &id in &self.parameters[self.row[pos]] {
                available.insert(id);
                if available.len() >= n {
                    return true;
                }
            }
        }
        false
    }

    // Stop after the second valid placement. Two paths can still lead
    // to the same ending, so this determines path uniqueness only.
    fn verified(mut self) -> Option<Self> {
        let bounds = self.bounds;
        self.single = if self.inputs.pending == 0 {
            (bounds.earliest == bounds.latest).then_some(bounds.earliest)
        } else if bounds.earliest == bounds.latest && self.inputs.distinct <= MAX_STEPS {
            if !self.accepts_fixed(bounds.earliest) {
                return None;
            }
            Some(bounds.earliest)
        } else {
            let mut masks = self.masks();
            let first = masks.next()?;
            masks.next().is_none().then_some(first)
        };
        Some(self)
    }

    fn masks(&self) -> impl Iterator<Item = u32> + '_ {
        let choices = self
            .fragment_choices
            .as_deref()
            .copied()
            .unwrap_or_else(|| {
                self.bounds.choices(|_, a, j| {
                    self.patterns.pattern(self.row[a]) == self.patterns.pattern(self.row[j])
                })
            });
        let n = self.inputs.steps.len();
        // Most steps, even in large histories, have a unique position. A
        // search branch represents a distinct substitution, not a path.
        let mut current = self.enough_values(&choices).then_some(Domains {
            choices,
            pending: self.inputs.pending,
        });
        let mut deferred = Vec::new();
        std::iter::from_fn(move || {
            while let Some(mut state) = current.take().or_else(|| deferred.pop()) {
                let Some(earliest) = state.trim(n) else {
                    continue;
                };
                if state.pending == 0 {
                    return Some(Masks::new(state.choices, earliest));
                }
                let cue = state.choose(&self.inputs.shared);
                let slot = state.choices[cue].trailing_zeros() as usize;
                let values = |pos: usize| self.parameters[self.row[pos]].as_ref();
                let prior = values(slot);
                // Identical substitutions may occur at many positions. Keep
                // them together, even when the original strings differ.
                let equivalent = if self.inputs.single_values {
                    // All pending observations have one value. Compute its
                    // historical positions once for this whole substitution.
                    if prior.len() != 1 {
                        continue;
                    }
                    let positions =
                        bits(u32::from(state.pending)).fold(0, |mask, i| mask | state.choices[i]);
                    select(positions, |j| values(j) == prior)
                } else {
                    select(state.choices[cue], |j| values(j) == prior)
                };
                let others = state.choices[cue] & !equivalent;
                if others != 0 {
                    let mut rest = state;
                    rest.choices[cue] = others;
                    deferred.push(rest);
                    state.choices[cue] &= !others;
                }
                state.pending &= !(1 << cue);
                if self.inputs.single_values {
                    let linked = self.inputs.shared[cue];
                    for other in bits(u32::from(state.pending)) {
                        state.choices[other] &= if linked & (1 << other) != 0 {
                            equivalent
                        } else {
                            !equivalent
                        };
                    }
                    // Every linked step is now fully determined as a
                    // substitution, possibly with many valid placements.
                    state.pending &= !linked;
                    current = Some(state);
                    continue;
                }
                let Some(binding) = Binding::new(&self.inputs.ids[cue], prior) else {
                    continue;
                };
                // A union of partial bijections is a bijection on its domain
                // iff each pair agrees in both directions. Filter all remaining
                // steps now. A later choice can only narrow these sets.
                for other in bits(u32::from(state.pending)) {
                    state.choices[other] = select(state.choices[other], |j| {
                        binding.allows(&self.inputs.ids[other], values(j))
                    });
                }
                current = Some(state);
            }
            None
        })
        .flatten()
    }
}

fn bits(mut mask: u32) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        if mask == 0 {
            return None;
        }
        let j = mask.trailing_zeros() as usize;
        mask &= mask - 1;
        Some(j)
    })
}

fn select(set: u32, accept: impl Fn(usize) -> bool) -> u32 {
    bits(set)
        .filter(|&j| accept(j))
        .fold(0, |mask, j| mask | (1 << j))
}

#[derive(Clone, Copy)]
struct Domains {
    choices: [u32; MAX_STEPS],
    pending: u16,
}

impl Domains {
    // Force single positions first. Otherwise, prioritize the step with
    // the most unresolved links, then the fewest possible placements.
    fn choose(&self, shared: &[u16; MAX_STEPS]) -> usize {
        bits(u32::from(self.pending))
            .min_by_key(|&i| {
                let n = self.choices[i].count_ones();
                let links = (self.pending & shared[i]).count_ones();
                (n > 1, std::cmp::Reverse(links), n)
            })
            .unwrap()
    }

    // Forward and reverse greedy walks leave exactly the positions that
    // admit an ordered prefix and suffix under the current constraints.
    fn trim(&mut self, n: usize) -> Option<u32> {
        let mut after = u32::MAX;
        let mut earliest = 0;
        for set in &mut self.choices[..n] {
            *set &= after;
            if *set == 0 {
                return None;
            }
            let bit = *set & set.wrapping_neg();
            earliest |= bit;
            after = !(bit | (bit - 1));
        }
        let mut before = u32::MAX;
        for set in self.choices[..n].iter_mut().rev() {
            *set &= before;
            before = (1_u32 << (31 - set.leading_zeros())) - 1;
        }
        Some(earliest)
    }
}

/// One pair of steps. The common case is a handful of values. Avoid
/// quadratic comparisons on long lists by indexing the two directions.
enum Binding<'a> {
    Short(&'a [usize], &'a [usize]),
    Indexed(HashMap<usize, usize>, HashMap<usize, usize>),
}

impl<'a> Binding<'a> {
    fn new(obs: &'a [usize], prior: &'a [usize]) -> Option<Self> {
        if obs.len() != prior.len() {
            return None;
        }
        if obs.len() <= 8 {
            for i in 0..obs.len() {
                if (0..i).any(|j| (obs[i] == obs[j]) != (prior[i] == prior[j])) {
                    return None;
                }
            }
            return Some(Self::Short(obs, prior));
        }
        let mut a = HashMap::new();
        let mut b = HashMap::new();
        for (&x, &y) in obs.iter().zip(prior) {
            if *a.entry(x).or_insert(y) != y || *b.entry(y).or_insert(x) != x {
                return None;
            }
        }
        Some(Self::Indexed(a, b))
    }

    fn allows(&self, obs: &[usize], prior: &[usize]) -> bool {
        obs.len() == prior.len()
            && obs.iter().zip(prior).all(|(&x, &y)| match self {
                Self::Short(a, b) => a.iter().zip(b.iter()).all(|(&i, &j)| (i == x) == (j == y)),
                Self::Indexed(a, b) => {
                    a.get(&x).is_none_or(|&j| j == y) && b.get(&y).is_none_or(|&i| i == x)
                }
            })
    }
}

impl EpisodeIndex {
    /// Locate all ordered placements of 2–16 observations by structural
    /// template with 0–16 intervening historical records in total. Reject
    /// empty normalized templates. No suffix or literal fallback.
    /// Returns None for an invalid request or no compatible placement.
    ///
    /// Under [ParameterRule::OneToOne], all visible matches must agree on
    /// one renaming *within each path*. An omitted record adds no constraint.
    /// The search branches on distinct candidate substitutions, so many
    /// different values in a long loop can cost more than an exact replay.
    pub fn replay_patterns(
        &self,
        observations: &[&str],
        max_skipped: usize,
        rule: ParameterRule,
    ) -> Option<PatternReplay<'_>> {
        if !(2..=MAX_STEPS).contains(&observations.len()) || max_skipped > MAX_STEPS {
            return None;
        }
        let steps: Vec<_> = observations
            .iter()
            .map(|&s| (s.to_owned(), normalize_template(s)))
            .collect();
        if steps.iter().any(|(_, obs)| obs.template.is_empty()) {
            return None;
        }
        let patterns = self
            .patterns
            .get_or_init(|| Patterns::build(&self.literals, &self.episodes));
        let mut ids = [0; MAX_STEPS];
        for (slot, (_, step)) in ids.iter_mut().zip(&steps) {
            *slot = patterns.id(&step.template)?;
        }
        let inputs = Arc::new(Query::new(steps, rule));
        let mut active = None;
        let mut group = Vec::new();
        let mut episodes = Vec::new();
        let summarize =
            |ends| ReplayEpisode::group(ends, |e: &PatternEnding<'_>| e.following().first());
        self.visit_postings(
            &ids[..observations.len()],
            max_skipped,
            |id| patterns.positions(id),
            |id| patterns.pattern(id),
            |episode, bounds| {
                let literals = self.literals.row(episode);
                let end = literals.len() - bounds.following.len();
                let found = PatternEnding {
                    row: &literals[end - bounds.span.len()..end],
                    parameters: if inputs.pending == 0 {
                        &[]
                    } else {
                        patterns.parameters(&self.literals, &self.episodes)
                    },
                    bounds,
                    patterns,
                    inputs: Arc::clone(&inputs),
                    single: None,
                    fragment_choices: None,
                };
                let Some(found) = found.verified() else {
                    return true;
                };
                if active != Some(episode) {
                    if !group.is_empty() {
                        episodes.push(summarize(std::mem::take(&mut group)));
                    }
                    active = Some(episode);
                }
                group.push(found);
                true
            },
        );
        if group.is_empty() {
            return None;
        }
        episodes.push(summarize(group));
        Some(PatternReplay {
            rule,
            branches: branches(&episodes),
            episodes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use ParameterRule::{Independent, OneToOne};

    fn events(ep: usize, steps: &[&str]) -> Vec<EncounterMemory> {
        steps
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let key = format!("{ep}/{i}");
                EncounterMemory {
                    key: key.clone(),
                    id: key,
                    content: (*s).into(),
                    created_at: None,
                    source: None,
                    visibility: "public".into(),
                }
            })
            .collect()
    }

    #[test]
    fn compare_every_path_to_independent_subsets() {
        // An independent oracle generates the template and all pairwise
        // equality constraints directly from a small alphabet. No production
        // normalization, IDs, pruning or candidate order enter the oracle.
        let alphabet = [
            ("Rack 1", 0, 1),
            ("rack 2", 0, 2),
            ("RACK 3.", 0, 3),
            ("slot-1", 1, 1),
            ("slot-2", 1, 2),
            ("slot-3", 1, 3),
            ("open", 2, 0),
        ];
        let runs = [
            [0, 1, 3, 2, 4, 3, 5, 6],
            [1, 1, 0, 1, 1, 0, 1, 1],
            [1, 0, 6, 3, 2, 6, 1, 4],
            [6, 6, 6, 6, 6, 6, 6, 6],
            [3, 4, 6, 3, 4, 1, 5, 2],
            [0, 1, 2, 0, 1, 2, 0, 1],
        ];
        let mut idx = EpisodeIndex::default();
        for (e, row) in runs.iter().enumerate() {
            idx.add(events(e, &row.map(|i| alphabet[i].0)));
        }
        for length in 2..=4 {
            for variant in 0..alphabet.len().pow(length as u32) {
                let mut num = variant;
                let probes: Vec<_> = (0..length)
                    .map(|_| {
                        let item = alphabet[num % alphabet.len()];
                        num /= alphabet.len();
                        item
                    })
                    .collect();
                let cues: Vec<_> = probes.iter().map(|t| t.0).collect();
                let gap = (variant + length) % 6;
                let mut loose = BTreeMap::<_, BTreeSet<Vec<_>>>::new();
                let mut strict = loose.clone();
                for (episode, row) in runs.iter().enumerate() {
                    for mask in 0u32..1 << row.len() {
                        if mask.count_ones() as usize != length {
                            continue;
                        }
                        let positions: Vec<_> =
                            (0..row.len()).filter(|j| mask & (1 << j) != 0).collect();
                        if positions[length - 1] + 1 - positions[0] > length + gap {
                            continue;
                        }
                        let prior: Vec<_> = positions.iter().map(|&i| alphabet[row[i]]).collect();
                        if !prior.iter().zip(&probes).all(|(a, b)| a.1 == b.1) {
                            continue;
                        }
                        let ids: Vec<_> =
                            positions.iter().map(|i| format!("{episode}/{i}")).collect();
                        let key = ids.last().unwrap().clone();
                        loose.entry(key.clone()).or_default().insert(ids.clone());
                        if (0..length).all(|i| {
                            (0..i)
                                .all(|j| (probes[i].2 == probes[j].2) == (prior[i].2 == prior[j].2))
                        }) {
                            strict.entry(key).or_default().insert(ids);
                        }
                    }
                }
                for (rule, expected) in [(Independent, loose), (OneToOne, strict)] {
                    let answer = idx.replay_patterns(&cues, gap, rule);
                    if expected.is_empty() {
                        assert!(answer.is_none(), "{cues:?}, {gap}, {rule:?}");
                        continue;
                    }
                    let answer = answer.unwrap();
                    assert_eq!(answer.rule, rule);
                    assert_eq!(answer.unique_ending().is_some(), expected.len() == 1);
                    assert_eq!(
                        answer.unique_path().is_some(),
                        expected.len() == 1 && expected.values().next().unwrap().len() == 1
                    );
                    let mut got = BTreeMap::new();
                    for run in answer.episodes {
                        for end in run.endings {
                            let mut paths = BTreeSet::new();
                            for path in end.paths() {
                                let exact = path
                                    .matched()
                                    .map(|m| m.content.as_str())
                                    .eq(cues.iter().copied());
                                assert_eq!(path.exact, exact);
                                assert_eq!(path.exact, path.variations.is_empty());
                                assert_eq!(path.omitted().count(), path.records().len() - length);
                                let keys: Vec<_> = path.matched().map(|m| m.key.clone()).collect();
                                assert!(paths.insert(keys));
                            }
                            assert_eq!(end.unique_path().is_some(), paths.len() == 1);
                            assert!(got.insert(end.last().key.clone(), paths).is_none());
                        }
                    }
                    assert_eq!(got, expected, "{cues:?}, {gap}, {rule:?}");
                }
            }
        }
    }

    #[test]
    fn several_values_in_the_same_step_must_fit_the_entire_substitution() {
        // Generate repeated transfers. Canonicalize the ordered endpoint
        // pairs directly, independently of the engine's binding algorithm.
        fn classes(pairs: impl Iterator<Item = [usize; 2]>) -> Vec<usize> {
            let mut ordered = vec![];
            pairs
                .flatten()
                .map(|n| {
                    if let Some(i) = ordered.iter().position(|&v| v == n) {
                        return i;
                    }
                    ordered.push(n);
                    ordered.len() - 1
                })
                .collect()
        }
        let make = |p: [usize; 2]| format!("worker-{} to worker-{}", p[0], p[1]);
        let mut idx = EpisodeIndex::default();
        let mut seed = 941u32;
        let mut draw = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            [(seed as usize >> 18) % 5, (seed as usize >> 9) % 5]
        };
        let pairs: Vec<_> = (0..10).map(|_| draw()).collect();
        let steps: Vec<_> = pairs.iter().copied().map(make).collect();
        idx.add(events(
            0,
            &steps.iter().map(String::as_str).collect::<Vec<_>>(),
        ));
        let mut expected = BTreeMap::<Vec<usize>, BTreeSet<Vec<String>>>::new();
        for mask in 1u32..(1 << 10) {
            if !(2..=6).contains(&mask.count_ones()) {
                continue;
            }
            let placed: Vec<_> = (0..10)
                .filter(|i| mask & (1 << i) != 0)
                .map(|i| format!("0/{i}"))
                .collect();
            let pattern = classes((0..10).filter(|i| mask & (1 << i) != 0).map(|i| pairs[i]));
            expected.entry(pattern).or_default().insert(placed);
        }
        for (pattern, paths) in expected {
            let steps: Vec<_> = pattern
                .chunks_exact(2)
                .map(|p| make([p[0] + 10, p[1] + 10]))
                .collect();
            let cues: Vec<_> = steps.iter().map(String::as_str).collect();
            let found = idx.replay_patterns(&cues, 10, OneToOne).unwrap();
            let mut actual = BTreeSet::new();
            for end in &found.episodes[0].endings {
                let mut n = 0;
                for path in end.paths() {
                    assert!(
                        actual.insert(path.matched().map(|r| r.key.clone()).collect::<Vec<_>>())
                    );
                    n += 1;
                }
                assert_eq!(end.unique_path().is_some(), n == 1);
            }
            assert_eq!(actual, paths);
        }
        // More than eight values per step exercises both sides of the
        // indexed check, including a duplicate that must be rejected.
        let a = "batch 1 2 3 4 5 6 7 8 9 10";
        let b = "batch 1 2 3 4 5 6 7 8 9 1";
        let mut other = EpisodeIndex::default();
        other.add(events(0, &[a, b, a, "done 9"]));
        let result = other.replay_patterns(&[a, "done 9"], 2, OneToOne).unwrap();
        assert_eq!(result.unique_ending().unwrap().paths().count(), 2);
    }

    #[test]
    fn many_parameters_both_directions_and_an_omission() {
        let mut idx = EpisodeIndex::default();
        let row = "table 1 2 3 4 5 6 7 8 9 10 9";
        idx.add(events(0, &[row, "checked 20", "checked 10", "success"]));
        idx.add(events(1, &[row, "checked 9", "inspect"]));
        idx.add(events(
            2,
            &["table 1 2 3 4 5 6 7 8 9 10 8", "checked 10", "bad"],
        ));
        idx.add(events(
            3,
            &["table 1 2 3 4 5 6 7 8 9 9 9", "checked 9", "bad"],
        ));
        let cue = "table 21 22 23 24 25 26 27 28 29 30 29";
        let path = idx
            .replay_patterns(&[cue, "checked 30"], 1, OneToOne)
            .unwrap()
            .unique_path()
            .unwrap();
        assert_eq!(path.matched().last().unwrap().key, "0/2");
        assert_eq!(path.omitted().next().unwrap().1.key, "0/1");
        assert_eq!(path.variations[0].parameter_diffs.len(), 11);
        assert_eq!(
            path.variations[1].parameter_diffs,
            [("30".into(), "10".into())]
        );
        assert!(idx
            .replay_patterns(&[cue, "checked 30"], 0, OneToOne)
            .is_none());
        let path = idx.replay_patterns(&["checked 30", cue], 1, OneToOne);
        assert!(path.is_none());
        let alt = idx
            .replay_patterns(&[cue, "checked 31"], 1, OneToOne)
            .unwrap();
        assert_eq!(alt.unique_path().unwrap().following()[0].key, "0/2");
        // Internal alias mismatch in the final, long step is checked first.
        let mut idx = EpisodeIndex::default();
        idx.add(events(0, &["checked 10", row]));
        assert!(idx
            .replay_patterns(&["checked 31", cue], 0, OneToOne)
            .is_none());
        assert!(idx
            .replay_patterns(&["checked 30", cue], 0, OneToOne)
            .is_some());
        assert!(idx
            .replay_patterns(
                &["checked 30", "table 21 22 23 24 25 26 27 28 29 30 21"],
                0,
                OneToOne
            )
            .is_none());
    }

    #[test]
    fn wide_domains_can_reject_a_late_repeat_or_too_few_names() {
        let mut prior: Vec<_> = (0..31).map(|i| format!("unit {i}")).collect();
        prior.push("end".into());
        let mut idx = EpisodeIndex::default();
        idx.add(events(
            0,
            &prior.iter().map(String::as_str).collect::<Vec<_>>(),
        ));
        let mut obs: Vec<_> = (0..15).map(|i| format!("unit {i}")).collect();
        obs.push("end".into());
        let mut steps: Vec<_> = obs.iter().map(String::as_str).collect();
        let mut scarce = EpisodeIndex::default();
        let mut content: Vec<_> = (0..31).map(|i| format!("unit {}", i % 14)).collect();
        content.push("end".into());
        scarce.add(events(
            1,
            &content.iter().map(String::as_str).collect::<Vec<_>>(),
        ));
        assert!(scarce.replay_patterns(&steps, 16, OneToOne).is_none());
        let many = idx.replay_patterns(&steps, 16, OneToOne).unwrap();
        assert!(many.unique_ending().is_some());
        assert!(many.unique_path().is_none());
        steps[14] = "unit 13";
        assert!(idx.replay_patterns(&steps, 16, OneToOne).is_none());
        // Two occurrences at distance 17 exhaust all sixteen gaps.
        prior[30] = "unit 13".into();
        let mut idx = EpisodeIndex::default();
        idx.add(events(
            0,
            &prior.iter().map(String::as_str).collect::<Vec<_>>(),
        ));
        assert!(idx.replay_patterns(&steps, 15, OneToOne).is_none());
        let found = idx.replay_patterns(&steps, 16, OneToOne).unwrap();
        let single = found.unique_path().unwrap();
        assert_eq!(single.omitted().count(), 16);
        assert_eq!(single.matched().nth(14).unwrap().key, "0/30");
    }
    #[test]
    fn long_repeated_prefix_stays_lazy_and_last_bit_is_real() {
        let mut idx = EpisodeIndex::default();
        let mut steps = ["worker-1"; 32];
        steps[31] = "stop 1";
        idx.add(events(0, &steps));
        let mut cues = ["worker-2"; 16];
        cues[15] = "stop 2";
        let replay = idx.replay_patterns(&cues, 16, OneToOne).unwrap();
        let end = replay.unique_ending().unwrap();
        assert_eq!(end.last().key, "0/31");
        assert!(end.unique_path().is_none());
        // C(31,15) paths. Iterate just a few, then reject a conflicting
        // final binding without searching all positional prefixes.
        assert_eq!(end.paths().take(4).count(), 4);
        cues[15] = "stop 7";
        assert!(idx.replay_patterns(&cues, 16, OneToOne).is_none());
        assert!(idx.replay_patterns(&cues, 16, Independent).is_some());
        assert!(idx.replay_patterns(&cues, 17, Independent).is_none());
        assert!(idx.replay_patterns(&["x"; 17], 0, OneToOne).is_none());
        assert!(idx.replay_patterns(&[], 0, OneToOne).is_none());
        assert!(idx.replay_patterns(&["stop 2"], 0, OneToOne).is_none());
        assert!(idx
            .replay_patterns(&["  ", "stop 2"], 0, OneToOne)
            .is_none());
        // Rebuilding after another eligible episode invalidates both tables.
        idx.add(events(1, &["worker-9", "stop 3", "complete"]));
        assert_eq!(
            idx.replay_patterns(&["worker-1", "stop 9"], 0, OneToOne)
                .unwrap()
                .unique_path()
                .unwrap()
                .following()[0]
                .content,
            "complete"
        );
    }
}
