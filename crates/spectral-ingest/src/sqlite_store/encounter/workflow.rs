//! Compare prior workflows from their start or at the same most recent
//! action. Each state builds its vocabulary from observations before its
//! next action, including cases with no recorded next step.
//! No retrieved text, prediction, success judgment or feedback is generated.

use super::{RoutineEpisodeStep, SqliteStore};
use crate::document::ordered_doc_terms;
use anyhow::Result;
use chrono::{DateTime, Utc};
use spectral_core::visibility::Visibility;
use std::collections::HashMap;
use std::sync::Arc;

mod replay;
mod returns;
pub use returns::{WorkflowReturn, WorkflowReturnWitness};
mod scope;
use super::revision::EpisodeScope;
pub use replay::{WorkflowMajority, WorkflowReplay, WorkflowReplayBranch, WorkflowWindow};

/// Which observed actions must agree before a historical run can vote.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WorkflowBasis {
    /// Require the complete action sequence from the beginning.
    #[default]
    FromStart,
    /// Compare at the first occurrence of the latest action in each run.
    /// Earlier actions may differ. A longer common ending receives more
    /// weight and every witness reports how much of the sequence matched.
    LatestAction,
}

/// How observations in the eligible runs contribute to context overlap.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WorkflowRanking {
    /// Cosine similarity with inverse document frequency.
    #[default]
    Overlap,
    /// Also favor repeatable clues with different distributions of next
    /// actions, counting unfinished episodes as their own group.
    Distinctive,
    /// Preserve the distinctive comparison and rank with a second,
    /// regularized projection of the same observations on prior cases.
    /// Supervised by the recorded next step, including missing outcomes.
    /// Costs additional time and memory to prepare a reusable index. Large
    /// projections may use two extra threads until preparation completes.
    Projected,
    /// Projected comparison with one additional text field containing
    /// the most recent observation for each explicit label.
    Labeled,
}

/// The default requires a complete prefix. Shorter comparisons are opt-in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkflowConfig {
    pub basis: WorkflowBasis,
    pub ranking: WorkflowRanking,
}

impl WorkflowConfig {
    /// Compare at the latest action and adjust for overlapping evidence.
    /// The first matching position in each run still casts just one vote.
    pub fn projected() -> Self {
        Self {
            basis: WorkflowBasis::LatestAction,
            ranking: WorkflowRanking::Projected,
        }
    }

    /// Keep the latest line for each label (e.g. "User: " or "Worker: ")
    /// across action boundaries. Labels start with a letter, continue with
    /// letters, digits, underscores or hyphens and have at most 64 bytes.
    /// The colon must be followed by whitespace and nonblank text.
    /// Labels are case-sensitive text features. They confer no authority.
    pub fn labeled() -> Self {
        Self {
            basis: WorkflowBasis::LatestAction,
            ranking: WorkflowRanking::Labeled,
        }
    }

    /// Compare the same latest action in runs that may have started differently.
    pub fn latest_action() -> Self {
        Self {
            basis: WorkflowBasis::LatestAction,
            ranking: WorkflowRanking::Distinctive,
        }
    }
}

/// A live event, supplied independently and in order from the start of the run.
/// Action strings are opaque. They must match the recorded bytes exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowEvent<'a> {
    Observation(&'a str),
    Action(&'a str),
}

/// The complete historical prefix and the separate action that followed.
/// Read `shared_actions` before treating this as a match from the beginning.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorkflowWitness<'a> {
    pub prior: &'a [RoutineEpisodeStep],
    pub next: &'a RoutineEpisodeStep,
    /// Cosine similarity of observations, excluding the action and its result.
    pub similarity: f64,
    /// Number of actions preceding this recorded continuation.
    pub recorded_actions: usize,
    /// Longest common ending of the observed and recorded action sequences.
    pub shared_actions: usize,
    /// This episode's share of the total weight, including unfinished runs.
    pub weight: f64,
}

