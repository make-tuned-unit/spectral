//! Compare the evidence after a familiar cue with the evidence after a
//! repeated sequence. This never selects a unique source episode or turns a
//! historical continuation into an observation, a recall hit or a use event.
use super::template::{normalize_template, template_only, NormalizedObservation, StepVariation};
use super::{
    connection_cutoff, fields, prior_window, read_memory, utc_sql, visibility_rank,
    EncounterMemory, SqliteStore, VIS_RANK_SQL,
};
use chrono::{DateTime, Utc};
use rusqlite::params;
use spectral_core::visibility::Visibility;
use std::collections::BTreeMap;
use std::sync::OnceLock;

mod postings;
use postings::{FragmentWords, Literals, Patterns};

mod routine;
pub use routine::RoutineHistory;

mod replay;
pub use replay::{
    EpisodeReplay, FragmentEnding, FragmentLocation, FragmentPath, FragmentReplay, ParameterRule,
    PatternEnding, PatternFragmentReplay, PatternPath, PatternReplay, ReplayCheck, ReplayChoice,
    ReplayEnding, ReplayEpisode, ReplayLocation, ReplayOutcome, ReplayPath,
};

/// A concrete occurrence and its immediate visible successor in one episode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContinuationWitness<'a> {
    pub matched: &'a [EncounterMemory],
    pub next: &'a EncounterMemory,
}

/// Every supporting episode contributes one witness, even when it loops.
/// Each witness has byte-identical successor content.
#[derive(Debug, PartialEq, Eq)]
pub struct Continuation<'a> {
    pub content: &'a str,
    pub witnesses: Vec<ContinuationWitness<'a>>,
}

/// What a newly observed follow-up meant in this particular history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowUpBasis {
    /// The follow-up has a strict majority across the matching episodes.
    Majority,
    /// Another continuation has a majority, but this one also has a vote.
    Exception,
    /// At least one episode voted for this follow-up. There is no majority.
    NoMajority,
    /// This was recorded only inside contradictory or unfinished episodes.
    UnresolvedOnly,
}

/// Evidence for a specific observed next step, including non-voting episodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FollowUp<'a> {
    pub basis: FollowUpBasis,
    pub seen_in: usize,
    pub votes: usize,
    /// Prefer a supporting episode when one exists.
    pub witness: ContinuationWitness<'a>,
}

#[derive(Debug, PartialEq, Eq)]
struct Sighting<'a> {
    count: usize,
    witness: ContinuationWitness<'a>,
}

/// The complete denominator, including episodes with no usable vote.
/// All evidence borrows the snapshot, never an agent's current observations.
#[derive(Debug, PartialEq, Eq)]
pub struct Continuations<'a> {
    /// Number of trailing observations used, including the final cue.
    pub matched_steps: usize,
    /// Most supporting episodes first. Byte order resolves display ties only.
    pub branches: Vec<Continuation<'a>>,
    /// Two contradictory occurrences from each internally divided episode.
    pub conflicts: Vec<[ContinuationWitness<'a>; 2]>,
    /// An occurrence at the visible end leaves this episode unresolved.
    pub unfinished: Vec<&'a [EncounterMemory]>,
    sightings: BTreeMap<&'a str, Sighting<'a>>,
}

