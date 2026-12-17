//! Compare the evidence after a familiar cue with the evidence after a
//! repeated sequence. This never selects a unique source episode or turns a
//! historical continuation into an observation, a recall hit or a use event.
use super::{
    fields, parse_store_time, read_memory, visibility_rank, EncounterMemory, SqliteStore,
    VIS_RANK_SQL,
};
use chrono::{DateTime, Utc};
use rusqlite::params;
use spectral_core::visibility::Visibility;
use std::collections::{BTreeMap, HashMap};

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

/// An immutable snapshot of visible prior episodes at one clearance and
/// clock. Rebuild after changes or when changing session or clearance.
#[derive(Default)]
pub struct EpisodeIndex {
    episodes: Vec<Vec<EncounterMemory>>,
    endings: HashMap<String, Vec<Position>>,
}

impl EpisodeIndex {
    fn add(&mut self, events: Vec<EncounterMemory>) {
        let episode = self.episodes.len();
        for (end, event) in events.iter().enumerate() {
            self.endings
                .entry(event.content.clone())
                .or_default()
                .push(Position { episode, end });
        }
        self.episodes.push(events);
    }

    /// Compare one to sixteen independent cues in chronological order.
    /// Empty cues, invalid windows and unseen final cues return None.
    /// Exact bytes only. A shorter suffix is always named by matched_steps.
    pub fn compare(&self, observations: &[&str]) -> Option<EpisodeComparison<'_>> {
        if !(1..=16).contains(&observations.len())
            || observations.iter().any(|s| s.trim().is_empty())
        {
            return None;
        }
        let positions = self.endings.get(*observations.last()?)?;
        // Keep the two longest alignments from *different* episodes. In
        // particular, two occurrences in a single loop cannot set the depth.
        let mut longest = 0;
        let mut second = 0;
        let mut lengths = Vec::with_capacity(positions.len());
        let mut best = 0;
        for (i, &pos) in positions.iter().enumerate() {
            let history = &self.episodes[pos.episode][..=pos.end];
            let len = history
                .iter()
                .rev()
                .zip(observations.iter().rev())
                .take_while(|(record, cue)| record.content == **cue)
                .count();
            lengths.push(len);
            best = best.max(len);
            if positions.get(i + 1).map(|p| p.episode) != Some(pos.episode) {
                second = second.max(best.min(longest));
                longest = longest.max(best);
                best = 0;
            }
        }
        Some(EpisodeComparison {
            cue: self.count(positions, &lengths, 1),
            sequence: (second >= 2).then(|| self.count(positions, &lengths, second)),
        })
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
        self.episode_snapshot(visibility, before, active_session, None)
    }

    /// One comparison can only draw witnesses from episodes containing its
    /// final cue. Keep those episodes in full, including later records that
    /// could disqualify a vote, contradict it or show an unfinished run.
    pub fn episodes_for_cue(
        &self,
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
        cue: &str,
    ) -> anyhow::Result<EpisodeIndex> {
        self.episode_snapshot(visibility, before, active_session, Some(cue))
    }

    fn episode_snapshot(
        &self,
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
        cue: Option<&str>,
    ) -> anyhow::Result<EpisodeIndex> {
        let conn = self.read_conn();
        let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let fields = fields(self.observation_time());
        // Seek with the same version index as sequence_evidence. NULL
        // identifies pre-hash rows. A candidate still needs an exact byte
        // match, and the outer read must retain its complete visible episode.
        let filter = if cue.is_some() {
            format!(
                "AND m.episode_id IN (SELECT m.episode_id FROM memories m
                     WHERE (m.content_hash = ?4 OR m.content_hash IS NULL)
                       AND m.content = ?3 COLLATE BINARY AND {VIS_RANK_SQL} >= ?1)"
            )
        } else {
            String::new()
        };
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {fields}, m.episode_id, (?2 IS NOT NULL AND EXISTS (
               SELECT 1 FROM memory_sessions ms WHERE ms.memory_id=m.id AND ms.session_id=?2))
             FROM memories m WHERE {VIS_RANK_SQL} >= ?1 AND m.episode_id IS NOT NULL
             AND trim(m.episode_id) <> '' {filter} ORDER BY m.episode_id"
        ))?;
        let rank = visibility_rank(visibility);
        let mut rows = if let Some(cue) = cue {
            let hash = blake3::hash(cue.as_bytes()).to_hex();
            stmt.query(params![rank, active_session, cue, hash.as_str()])?
        } else {
            stmt.query(params![rank, active_session])?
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
            if !eligible || row.get::<_, bool>(7)? {
                eligible = false;
                continue;
            }
            let memory = read_memory(row)?;
            match memory.created_at.as_deref().and_then(parse_store_time) {
                Some(time) if time < before => events.push((time, memory)),
                _ => eligible = false,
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