/// One observed continuation. Support counts unweighted, distinct episodes.
#[derive(Debug, PartialEq)]
pub struct WorkflowBranch<'a> {
    pub action: &'a str,
    /// Share of contextual support, including unfinished cases in the denominator.
    /// This is a retrieval score, not the probability that an action works.
    pub weight: f64,
    /// Signed support after accounting for overlap between cases.
    /// None on a plain comparison, a single outcome or a count-only match.
    pub projection: Option<f64>,
    /// Score used for ordering. Equals weight without an adjustment.
    /// A branch with zero direct support cannot be promoted.
    pub ranking_score: f64,
    /// One per episode, with a highest-weight case first.
    pub witnesses: Vec<WorkflowWitness<'a>>,
}

/// Evidence for all alternatives under the selected comparison rule.
#[derive(Debug, PartialEq)]
pub struct WorkflowComparison<'a> {
    pub config: WorkflowConfig,
    /// Total number of actual actions in the live run.
    pub observed_actions: usize,
    /// Required matching length. At the start of a run there is no
    /// preceding action; after that LatestAction requires exactly one.
    pub matched_actions: usize,
    pub episodes: usize,
    pub branches: Vec<WorkflowBranch<'a>>,
    /// Matching episodes in which no following action was observed.
    pub unfinished: Vec<&'a [RoutineEpisodeStep]>,
    pub unfinished_weight: f64,
    /// Signed support for the unfinished group under the same projection.
    pub unfinished_projection: Option<f64>,
    /// True if support fell back to equal weight per episode because no
    /// observation features matched at this action prefix.
    pub counts_only: bool,
}

impl<'a> WorkflowComparison<'a> {
    /// The unique highest-ranked recorded branch. An observation alone with
    /// no supporting overlap, a tie, or only unfinished cases has no leader.
    pub fn leading(&self) -> Option<&WorkflowBranch<'a>> {
        let first = self.branches.first()?;
        if (self.matched_actions == 0 && self.counts_only)
            || first.weight == 0.0
            || self.branches.get(1).is_some_and(|b| {
                // Avoid naming a leader based on solver roundoff.
                let tolerance = if first.projection.is_some() {
                    1e-9
                } else {
                    0.0
                };
                (b.ranking_score - first.ranking_score).abs() <= tolerance
            })
        {
            return None;
        }
        Some(first)
    }

    /// How close the best alternative comes to the leader: the runner-up's
    /// ordering score as a share of the leader's, from 0 to 1. Zero means no
    /// other recorded action has support here. None when there is no leader.
    ///
    /// A high share marks a decision the history does not settle. Show the
    /// alternatives in `branches` then. This compares retrieval scores. It is
    /// not the probability that the leading action is right or that it works.
    /// Unfinished runs are not an alternative here. Read `unfinished_weight`.
    pub fn runner_up_share(&self) -> Option<f64> {
        let first = self.leading()?;
        let next = self
            .branches
            .get(1)
            .map_or(0.0, |b| b.ranking_score.max(0.0));
        Some(if first.ranking_score > 0.0 {
            (next / first.ranking_score).min(1.0)
        } else {
            1.0
        })
    }

    /// The leader, only when the runner-up reaches at most `max_share` of
    /// its score. Otherwise None, and the caller should present `branches`
    /// as alternatives. A `max_share` of 1 or more equals [`Self::leading`].
    /// Opt-in. No other comparison or ranking reads this threshold.
    pub fn decisive(&self, max_share: f64) -> Option<&WorkflowBranch<'a>> {
        let share = self.runner_up_share()?;
        if share <= max_share {
            self.leading()
        } else {
            None
        }
    }

    /// A count majority is separate from contextual relevance. Require
    /// two independent votes and more than half of all matching episodes.
    pub fn majority(&self) -> Option<&WorkflowBranch<'a>> {
        self.branches
            .iter()
            .find(|b| b.witnesses.len() >= 2 && b.witnesses.len() > self.episodes / 2)
    }
}

/// Where in the prior observations a cue was compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorkflowField {
    /// All observations from the start.
    History,
    /// All observations after the most recent action, or all at the start.
    SinceAction,
    /// Most recent observation since the last action.
    Last,
    /// Directly after an action with no intervening observation.
    Immediate,
    /// Pooled latest observations per explicit label, including earlier
    /// action intervals. Only used with [WorkflowRanking::Labeled].
    LastPerLabel,
}

use WorkflowField as Field;