impl<'a> Continuations<'a> {
    /// Check a separately observed next step without using it to choose
    /// a history. None means no visible record here, never global novelty.
    pub fn check_follow_up(&self, actual: &str) -> Option<FollowUp<'a>> {
        let sighting = self.sightings.get(actual)?;
        let branch = self.branches.iter().find(|b| b.content == actual);
        let basis = match (branch, self.majority()) {
            (None, _) => FollowUpBasis::UnresolvedOnly,
            (_, Some(winner)) if winner.content == actual => FollowUpBasis::Majority,
            (_, Some(_)) => FollowUpBasis::Exception,
            (_, None) => FollowUpBasis::NoMajority,
        };
        Some(FollowUp {
            basis,
            seen_in: sighting.count,
            votes: branch.map_or(0, |b| b.witnesses.len()),
            witness: branch.map_or(sighting.witness, |b| b.witnesses[0]),
        })
    }

    /// All distinct immediate successors, including those with zero votes.
    pub fn recorded_follow_ups(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.sightings.keys().copied()
    }

    pub fn episodes(&self) -> usize {
        self.branches
            .iter()
            .map(|b| b.witnesses.len())
            .sum::<usize>()
            + self.conflicts.len()
            + self.unfinished.len()
    }

    /// Requires at least two supporting episodes and a strict majority of
    /// *all* matching episodes. A majority is historical evidence only.
    pub fn majority(&self) -> Option<&Continuation<'a>> {
        let first = self.branches.first()?;
        let count = first.witnesses.len();
        (count >= 2 && count > self.episodes() / 2).then_some(first)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct EpisodeComparison<'a> {
    /// Every eligible episode with the final cue.
    pub cue: Continuations<'a>,
    /// Longest exact suffix of length >= 2 shared by >= 2 episodes.
    /// Chosen without inspecting the outcome. A split stays a split.
    pub sequence: Option<Continuations<'a>>,
}

#[derive(Clone, Copy)]
struct Position {
    episode: usize,
    end: usize,
}

/// One historical witness aligned by structural template (which includes exact
/// byte matches, flagged by `exact`). Every parameter that differed between the
/// live observations and the historical record is listed in `variations`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatternWitness<'a> {
    pub matched: &'a [EncounterMemory],
    pub next: &'a EncounterMemory,
    /// True iff every matched step was byte-identical to the live observation.
    pub exact: bool,
    /// Parameter diffs for every non-exact matched step.
    pub variations: Vec<StepVariation>,
}

/// Every supporting episode contributes one witness, grouped by normalized
/// successor template so e.g. `"Cleared lock on prod-3"` and `"Cleared lock on
/// prod-7"` aggregate while keeping every original record inspectable.
#[derive(Debug, PartialEq, Eq)]
pub struct PatternContinuation<'a> {
    pub template: String,
    pub sample_content: &'a str,
    pub witnesses: Vec<PatternWitness<'a>>,
    pub exact_votes: usize,
}

/// Evidence for a specific observed next step matched by structural template.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatternFollowUp<'a> {
    pub basis: FollowUpBasis,
    pub seen_in: usize,
    pub votes: usize,
    pub witness: PatternWitness<'a>,
}

#[derive(Debug, PartialEq, Eq)]
struct PatternSighting<'a> {
    count: usize,
    witness: PatternWitness<'a>,
}

/// Complete denominator for template-aligned episodes, keeping conflicts and
/// unfinished runs in the denominator identically to [Continuations].
#[derive(Debug, PartialEq, Eq)]
pub struct PatternContinuations<'a> {
    pub matched_steps: usize,
    pub branches: Vec<PatternContinuation<'a>>,
    pub conflicts: Vec<[PatternWitness<'a>; 2]>,
    pub unfinished: Vec<(&'a [EncounterMemory], Vec<StepVariation>)>,
    sightings: BTreeMap<String, PatternSighting<'a>>,
}

impl<'a> PatternContinuations<'a> {
    pub fn check_follow_up(&self, actual: &str) -> Option<PatternFollowUp<'a>> {
        let tmpl = template_only(actual);
        let sighting = self.sightings.get(&tmpl)?;
        let branch = self.branches.iter().find(|b| b.template == tmpl);
        let basis = match (branch, self.majority()) {
            (None, _) => FollowUpBasis::UnresolvedOnly,
            (_, Some(winner)) if winner.template == tmpl => FollowUpBasis::Majority,
            (_, Some(_)) => FollowUpBasis::Exception,
            (_, None) => FollowUpBasis::NoMajority,
        };
        Some(PatternFollowUp {
            basis,
            seen_in: sighting.count,
            votes: branch.map_or(0, |b| b.witnesses.len()),
            witness: branch
                .map(|b| b.witnesses[0].clone())
                .unwrap_or_else(|| sighting.witness.clone()),
        })
    }

    pub fn episodes(&self) -> usize {
        self.branches
            .iter()
            .map(|b| b.witnesses.len())
            .sum::<usize>()
            + self.conflicts.len()
            + self.unfinished.len()
    }

    pub fn majority(&self) -> Option<&PatternContinuation<'a>> {
        let first = self.branches.first()?;
        let count = first.witnesses.len();
        (count >= 2 && count > self.episodes() / 2).then_some(first)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct PatternEpisodeComparison<'a> {
    pub cue: PatternContinuations<'a>,
    pub sequence: Option<PatternContinuations<'a>>,
}