/// One component of the cosine similarity for a specific cited step.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowCue {
    pub field: WorkflowField,
    /// One or two normalized terms, empty for the immediate-action boundary.
    pub terms: Vec<String>,
    /// Number of eligible episodes with this feature at this decision.
    pub episodes: usize,
    /// How many of those episodes continued with the cited action.
    pub following: usize,
    /// The sum of the cue contributions recovers the witness similarity.
    pub contribution: f64,
}

/// How one historical prefix participates in reconstructing the live
/// observations. The signed coefficients of cases with the same next
/// action sum to the branch's projection, to numerical precision.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorkflowInfluence<'a> {
    pub prior: &'a [RoutineEpisodeStep],
    pub next: Option<&'a RoutineEpisodeStep>,
    /// Feature inner product, including action alignment and a common bias.
    pub overlap: f64,
    /// Negative means the case offsets redundant or mismatched evidence.
    /// It does not mean that the action failed.
    pub coefficient: f64,
}

// Word or within-observation bigram. Token zero is reserved for boundaries.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Feature(Field, u32, u32);

type Frequencies = HashMap<(u32, u32), usize>;

#[derive(Default, Clone)]
struct Observations {
    history: Frequencies,
    recent: Frequencies,
    last: Frequencies,
    // Allocated only if the opt-in mode encounters a labeled observation.
    // Boxed so that the usual case costs one pointer.
    #[allow(clippy::box_collection)]
    labeled: Option<Box<HashMap<String, Frequencies>>>,
    after_action: bool,
    // The live action path in LatestAction mode only.
    path: Vec<usize>,
}

impl Observations {
    fn observe(&mut self, terms: impl Iterator<Item = u32>) {
        self.after_action = false;
        self.last.clear();
        let mut previous = 0;
        for term in terms {
            if term != 0 {
                for map in [&mut self.history, &mut self.recent, &mut self.last] {
                    *map.entry((0, term)).or_default() += 1;
                    if previous != 0 {
                        *map.entry((previous, term)).or_default() += 1;
                    }
                }
            }
            previous = term;
        }
    }

    /// Keep the current record per explicit text label across intervening
    /// actions. This is an extra comparison field, never an identity check.
    fn observe_text(
        &mut self,
        text: &str,
        ranking: WorkflowRanking,
        terms: impl Iterator<Item = u32>,
    ) {
        self.observe(terms);
        if ranking != WorkflowRanking::Labeled {
            return;
        }
        let Some((label, body)) = text.split_once(':') else {
            return;
        };
        if label.len() > 64
            || !label.starts_with(char::is_alphabetic)
            || !label
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
            || !body.starts_with(char::is_whitespace)
            || body.trim_start().is_empty()
        {
            return;
        }
        let rows = self.labeled.get_or_insert_with(Default::default);
        if let Some(row) = rows.get_mut(label) {
            row.clone_from(&self.last);
        } else {
            rows.insert(label.to_owned(), self.last.clone());
        }
    }

    fn advance(&mut self) {
        self.recent.clear();
        self.last.clear();
        self.after_action = true;
    }

    fn visit(&self, mut visit: impl FnMut(Feature, f64)) {
        for (field, map) in [
            (Field::History, &self.history),
            (Field::SinceAction, &self.recent),
            (Field::Last, &self.last),
        ] {
            for (&(a, b), &tf) in map {
                visit(Feature(field, a, b), 1.0 + (tf as f64).ln());
            }
        }
        if let Some(rows) = &self.labeled {
            // Pool integer counts before applying log TF, once per feature.
            // The per-record bigrams never cross a boundary. As for all fields
            // the builder and live lookup reduce in canonical feature order.
            let mut pooled = Frequencies::new();
            for row in rows.values() {
                for (&key, &tf) in row {
                    *pooled.entry(key).or_default() += tf;
                }
            }
            for ((a, b), tf) in pooled {
                visit(Feature(Field::LastPerLabel, a, b), 1.0 + (tf as f64).ln());
            }
        }
        if self.after_action {
            visit(Feature(Field::Immediate, 0, 0), 1.0);
        }
    }
}

mod features;
mod projection;

/// One distinct historical run at a specific action prefix.
struct Case {
    episode: usize,
    // offset == length means no subsequent action is visible.
    offset: usize,
    branch: Option<usize>,
    depth: usize,
    immediate: bool,
}

#[derive(Default)]
struct Prefix {
    // Exact action bytes -> (child state, branch within this prefix).
    next: HashMap<String, (usize, usize)>,
    // First case and number of independent witnesses, in branch order.
    groups: Vec<(usize, usize)>,
    cases: Vec<Case>,
}

struct State {
    prefix: Prefix,
    features: features::Features,
    projection: Option<projection::Projection>,
    // Indices only. Original episode order still determines votes and all
    // floating-point reductions. Small states use a direct scan.
    by_next_key: Box<[u32]>,
}

const INDEX_CUES_AT: usize = 64;

impl State {
    fn case_for_key(&self, episodes: &[Vec<RoutineEpisodeStep>], key: &str) -> Option<usize> {
        let cases = &self.prefix.cases;
        let next = |case: &Case| episodes[case.episode][case.offset].memory.key.as_str();
        if cases.len() < INDEX_CUES_AT {
            return cases
                .iter()
                .position(|case| case.branch.is_some() && next(case) == key);
        }
        let pos = self
            .by_next_key
            .partition_point(|&i| next(&cases[i as usize]) < key);
        let case = *self.by_next_key.get(pos)? as usize;
        (next(&cases[case]) == key).then_some(case)
    }
}

#[derive(Default)]
struct Building {
    prefix: Prefix,
    features: features::Builder,
}

impl Building {
    fn record(
        &mut self,
        episode: usize,
        offset: usize,
        action: Option<(&str, usize)>,
        depth: usize,
        observed: &Observations,
    ) {
        let prefix = &mut self.prefix;
        // Runs are processed as a unit. In LatestAction mode the same
        // state can be revisited in a loop. Select the first occurrence
        // before reading its result or looking at later observations.
        if prefix
            .cases
            .last()
            .is_some_and(|case| case.episode == episode)
        {
            return;
        }
        self.features.add(observed, prefix.cases.len());
        let branch = action.map(|(label, child)| {
            let group = if let Some(&(_, group)) = prefix.next.get(label) {
                group
            } else {
                let group = prefix.groups.len();
                prefix.groups.push((prefix.cases.len(), 0));
                prefix.next.insert(label.to_owned(), (child, group));
                group
            };
            prefix.groups[group].1 += 1;
            group
        });
        prefix.cases.push(Case {
            episode,
            offset,
            branch,
            depth,
            immediate: observed.after_action,
        });
    }

    fn finish(
        self,
        order: &[u32],
        ranking: WorkflowRanking,
        book: Option<&Endings>,
        episodes: &[Vec<RoutineEpisodeStep>],
    ) -> Result<State> {
        let features = self.features.finish(&self.prefix, order, ranking)?;
        let projection = if matches!(
            ranking,
            WorkflowRanking::Projected | WorkflowRanking::Labeled
        ) {
            projection::Projection::build(&features, &self.prefix, book)
        } else {
            None
        };
        let cases = &self.prefix.cases;
        let mut by_next_key = Vec::new();
        if cases.len() >= INDEX_CUES_AT {
            // One case per episode, and build checks that the episode count
            // fits in u32. Unfinished offsets point past the final record.
            by_next_key.extend(
                cases
                    .iter()
                    .enumerate()
                    .filter_map(|(i, case)| case.branch.map(|_| i as u32)),
            );
            by_next_key.sort_unstable_by_key(|&i| {
                let case = &cases[i as usize];
                (&episodes[case.episode][case.offset].memory.key, i)
            });
        }
        Ok(State {
            by_next_key: by_next_key.into_boxed_slice(),
            features,
            prefix: self.prefix,
            projection,
        })
    }
}

/// Read-only snapshot of prior episodes in two explicitly designated wings.
/// Discard it on a change of data, time, audience or active session.
#[derive(Clone)]
pub struct WorkflowIndex {
    episodes: Arc<[Vec<RoutineEpisodeStep>]>,
    dictionary: Arc<HashMap<Arc<str>, u32>>,
    words: Arc<[Arc<str>]>,
    states: Arc<[State]>,
    scope: Arc<EpisodeScope>,
    config: WorkflowConfig,
    // Only needed for a comparison on a shorter ending. Each action has a
    // state id. Case.depth prevents reading any part of the subsequent path.
    endings: Option<Arc<Endings>>,
}