/// One verified visible step of a prior episode, used to build a scoped
/// routine tracker without exposing raw episode or session IDs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineEpisodeStep {
    pub memory: EncounterMemory,
    pub wing: String,
    pub at: DateTime<Utc>,
}

/// An immutable snapshot of visible prior episodes at one clearance and
/// clock. Rebuild after changes or when changing session or clearance.
#[derive(Default)]
pub struct EpisodeIndex {
    episodes: Vec<Vec<EncounterMemory>>,
    literals: Literals,
    patterns: OnceLock<Patterns>,
    fragments: OnceLock<FragmentWords>,
}

impl EpisodeIndex {
    fn add(&mut self, events: Vec<EncounterMemory>) {
        self.patterns.take();
        self.fragments.take();
        self.episodes.push(events);
        self.literals.append(&self.episodes);
    }

    /// Compare one to sixteen independent cues in chronological order.
    /// Empty cues, invalid windows and unseen final cues return None.
    /// Exact bytes only. A shorter suffix is always named by matched_steps.
    pub fn compare(&self, observations: &[&str]) -> Option<EpisodeComparison<'_>> {
        if !(1..=16).contains(&observations.len())
            || observations.iter().any(|s| s.trim_start().is_empty())
        {
            return None;
        }
        let mut ids = [None; 16];
        for (i, &cue) in observations.iter().enumerate().rev() {
            ids[i] = self.literals.id(&self.episodes, cue);
            if ids[i].is_none() {
                // An unknown cue breaks every suffix extending through it.
                break;
            }
        }
        let ids = &ids[..observations.len()];
        let positions = self.literals.positions(ids[ids.len() - 1]?);
        let (lengths, second) = self.suffixes(positions, ids, |id| id);
        Some(EpisodeComparison {
            cue: self.count(positions, &lengths, 1),
            sequence: (second >= 2).then(|| self.count(positions, &lengths, second)),
        })
    }

    // Keep the two longest alignments from *different* episodes. In
    // particular, two occurrences in a single loop cannot set the depth.
    // Literal and structural comparisons use exactly the same voting rule.
    fn suffixes(
        &self,
        positions: &[Position],
        cues: &[Option<usize>],
        symbol: impl Fn(usize) -> usize,
    ) -> (Vec<usize>, usize) {
        let mut longest = 0;
        let mut second = 0;
        let mut lengths = Vec::with_capacity(positions.len());
        let mut best = 0;
        for (i, &pos) in positions.iter().enumerate() {
            // The final cue is already proven by its posting.
            let prior = &self.literals.row(pos.episode)[..pos.end];
            let len = 1 + prior
                .iter()
                .rev()
                .zip(cues[..cues.len() - 1].iter().rev())
                .take_while(|&(&literal, &target)| Some(symbol(literal)) == target)
                .count();
            lengths.push(len);
            best = best.max(len);
            if positions.get(i + 1).map(|p| p.episode) != Some(pos.episode) {
                second = second.max(best.min(longest));
                longest = longest.max(best);
                best = 0;
            }
        }
        (lengths, second)
    }

    fn count(&self, positions: &[Position], lengths: &[usize], depth: usize) -> Continuations<'_> {
        let mut votes: BTreeMap<&str, Vec<ContinuationWitness<'_>>> = BTreeMap::new();
        let mut conflicts = Vec::new();
        let mut sightings = BTreeMap::<&str, Sighting<'_>>::new();
        // An episode can prove several outcomes happened, but it gets at
        // most one vote. Retain even a third or later contradictory outcome.
        let mut seen = std::collections::HashSet::new();
        let mut unfinished = Vec::new();
        let mut i = 0;
        while i < positions.len() {
            let episode = positions[i].episode;
            let history = &self.episodes[episode];
            seen.clear();
            let mut first: Option<ContinuationWitness<'_>> = None;
            let mut split = None;
            let mut tail = None;
            while i < positions.len() && positions[i].episode == episode {
                let end = positions[i].end + 1;
                let matches = lengths[i] >= depth;
                i += 1;
                if !matches {
                    continue;
                }
                let matched = &history[end - depth..end];
                let Some(next) = history.get(end) else {
                    tail = Some(matched);
                    continue;
                };
                let witness = ContinuationWitness { matched, next };
                if seen.insert(next.content.as_str()) {
                    sightings
                        .entry(&next.content)
                        .or_insert(Sighting { count: 0, witness })
                        .count += 1;
                }
                match first {
                    Some(prior) if prior.next.content != next.content => {
                        split.get_or_insert([prior, witness]);
                    }
                    None => first = Some(witness),
                    _ => {}
                }
            }
            if let Some(pair) = split {
                conflicts.push(pair);
            } else if let Some(matched) = tail {
                unfinished.push(matched);
            } else if let Some(witness) = first {
                votes
                    .entry(&witness.next.content)
                    .or_default()
                    .push(witness);
            }
        }
        let mut branches: Vec<_> = votes
            .into_iter()
            .map(|(content, witnesses)| Continuation { content, witnesses })
            .collect();
        branches.sort_by_key(|b| std::cmp::Reverse(b.witnesses.len()));
        Continuations {
            matched_steps: depth,
            branches,
            conflicts,
            unfinished,
            sightings,
        }
    }

    /// Compare one to sixteen independent cues by normalized structural
    /// template so recurring operational sequences with varying row numbers,
    /// host indices, timestamps or IDs align while keeping every concrete
    /// parameter diff visible. Reversed polarity and role swaps stay distinct
    /// because wording, negations and order are preserved in the template.
    pub fn compare_patterns(&self, observations: &[&str]) -> Option<PatternEpisodeComparison<'_>> {
        if !(1..=16).contains(&observations.len())
            || observations.iter().any(|s| s.trim_start().is_empty())
        {
            return None;
        }
        let observed: Vec<_> = observations
            .iter()
            .map(|&s| (s, normalize_template(s)))
            .collect();
        if observed.iter().any(|(_, t)| t.template.is_empty()) {
            return None;
        }
        let patterns = self
            .patterns
            .get_or_init(|| Patterns::build(&self.literals, &self.episodes));
        let mut ids = [None; 16];
        for (i, (_, cue)) in observed.iter().enumerate().rev() {
            ids[i] = patterns.id(&cue.template);
            if ids[i].is_none() {
                break;
            }
        }
        let ids = &ids[..observed.len()];
        let positions = patterns.positions(ids[ids.len() - 1]?);
        let (lengths, second) = self.suffixes(positions, ids, |id| patterns.pattern(id));
        Some(PatternEpisodeComparison {
            cue: self.count_patterns(patterns, &observed, positions, &lengths, 1),
            sequence: (second >= 2)
                .then(|| self.count_patterns(patterns, &observed, positions, &lengths, second)),
        })
    }

    fn count_patterns(
        &self,
        patterns: &Patterns,
        observations: &[(&str, NormalizedObservation)],
        positions: &[Position],
        lengths: &[usize],
        depth: usize,
    ) -> PatternContinuations<'_> {
        let obs_tail = &observations[observations.len() - depth..];
        let mut votes: BTreeMap<&str, Vec<PatternWitness<'_>>> = BTreeMap::new();
        let mut conflicts = Vec::new();
        let mut sightings = BTreeMap::<&str, PatternSighting<'_>>::new();
        let mut seen = std::collections::HashSet::new();
        let mut unfinished = Vec::new();
        let mut i = 0;
        while i < positions.len() {
            let episode = positions[i].episode;
            let history = &self.episodes[episode];
            let literals = self.literals.row(episode);
            seen.clear();
            let mut first: Option<(&str, PatternWitness<'_>)> = None;
            let mut split = None;
            let mut tail = None;
            while i < positions.len() && positions[i].episode == episode {
                let end = positions[i].end + 1;
                let matches = lengths[i] >= depth;
                i += 1;
                if !matches {
                    continue;
                }
                let matched = &history[end - depth..end];
                let (exact, variations) = Self::step_variations(obs_tail, matched);
                let Some(next) = history.get(end) else {
                    tail = Some((matched, variations));
                    continue;
                };
                let next_tmpl = patterns.name(literals[end]);
                let witness = PatternWitness {
                    matched,
                    next,
                    exact,
                    variations,
                };
                if seen.insert(next_tmpl) {
                    sightings
                        .entry(next_tmpl)
                        .or_insert_with(|| PatternSighting {
                            count: 0,
                            witness: witness.clone(),
                        })
                        .count += 1;
                }
                match &first {
                    Some((prior_tmpl, prior_w)) if *prior_tmpl != next_tmpl => {
                        split.get_or_insert_with(|| [prior_w.clone(), witness]);
                    }
                    None => first = Some((next_tmpl, witness)),
                    _ => {}
                }
            }
            if let Some(pair) = split {
                conflicts.push(pair);
            } else if let Some(entry) = tail {
                unfinished.push(entry);
            } else if let Some((tmpl, witness)) = first {
                votes.entry(tmpl).or_default().push(witness);
            }
        }
        let mut branches: Vec<_> = votes
            .into_iter()
            .map(|(template, witnesses)| {
                let exact_votes = witnesses.iter().filter(|w| w.exact).count();
                let sample_content = witnesses[0].next.content.as_str();
                PatternContinuation {
                    template: template.to_owned(),
                    sample_content,
                    witnesses,
                    exact_votes,
                }
            })
            .collect();
        branches.sort_by_key(|b| std::cmp::Reverse(b.witnesses.len()));
        PatternContinuations {
            matched_steps: depth,
            branches,
            conflicts,
            unfinished,
            sightings: sightings
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v))
                .collect(),
        }
    }

    fn step_variations(
        obs_tail: &[(&str, NormalizedObservation)],
        matched: &[EncounterMemory],
    ) -> (bool, Vec<StepVariation>) {
        let mut exact = true;
        let mut variations = Vec::new();
        for (step, ((obs, normalized), mem)) in obs_tail.iter().zip(matched).enumerate() {
            if *obs != mem.content {
                exact = false;
                variations.push(StepVariation {
                    step,
                    parameter_diffs: normalized.diffs_from(&mem.content),
                });
            }
        }
        (exact, variations)
    }
}