#[derive(Default)]
struct Endings {
    action_wing: String,
    returns: std::sync::OnceLock<returns::Pairs>,
    ids: HashMap<String, usize>,
    paths: Vec<Vec<usize>>,
}

impl SqliteStore {
    /// Index fully ordered episodes consisting only of observations and
    /// actions. A single observation with no action is an unfinished episode.
    pub fn workflow_index(
        &self,
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
        observation_wing: &str,
        action_wing: &str,
    ) -> Result<WorkflowIndex> {
        self.workflow_index_with(
            visibility,
            before,
            active_session,
            observation_wing,
            action_wing,
            WorkflowConfig::default(),
        )
    }

    /// Index the same scoped episodes with an explicit matching rule.
    pub fn workflow_index_with(
        &self,
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
        observation_wing: &str,
        action_wing: &str,
        config: WorkflowConfig,
    ) -> Result<WorkflowIndex> {
        anyhow::ensure!(
            !observation_wing.trim().is_empty()
                && !action_wing.trim().is_empty()
                && observation_wing != action_wing,
            "choose two distinct nonempty wings"
        );
        let mut scope = EpisodeScope::start(self, visibility, active_session)?;
        let mut episodes = self.ordered_episodes(
            visibility,
            before,
            active_session,
            1,
            |w| scope.include(w, before),
            None,
        )?;
        episodes.retain(|episode| {
            episode.iter().all(|step| {
                (step.wing == action_wing || step.wing == observation_wing)
                    && !step.memory.content.trim().is_empty()
            })
        });
        let index = WorkflowIndex::build(episodes, action_wing, scope, config)?;
        index.scope.verify_built(self)?;
        Ok(index)
    }
}

impl WorkflowIndex {
    fn build(
        episodes: Vec<Vec<RoutineEpisodeStep>>,
        action_wing: &str,
        scope: EpisodeScope,
        config: WorkflowConfig,
    ) -> Result<Self> {
        u32::try_from(episodes.len()).map_err(|_| anyhow::anyhow!("too many workflow episodes"))?;
        let mut states = vec![Building::default()];
        let mut endings = (config.basis == WorkflowBasis::LatestAction).then(|| Endings {
            action_wing: action_wing.to_owned(),
            ..Default::default()
        });
        let mut dictionary = HashMap::<Arc<str>, u32>::new();
        // Batch tokenization, never concatenating across event boundaries.
        for (batch, chunk) in episodes.chunks(256).enumerate() {
            let mut tokens = ordered_doc_terms(
                chunk
                    .iter()
                    .flatten()
                    .filter(|step| step.wing != action_wing)
                    .map(|step| step.memory.content.as_str()),
            )?
            .into_iter();
            for (i, episode) in chunk.iter().enumerate() {
                let id = batch * 256 + i;
                let mut state = 0;
                let mut depth = 0;
                if let Some(book) = &mut endings {
                    book.paths.push(Vec::new());
                }
                let mut observed = Observations::default();
                for (offset, step) in episode.iter().enumerate() {
                    if step.wing == action_wing {
                        let label = step.memory.content.as_str();
                        let child = match &mut endings {
                            Some(book) => {
                                let next =
                                    *book.ids.entry(label.to_owned()).or_insert(states.len());
                                book.paths[id].push(next);
                                next
                            }
                            None => states[state]
                                .prefix
                                .next
                                .get(label)
                                .map_or(states.len(), |edge| edge.0),
                        };
                        if child == states.len() {
                            states.push(Building::default());
                        }
                        states[state].record(id, offset, Some((label, child)), depth, &observed);
                        state = child;
                        depth += 1;
                        observed.advance();
                    } else {
                        let words = tokens.next().expect("one row per observation");
                        anyhow::ensure!(
                            dictionary.len().saturating_add(words.len()) < u32::MAX as usize,
                            "workflow vocabulary too large"
                        );
                        observed.observe_text(
                            &step.memory.content,
                            config.ranking,
                            words.into_iter().map(|word| {
                                let next = 1 + dictionary.len() as u32;
                                if let Some(&id) = dictionary.get(word.as_str()) {
                                    id
                                } else {
                                    dictionary.insert(Arc::from(word), next);
                                    next
                                }
                            }),
                        );
                    }
                }
                states[state].record(id, episode.len(), None, depth, &observed);
            }
        }
        let mut order = vec![0; dictionary.len() + 1];
        let mut terms: Vec<_> = dictionary.iter_mut().collect();
        terms.sort_unstable_by_key(|(word, _)| *word);
        let mut words = Vec::with_capacity(terms.len());
        for (i, (word, id)) in terms.into_iter().enumerate() {
            words.push(Arc::clone(word));
            order[*id as usize] = 1 + i as u32;
            *id = 1 + i as u32;
        }
        let states = states
            .into_iter()
            .map(|s| s.finish(&order, config.ranking, endings.as_ref(), &episodes))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            episodes: episodes.into(),
            dictionary: Arc::new(dictionary),
            words: words.into(),
            states: states.into(),
            scope: Arc::new(scope),
            config,
            endings: endings.map(Arc::new),
        })
    }

    pub fn episodes(&self) -> usize {
        self.episodes.len()
    }

    /// Start a streaming comparison with this frozen view of the past.
    pub fn cursor(&self) -> WorkflowCursor<'_> {
        WorkflowCursor {
            index: self,
            position: (!self.episodes.is_empty()).then_some(0),
            matched_actions: 0,
            seen: false,
            observed: Arc::default(),
        }
    }

    /// Compare a live run supplied from the beginning with the configured
    /// rule. No comparison silently changes to a shorter rule.
    pub fn compare(&self, events: &[WorkflowEvent<'_>]) -> Result<Option<WorkflowComparison<'_>>> {
        let mut cursor = self.cursor();
        cursor.extend(events)?;
        Ok(cursor.compare())
    }
}

/// An observed run against one frozen index. Only caller-supplied events
/// advance it. A comparison borrows the historical witnesses, so inspecting
/// them never changes this cursor or sends feedback.
///
/// An unknown action or blank observation breaks the match for the rest of
/// this run. Use a new cursor when a new, independently observed run starts.
pub struct WorkflowCursor<'a> {
    index: &'a WorkflowIndex,
    position: Option<usize>,
    matched_actions: usize,
    seen: bool,
    observed: Arc<Observations>,
}

impl<'a> WorkflowCursor<'a> {
    /// Append one actual event. Returns true while this action prefix
    /// exists, even when it has no known continuation.
    pub fn observe(&mut self, event: WorkflowEvent<'_>) -> Result<bool> {
        self.extend(std::slice::from_ref(&event))
    }

    /// Append events in order. Only new observations are tokenized.
    /// If tokenization fails the cursor stays at its original position.
    pub fn extend(&mut self, events: &[WorkflowEvent<'_>]) -> Result<bool> {
        let Some(mut position) = self.position else {
            return Ok(false);
        };
        let mut actions = self.matched_actions;
        let mut texts = Vec::new();
        for &event in events {
            match event {
                WorkflowEvent::Action(action) => {
                    let next = match &self.index.endings {
                        Some(book) => book.ids.get(action).copied(),
                        None => self.index.states[position]
                            .prefix
                            .next
                            .get(action)
                            .map(|edge| edge.0),
                    };
                    let Some(child) = next else {
                        self.position = None;
                        return Ok(false);
                    };
                    position = child;
                    actions += 1;
                }
                WorkflowEvent::Observation(text) if text.trim().is_empty() => {
                    self.position = None;
                    return Ok(false);
                }
                WorkflowEvent::Observation(text) => texts.push(text),
            }
        }
        let mut tokens = ordered_doc_terms(texts)?.into_iter();
        let observed = Arc::make_mut(&mut self.observed);
        for event in events {
            match event {
                WorkflowEvent::Action(label) => {
                    if let Some(book) = &self.index.endings {
                        observed.path.push(book.ids[*label]);
                    }
                    observed.advance();
                }
                WorkflowEvent::Observation(text) => {
                    let words = tokens.next().expect("one row per observation");
                    observed.observe_text(
                        text,
                        self.index.config.ranking,
                        words
                            .iter()
                            .map(|w| self.index.dictionary.get(w.as_str()).copied().unwrap_or(0)),
                    );
                }
            }
        }
        self.position = Some(position);
        self.matched_actions = actions;
        self.seen |= !events.is_empty();
        Ok(true)
    }

    /// Freeze this observed run. Later calls to observe cannot change the
    /// snapshot. The original index and unmodified term counts are shared.
    pub fn snapshot(&self) -> WorkflowEvidence {
        WorkflowEvidence {
            index: self.index.clone(),
            position: self.position.filter(|_| self.seen),
            matched_actions: self.matched_actions,
            observed: Arc::clone(&self.observed),
        }
    }

    /// Explain a cited continuation by its source key. Unrelated or
    /// unavailable keys return None. A count-only vote has no text cues.
    pub fn explain(&self, next_key: &str) -> Option<Vec<WorkflowCue>> {
        self.index.explain(
            self.position.filter(|_| self.seen)?,
            &self.observed,
            next_key,
        )
    }

    /// Signed influence of every case, in historical episode order.
    /// Available only when a projected comparison has observation overlap
    /// and at least two possible outcomes. Recomputed on demand.
    pub fn influences(&self) -> Option<Vec<WorkflowInfluence<'a>>> {
        self.index.influences(
            self.position.filter(|_| self.seen)?,
            self.matched_actions,
            &self.observed,
        )
    }