impl SqliteStore {
    /// Load every eligible visible episode with its step wings and timestamps
    /// in one snapshot, applying the same strict visibility, clock, live-session
    /// and non-tied-timestamp rules as [Self::episode_index].
    pub fn eligible_routine_episodes(
        &self,
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
    ) -> anyhow::Result<Vec<Vec<RoutineEpisodeStep>>> {
        self.ordered_episodes(visibility, before, active_session, 2, |_| {}, None)
    }

    pub(super) fn ordered_episodes(
        &self,
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
        minimum: usize,
        mut inspected: impl FnMut(super::PriorWindow),
        mut coverage: Option<&mut routine::PrefixCoverage>,
    ) -> anyhow::Result<Vec<Vec<RoutineEpisodeStep>>> {
        let conn = self.read_conn();
        let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let fields = fields(self.observation_time());
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {fields}, m.episode_id, COALESCE(m.wing, 'general'),
                    (?2 IS NOT NULL AND EXISTS (
                        SELECT 1 FROM memory_sessions ms
                        WHERE ms.memory_id=m.id AND ms.session_id=?2)),
                    COALESCE(m.valid_from,m.created_at), m.valid_to
             FROM memories m
             WHERE {VIS_RANK_SQL} >= ?1
               AND m.episode_id IS NOT NULL AND trim(m.episode_id) <> ''
             ORDER BY m.episode_id"
        ))?;
        let rank = visibility_rank(visibility);
        let mut rows = stmt.query(params![rank, active_session])?;
        let mut episodes = Vec::new();
        let mut current = String::new();
        let mut events: Vec<RoutineEpisodeStep> = Vec::new();
        let mut eligible = false;
        let flush = |events: &mut Vec<RoutineEpisodeStep>,
                     episodes: &mut Vec<Vec<RoutineEpisodeStep>>,
                     coverage: Option<&mut routine::PrefixCoverage>| {
            if let (Some(coverage), [only]) = (coverage, events.as_slice()) {
                coverage.singleton(&only.memory.content);
            }
            events.sort_unstable_by_key(|s| s.at);
            if events.len() >= minimum && !events.windows(2).any(|w| w[0].at == w[1].at) {
                episodes.push(std::mem::take(events));
            } else {
                events.clear();
            }
        };
        while let Some(row) = rows.next()? {
            let ep = row.get_ref(6)?.as_str()?;
            if ep != current {
                if eligible {
                    flush(&mut events, &mut episodes, coverage.as_deref_mut());
                } else {
                    events.clear();
                }
                current = ep.to_owned();
                eligible = Some(ep) != active_session;
            }
            if !eligible {
                continue;
            }
            if row.get::<_, bool>(8)? {
                // A turn can skip a future member before checking its session.
                if let Some(c) = coverage.as_deref_mut() {
                    c.partial = true;
                }
                eligible = false;
                continue;
            }
            let window = prior_window(row, 3, 9)?;
            if let Some(window) = window {
                inspected(window);
            }
            if let Some(window) = window.filter(|w| w.contains(before)) {
                events.push(RoutineEpisodeStep {
                    memory: read_memory(row)?,
                    wing: row.get(7)?,
                    at: window.observed,
                });
            } else {
                // The tracker discards this entire episode. A turn can still
                // see its prefix, including when the first row is future.
                if let Some(c) = coverage.as_deref_mut() {
                    c.partial = true;
                }
                eligible = false;
            }
        }
        if eligible {
            flush(&mut events, &mut episodes, coverage);
        }
        Ok(episodes)
    }

    /// Return verified visible prior memories strictly earlier than `before`
    /// and outside `active_session`, ordered most-recent first (bounded by
    /// `limit`), for read-only cross-domain structural analogy matching.
    pub fn visible_prior_memories(
        &self,
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<EncounterMemory>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.read_conn();
        let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let at = self.observation_time();
        let cols = fields(at);
        let obs_sql = utc_sql(at);
        let since = utc_sql("COALESCE(m.valid_from,m.created_at)");
        let until = utc_sql("m.valid_to");
        let cutoff = connection_cutoff(before);
        let rank = visibility_rank(visibility);
        let active = active_session.filter(|s| !s.trim().is_empty());
        let mut stmt = conn.prepare(&format!(
            "SELECT {cols}
             FROM memories m
             WHERE {VIS_RANK_SQL} >= ?1
               AND {obs_sql} < ?2
               AND {since} <= ?2 AND ?2 < {until}
               AND (?3 IS NULL OR m.episode_id IS NOT ?3)
               AND (?3 IS NULL OR NOT EXISTS (
                   SELECT 1 FROM memory_sessions ms
                   WHERE ms.memory_id = m.id AND ms.session_id = ?3
               ))
             ORDER BY {obs_sql} DESC, m.id DESC
             LIMIT ?4"
        ))?;
        let mut rows = stmt.query(params![rank, cutoff, active, limit as i64])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(read_memory(row)?);
        }
        Ok(out)
    }

    /// Read all visible memories belonging to a specific `episode_id` valid at
    /// `before`, in chronological order (used by deterministic episode
    /// consolidation).
    pub fn visible_episode_memories(
        &self,
        episode_id: &str,
        visibility: Visibility,
        before: DateTime<Utc>,
    ) -> anyhow::Result<Vec<EncounterMemory>> {
        if episode_id.trim().is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.read_conn();
        let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let at = self.observation_time();
        let cols = fields(at);
        let obs_sql = utc_sql(at);
        let since = utc_sql("COALESCE(m.valid_from,m.created_at)");
        let until = utc_sql("m.valid_to");
        let cutoff = connection_cutoff(before);
        let rank = visibility_rank(visibility);
        let mut stmt = conn.prepare(&format!(
            "SELECT {cols}
             FROM memories m
             WHERE m.episode_id = ?1
               AND {VIS_RANK_SQL} >= ?2
               AND {obs_sql} <= ?3
               AND {since} <= ?3 AND ?3 < {until}
             ORDER BY {obs_sql} ASC, m.id ASC"
        ))?;
        let mut rows = stmt.query(params![episode_id, rank, cutoff])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(read_memory(row)?);
        }
        Ok(out)
    }
}