    /// Recorded continuations and incomplete cases under this index's rule.
    pub fn compare(&self) -> Option<WorkflowComparison<'a>> {
        self.index.comparison(
            self.position.filter(|_| self.seen)?,
            self.matched_actions,
            &self.observed,
        )
    }
}

/// Read-only workflow context for one turn. No method can append a
/// predicted or retrieved event to the independently observed live run.
#[derive(Clone)]
pub struct WorkflowEvidence {
    index: WorkflowIndex,
    position: Option<usize>,
    matched_actions: usize,
    observed: Arc<Observations>,
}

impl WorkflowEvidence {
    /// Explain the features shared with a recorded next step in this snapshot.
    pub fn explain(&self, next_key: &str) -> Option<Vec<WorkflowCue>> {
        self.index.explain(self.position?, &self.observed, next_key)
    }

    /// Inspect the signed projection on this frozen evidence.
    pub fn influences(&self) -> Option<Vec<WorkflowInfluence<'_>>> {
        self.index
            .influences(self.position?, self.matched_actions, &self.observed)
    }

    pub fn compare(&self) -> Option<WorkflowComparison<'_>> {
        self.index
            .comparison(self.position?, self.matched_actions, &self.observed)
    }
}

impl WorkflowIndex {
    fn explain(
        &self,
        position: usize,
        observed: &Observations,
        next_key: &str,
    ) -> Option<Vec<WorkflowCue>> {
        let state = &self.states[position];
        let case = state.case_for_key(&self.episodes, next_key)?;
        Some(
            state
                .features
                .explain(observed, &state.prefix, case, &self.words),
        )
    }

    fn alignment(
        &self,
        case: &Case,
        observed_actions: usize,
        observed: &Observations,
    ) -> (usize, f64) {
        match &self.endings {
            Some(book) if observed_actions > 0 => {
                let path = &book.paths[case.episode][..case.depth];
                let shared = observed
                    .path
                    .iter()
                    .rev()
                    .zip(path.iter().rev())
                    .take_while(|(a, b)| a == b)
                    .count();
                // Each additional matching action has diminishing
                // influence. A shared start also counts once. The effect
                // on weight is bounded below 4x for every episode.
                let same_start = shared == observed_actions && shared == case.depth;
                debug_assert!(shared >= 1);
                (
                    shared,
                    2.0 - 1.0 / (shared + usize::from(same_start)) as f64,
                )
            }
            _ => (observed_actions, 1.0),
        }
    }

    fn influences(
        &self,
        position: usize,
        observed_actions: usize,
        observed: &Observations,
    ) -> Option<Vec<WorkflowInfluence<'_>>> {
        let state = &self.states[position];
        let fit = state.projection.as_ref()?;
        let cases = &state.prefix.cases;
        let mut input = state.features.similarities(observed);
        if !input.iter().any(|&s| s > 0.0) {
            return None;
        }
        for (case, score) in cases.iter().zip(&mut input) {
            let (_, alignment) = self.alignment(case, observed_actions, observed);
            *score =
                projection::overlap(*score, alignment, case.immediate && observed.after_action);
        }
        let coefficients = fit.coefficients(&state.features, &input);
        Some(
            cases
                .iter()
                .zip(input)
                .zip(coefficients)
                .map(|((case, overlap), coefficient)| {
                    let history = &self.episodes[case.episode];
                    WorkflowInfluence {
                        prior: &history[..case.offset],
                        next: history.get(case.offset),
                        overlap,
                        coefficient,
                    }
                })
                .collect(),
        )
    }

    fn comparison(
        &self,
        position: usize,
        observed_actions: usize,
        observed: &Observations,
    ) -> Option<WorkflowComparison<'_>> {
        let state = &self.states[position];
        let prefix = &state.prefix;
        let matched_actions = if self.endings.is_some() {
            observed_actions.min(1)
        } else {
            observed_actions
        };
        let scores = state.features.similarities(observed);
        let counts_only = !scores.iter().any(|&s| s > 0.0);
        let mut branches: Vec<_> = prefix
            .groups
            .iter()
            .map(|&(first, count)| {
                let case = &prefix.cases[first];
                WorkflowBranch {
                    action: self.episodes[case.episode][case.offset]
                        .memory
                        .content
                        .as_str(),
                    weight: 0.0,
                    projection: None,
                    ranking_score: 0.0,
                    witnesses: Vec::with_capacity(count),
                }
            })
            .collect();
        let mut unfinished = Vec::new();
        let mut unfinished_weight = 0.0;
        let mut total = 0.0;
        let mut input = state
            .projection
            .as_ref()
            .filter(|_| !counts_only)
            .map(|_| Vec::with_capacity(scores.len()));
        for (case, score) in prefix.cases.iter().zip(scores) {
            let history = &self.episodes[case.episode];
            let similarity = score.clamp(0.0, 1.0);
            let (shared_actions, alignment) = self.alignment(case, observed_actions, observed);
            if let Some(input) = &mut input {
                input.push(projection::overlap(
                    score,
                    alignment,
                    case.immediate && observed.after_action,
                ));
            }
            let weight = if counts_only {
                1.0
            } else {
                similarity.powi(4) * alignment.powi(2)
            };
            total += weight;
            let Some(group) = case.branch else {
                unfinished.push(history.as_slice());
                unfinished_weight += weight;
                continue;
            };
            let next = &history[case.offset];
            let branch = &mut branches[group];
            branch.weight += weight;
            let witness = WorkflowWitness {
                prior: &history[..case.offset],
                next,
                similarity,
                recorded_actions: case.depth,
                shared_actions,
                weight,
            };
            let first = branch.witnesses.first().is_some_and(|old| {
                weight > old.weight
                    || (weight == old.weight && next.memory.key < old.next.memory.key)
            });
            branch.witnesses.push(witness);
            if first {
                let last = branch.witnesses.len() - 1;
                branch.witnesses.swap(0, last);
            }
        }
        for branch in &mut branches {
            branch.weight /= total;
            branch.ranking_score = branch.weight;
            for witness in &mut branch.witnesses {
                witness.weight /= total;
            }
        }
        let mut unfinished_projection = None;
        if let (Some(fit), Some(input)) = (&state.projection, input) {
            let mut sums = fit.sums(&state.features, prefix, &input);
            unfinished_projection = sums.pop();
            // Keep raw support separately. Combine one part direct share
            // with two parts positive projected support relative to the
            // strongest supported action. No direct match means no boost.
            let peak = branches
                .iter()
                .zip(&sums)
                .filter(|(b, _)| b.weight > 0.0)
                .map(|(_, &s)| s)
                .fold(0.0_f64, f64::max);
            for (branch, value) in branches.iter_mut().zip(sums) {
                branch.projection = Some(value);
                if peak > 1e-9 && branch.weight > 0.0 {
                    branch.ranking_score = (branch.weight + 2.0 * value.max(0.0) / peak) / 3.0;
                }
            }
        }
        branches.sort_unstable_by(|a, b| {
            b.ranking_score
                .total_cmp(&a.ranking_score)
                .then(a.action.cmp(b.action))
        });
        Some(WorkflowComparison {
            config: self.config,
            observed_actions,
            matched_actions,
            episodes: prefix.cases.len(),
            branches,
            unfinished,
            unfinished_weight: unfinished_weight / total,
            unfinished_projection,
            counts_only,
        })
    }
}