enum EpisodeSelection<'a> {
    All,
    Exact(&'a str),
    PatternKeys(&'a str),
}

impl SqliteStore {
    /// Read all visible records in one SQL snapshot. Discard an entire
    /// visible episode on uncertain order, a live session, or future events.
    /// Neither raw episode IDs nor session IDs leave this method.
    pub fn episode_index(
        &self,
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
    ) -> anyhow::Result<EpisodeIndex> {
        let reader = self.read_conn();
        let conn = reader.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        self.episode_snapshot(
            &conn,
            visibility,
            before,
            active_session,
            EpisodeSelection::All,
            false,
        )
    }

    /// One comparison can only draw witnesses from episodes containing its
    /// final cue. Inspection requires complete visible episodes.
    pub fn episodes_for_cue(
        &self,
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
        cue: &str,
    ) -> anyhow::Result<EpisodeIndex> {
        self.selected_episodes(visibility, before, active_session, cue, false, false)
    }

    /// Complete eligible episodes for one final structural cue. Supports
    /// both exact and pattern comparisons ending in this cue. Use
    /// [Self::episode_index] for comparisons with arbitrary endings.
    pub fn episodes_for_pattern(
        &self,
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
        cue: &str,
    ) -> anyhow::Result<EpisodeIndex> {
        self.selected_episodes(visibility, before, active_session, cue, true, false)
    }

    /// A live turn may see only the prefix that existed at its decision.
    pub fn episode_prefixes(
        &self,
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
        cue: &str,
        patterns: bool,
    ) -> anyhow::Result<EpisodeIndex> {
        self.selected_episodes(visibility, before, active_session, cue, patterns, true)
    }

    fn selected_episodes(
        &self,
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
        cue: &str,
        patterns: bool,
        prefixes: bool,
    ) -> anyhow::Result<EpisodeIndex> {
        if !patterns {
            let reader = self.read_conn();
            let conn = reader.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            return self.episode_snapshot(
                &conn,
                visibility,
                before,
                active_session,
                EpisodeSelection::Exact(cue),
                prefixes,
            );
        }
        let mut conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let tx = conn.transaction()?;
        // Pin the main snapshot before reading the connection-local revision.
        // External commits cannot split candidate selection from evidence.
        tx.prepare_cached("SELECT EXISTS(SELECT 1 FROM main.memories)")?
            .query_row([], |_| Ok(()))?;
        let Some(keys) = self.pattern_keys(&tx, visibility, cue)? else {
            return Ok(EpisodeIndex::default());
        };
        self.episode_snapshot(
            &tx,
            visibility,
            before,
            active_session,
            EpisodeSelection::PatternKeys(&keys),
            prefixes,
        )
    }

    fn episode_snapshot(
        &self,
        conn: &rusqlite::Connection,
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
        selection: EpisodeSelection<'_>,
        prefixes: bool,
    ) -> anyhow::Result<EpisodeIndex> {
        let fields = fields(self.observation_time());
        // Seek with the same version index as sequence_evidence. NULL
        // identifies pre-hash rows. A candidate still needs an exact byte
        // match, and the outer read must retain its complete visible episode.
        let filter = match selection {
            EpisodeSelection::All => String::new(),
            EpisodeSelection::Exact(_) => format!(
                "AND m.episode_id IN (SELECT m.episode_id FROM memories m
                     WHERE (m.content_hash = ?4 OR m.content_hash IS NULL)
                       AND m.content = ?3 COLLATE BINARY AND {VIS_RANK_SQL} >= ?1)"
            ),
            EpisodeSelection::PatternKeys(_) => format!(
                "AND m.episode_id IN (SELECT m.episode_id FROM memories m
                     WHERE m.key IN (SELECT value FROM json_each(?3)) AND {VIS_RANK_SQL} >= ?1)"
            ),
        };
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {fields}, m.episode_id, (?2 IS NOT NULL AND EXISTS (
               SELECT 1 FROM memory_sessions ms WHERE ms.memory_id=m.id AND ms.session_id=?2)),
               COALESCE(m.valid_from,m.created_at), m.valid_to, m.created_at
             FROM memories m WHERE {VIS_RANK_SQL} >= ?1 AND m.episode_id IS NOT NULL
             AND trim(m.episode_id) <> '' {filter} ORDER BY m.episode_id"
        ))?;
        let rank = visibility_rank(visibility);
        let mut rows = match selection {
            EpisodeSelection::All => stmt.query(params![rank, active_session])?,
            EpisodeSelection::Exact(cue) => {
                let hash = blake3::hash(cue.as_bytes()).to_hex();
                stmt.query(params![rank, active_session, cue, hash.as_str()])?
            }
            EpisodeSelection::PatternKeys(keys) => {
                stmt.query(params![rank, active_session, keys])?
            }
        };
        let mut index = EpisodeIndex::default();
        let mut current = String::new();
        let mut events = Vec::new();
        let mut eligible = false;
        while let Some(row) = rows.next()? {
            let ep = row.get_ref(6)?.as_str()?;
            if ep != current {
                if eligible {
                    index.accept(&mut events);
                }
                events.clear();
                current = ep.to_owned();
                eligible = Some(ep) != active_session;
            }
            let window = prior_window(row, 3, 8)?;
            // The standalone index explicitly requires closed episodes.
            // A turn may only inspect what had happened at its own clock.
            // Never bridge a gap left by a correction to an earlier step.
            if prefixes
                && window.is_some_and(|w| w.observed >= before)
                && row
                    .get_ref(10)?
                    .as_str_or_null()?
                    .and_then(super::parse_store_time)
                    .is_some_and(|created| created >= before)
            {
                continue;
            }
            if !eligible || row.get::<_, bool>(7)? {
                eligible = false;
                continue;
            }
            if let Some(window) = window.filter(|w| w.contains(before)) {
                events.push((window.observed, read_memory(row)?));
            } else {
                // Omitting an invalid middle step would create a transition
                // which no complete visible episode established.
                eligible = false;
            }
        }
        if eligible {
            index.accept(&mut events);
        }
        Ok(index)
    }
}

impl EpisodeIndex {
    fn accept(&mut self, events: &mut Vec<(DateTime<Utc>, EncounterMemory)>) {
        events.sort_unstable_by_key(|r| r.0);
        if !events.windows(2).any(|w| w[0].0 == w[1].0) {
            self.add(events.drain(..).map(|(_, memory)| memory).collect());
        }
    }
}
