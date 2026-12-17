//! Read-only access to encounter history. Only primary rows can prove
//! byte equality or establish the order of events within an episode.

mod continuations;
pub use continuations::{
    Continuation, ContinuationWitness, Continuations, EpisodeComparison, EpisodeIndex, FollowUp,
    FollowUpBasis,
};

mod outcomes;
pub use outcomes::{SituationKey, SituationOutcome, SituationVerdict, SituationWitnesses};

mod turn_sources;
pub use turn_sources::{
    DocumentSearch, RankedSources, ReviewReference, ReviewedSearch, SourceRank,
};
pub(crate) use turn_sources::{DocumentStamp, DocumentTimes};

mod dialogue;
pub use dialogue::DialogueTurn;

mod conversation;
pub use conversation::ConversationHits;
pub(crate) use conversation::{ConversationStamp, RowTimes};

use super::{parse_store_time, visibility_rank, SqliteStore, VIS_RANK_SQL};
use rusqlite::{params, OptionalExtension, Row};
use spectral_core::visibility::Visibility;
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};

/// Why this particular history was selected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchBasis {
    /// The bytes match. With multiple visible copies the most recent row
    /// is a history selection, not proof of a unique source.
    Exact { occurrences: usize },
    /// A fingerprint verdict identified this row. No exact copy was found.
    Fingerprint,
}

/// A visible memory without the episode id or summary. An automatically
/// generated episode id can itself contain another memory's private id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncounterMemory {
    pub id: String,
    pub key: String,
    pub content: String,
    /// Observation time of the current content. A key's original creation
    /// time remains available through the primary memory API.
    pub created_at: Option<String>,
    pub source: Option<String>,
    pub visibility: String,
}

/// An observation and the records that followed it in the same episode.
/// Temporal adjacency alone does not establish causality or success.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncounterHistory {
    pub basis: MatchBasis,
    pub prior: EncounterMemory,
    pub following: Vec<EncounterMemory>,
}

fn read_memory(row: &Row<'_>) -> rusqlite::Result<EncounterMemory> {
    Ok(EncounterMemory {
        id: row.get(0)?,
        key: row.get(1)?,
        content: row.get(2)?,
        created_at: row.get(3)?,
        source: row.get(4)?,
        visibility: row.get(5)?,
    })
}

fn fields(at: &str) -> String {
    format!("m.id, m.key, m.content, {at}, m.source, m.visibility")
}

fn stored_visibility(rank: i64) -> Visibility {
    match rank {
        3 => Visibility::Public,
        2 => Visibility::Org,
        1 => Visibility::Team,
        _ => Visibility::Private,
    }
}

impl SqliteStore {
    fn observation_time(&self) -> &'static str {
        if self.has_observed_at {
            "COALESCE(m.content_observed_at, m.created_at)"
        } else {
            "m.created_at"
        }
    }

    /// Connection-local writes and commits made by other handles. Always
    /// consult the same primary connection, never a rotating pool member.
    pub fn recognition_revision(&self) -> anyhow::Result<(u64, i64)> {
        Ok(self.recognition_read_state()?.0)
    }

    /// Return the content revision and a conservative local write counter
    /// under one lock. The latter also changes for session links and episode
    /// metadata. Pair it with the revision to cover commits on other handles.
    /// Never use the write counter as a count of committed records.
    pub fn recognition_read_state(&self) -> anyhow::Result<((u64, i64), u64)> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let external = conn
            .prepare_cached("PRAGMA data_version")?
            .query_row([], |r| r.get(0))?;
        let local = if conn.is_readonly(rusqlite::MAIN_DB)? {
            0
        } else {
            conn.prepare_cached("SELECT n FROM temp.recognition_changes")?
                .query_row([], |r| r.get(0))?
        };
        Ok(((local, external), conn.total_changes()))
    }

    /// Stream primary metadata for the visibility projections. No memory
    /// text crosses this boundary. Unknown labels always map to Private.
    pub fn visit_recognition_versions(
        &self,
        mut visit: impl FnMut(&str, Visibility, Option<&str>),
    ) -> anyhow::Result<()> {
        self.visit_observed_versions(|id, vis, hash, _| visit(id, vis, hash))
    }

    /// Include the observation time of the current version. A missing or
    /// malformed timestamp can never establish a prior at a supplied clock.
    pub fn visit_observed_versions(
        &self,
        mut visit: impl FnMut(&str, Visibility, Option<&str>, Option<chrono::DateTime<chrono::Utc>>),
    ) -> anyhow::Result<()> {
        let conn = self.read_conn();
        let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let observed = self.observation_time();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT m.id, {VIS_RANK_SQL}, m.content_hash, {observed} FROM memories m"
        ))?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            visit(
                r.get_ref(0)?.as_str()?,
                stored_visibility(r.get(1)?),
                r.get_ref(2)?.as_str_or_null()?,
                r.get_ref(3)?.as_str_or_null()?.and_then(parse_store_time),
            );
        }
        Ok(())
    }

    /// Validate that the latest local change at this revision was to the
    /// specified live ID and hash. Deletes and ID changes require a rebuild.
    pub fn changed_visibility(
        &self,
        revision: u64,
        id: &str,
        hash: &str,
    ) -> anyhow::Result<Option<Visibility>> {
        Ok(self
            .changed_observation(revision, id, hash)?
            .map(|(vis, _)| vis))
    }

    /// Read both attributes in the same revision check used for incremental
    /// recognition updates. An edit can keep an ID and replace its date.
    pub fn changed_observation(
        &self,
        revision: u64,
        id: &str,
        hash: &str,
    ) -> anyhow::Result<Option<(Visibility, Option<chrono::DateTime<chrono::Utc>>)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let observed = self.observation_time();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {VIS_RANK_SQL}, {observed} FROM temp.recognition_changes c
             JOIN memories m ON m.id = c.last_id
             WHERE c.n = ?1 AND m.id = ?2 AND m.content_hash = ?3"
        ))?;
        Ok(stmt
            .query_row(params![revision, id, hash], |r| {
                Ok((
                    stored_visibility(r.get(0)?),
                    r.get_ref(1)?.as_str_or_null()?.and_then(parse_store_time),
                ))
            })
            .optional()?)
    }

    /// Membership can come from either an explicit episode ID or a separate
    /// association. Both lookups have indexes. Never read memory text here.
    pub fn recognition_session_members(
        &self,
        session: &str,
    ) -> anyhow::Result<std::collections::HashSet<String>> {
        let reader = self.read_conn();
        let conn = reader.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let mut stmt = conn.prepare_cached(
            "SELECT id FROM memories WHERE episode_id = ?1
             UNION ALL SELECT memory_id FROM memory_sessions WHERE session_id = ?1",
        )?;
        let rows = stmt.query_map([session], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Project only primary ids and revisions. Apply the same fail-closed
    /// visibility predicate as recall before any recognition scoring.
    pub fn visible_memory_versions(
        &self,
        visibility: Visibility,
    ) -> anyhow::Result<HashMap<String, Option<String>>> {
        let conn = self.read_conn();
        let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT m.id, m.content_hash FROM memories m WHERE {VIS_RANK_SQL} >= ?1"
        ))?;
        let rows = stmt.query_map([visibility_rank(visibility)], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Resolve a byte match or a scoped fingerprint winner and read the
    /// continuation in one primary snapshot. Never fall back to a runner-up.
    pub fn encounter_history(
        &self,
        stimulus: &str,
        visibility: Visibility,
        recognized: Option<(&str, Option<&str>)>,
        limit: usize,
    ) -> anyhow::Result<Option<EncounterHistory>> {
        if stimulus.trim().is_empty() {
            return Ok(None);
        }
        let conn = self.read_conn();
        let mut conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let tx = conn.transaction()?;
        let rank = visibility_rank(visibility);
        let at = self.observation_time();
        let fields = fields(at);
        let hash = blake3::hash(stimulus.as_bytes()).to_hex().to_string();
        // Hash is an index hint only. Compare bytes, including for old rows
        // that predate the content_hash backfill. Count before limiting.
        // SQLite's julianday() rounds to milliseconds. Compare full timestamps
        // here so rapid events stay ordered. The lowest id breaks an exact tie.
        let mut latest = None;
        let mut occurrences = 0;
        {
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT m.id, {at} FROM memories m
                 WHERE (m.content_hash = ?1 OR m.content_hash IS NULL)
                 AND m.content = ?2 COLLATE BINARY AND {VIS_RANK_SQL} >= ?3"
            ))?;
            let mut rows = stmt.query(params![hash, stimulus, rank])?;
            while let Some(row) = rows.next()? {
                let at = row.get::<_, Option<String>>(1)?;
                let id: String = row.get(0)?;
                latest = latest.max(Some((
                    at.as_deref().and_then(parse_store_time),
                    Reverse(id),
                )));
                occurrences += 1;
            }
        }
        let (prior, episode, basis) = if let Some((_, Reverse(id))) = latest {
            tx.prepare_cached(&format!(
                "SELECT {fields}, m.episode_id FROM memories m WHERE m.id = ?1"
            ))?
            .query_row([id], |r| {
                Ok((
                    read_memory(r)?,
                    r.get(6)?,
                    MatchBasis::Exact { occurrences },
                ))
            })?
        } else if let Some((id, version)) = recognized {
            let matched = tx
                .prepare_cached(&format!(
                    "SELECT {fields}, m.episode_id FROM memories m
                 WHERE m.id = ?1 AND m.content_hash IS ?2 AND {VIS_RANK_SQL} >= ?3"
                ))?
                .query_row(params![id, version, rank], |r| {
                    Ok((
                        read_memory(r)?,
                        r.get::<_, Option<String>>(6)?,
                        MatchBasis::Fingerprint,
                    ))
                })
                .optional()?;
            let Some(found) = matched else {
                return Ok(None);
            };
            found
        } else {
            return Ok(None);
        };

        // Keep at most the requested number of visible follow-ups in memory.
        // Unknown timestamps cannot establish that an event came later.
        let mut following = BTreeMap::new();
        if let (Some(ep), Some(anchor)) = (
            episode.filter(|e| !e.is_empty() && limit > 0),
            prior.created_at.as_deref().and_then(parse_store_time),
        ) {
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT {fields} FROM memories m WHERE m.episode_id = ?1
                 AND {VIS_RANK_SQL} >= ?2"
            ))?;
            let mut rows = stmt.query(params![ep, rank])?;
            while let Some(row) = rows.next()? {
                let at = row.get::<_, Option<String>>(3)?;
                let Some(time) = at.as_deref().and_then(parse_store_time) else {
                    continue;
                };
                if time <= anchor {
                    continue;
                }
                let order = (time, row.get::<_, String>(0)?);
                if following.len() == limit {
                    if following
                        .last_key_value()
                        .is_some_and(|(last, _)| last <= &order)
                    {
                        continue;
                    }
                    following.pop_last();
                }
                following.insert(order, read_memory(row)?);
            }
        }
        Ok(Some(EncounterHistory {
            basis,
            prior,
            following: following.into_values().collect(),
        }))
    }
}

/// An unambiguous run of visible observations in one earlier episode.
/// The supporting records and later context are separate from recall hits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceMatch {
    pub matched: Vec<EncounterMemory>,
    pub following: Vec<EncounterMemory>,
    /// Zero-based position matched by case/whitespace variation, if any.
    pub variant: Option<usize>,
}

/// A single historical record between two observed cues. This record is
/// evidence about the past, never a claim about what happened this time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceCompletion {
    /// Byte-verified records in observation order, excluding the missing step.
    pub matched: Vec<EncounterMemory>,
    /// Insert `missing` before this zero-based observation to reconstruct the past.
    pub before_observation: usize,
    pub missing: EncounterMemory,
    pub following: Vec<EncounterMemory>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SequenceEvidence {
    Consecutive(SequenceMatch),
    Completion(SequenceCompletion),
}

fn same_words(a: &str, b: &str) -> bool {
    let mut a = a.split_whitespace();
    let mut b = b.split_whitespace();
    loop {
        match (a.next(), b.next()) {
            (None, None) => return true,
            (Some(left), Some(right)) if left.eq_ignore_ascii_case(right) => {}
            _ => return false,
        }
    }
}

/// The sequence scan holds only the information needed to eliminate windows.
/// Fetch the full records for plausible runs in the same read transaction.
struct Step {
    id: String,
    time: chrono::DateTime<chrono::Utc>,
    hash: Option<String>,
}

fn ordered(timeline: &[Step], start: usize, len: usize) -> bool {
    // A tie immediately outside the window also makes its boundary ambiguous.
    timeline[start.saturating_sub(1)..(start + len + 1).min(timeline.len())]
        .windows(2)
        .all(|p| p[0].time != p[1].time)
}

// A missing historical step changes the offset by exactly one. Intersect
// the prefix voting for offset 0 with the suffix voting for offset 1.
// Every surviving split still requires byte verification, including legacy
// rows where the hash is absent. Neither endpoint can be the gap.
fn possible_gaps<T: AsRef<str>>(window: &[Step], hashes: &[T]) -> std::ops::RangeInclusive<usize> {
    let agrees =
        |(step, hash): &(&Step, &T)| !step.hash.as_deref().is_some_and(|h| h != hash.as_ref());
    let n = hashes.len();
    let prefix = window.iter().zip(hashes).take_while(agrees).count();
    let suffix = window[1..]
        .iter()
        .zip(hashes)
        .rev()
        .take_while(agrees)
        .count();
    (n - suffix).max(1)..=prefix.min(n - 1)
}

impl SqliteStore {
    /// Match a short, ordered observation window. At most one step may differ
    /// in formatting, so any two complete exact probes cover all valid runs.
    /// Budget exhaustion or a second viable alignment always means abstain.
    pub fn recognize_sequence(
        &self,
        observations: &[&str],
        visibility: Visibility,
        before: chrono::DateTime<chrono::Utc>,
        active_session: Option<&str>,
        max_following: usize,
    ) -> anyhow::Result<Option<SequenceMatch>> {
        match self.sequence_evidence(
            observations,
            visibility,
            before,
            active_session,
            max_following,
            false,
        )? {
            Some(SequenceEvidence::Consecutive(run)) => Ok(Some(run)),
            _ => Ok(None),
        }
    }

    /// Prefer a unique consecutive match. Optionally try one internal omission
    /// in the same snapshot and search budget, only with exact observed bytes.
    pub fn sequence_evidence(
        &self,
        observations: &[&str],
        visibility: Visibility,
        before: chrono::DateTime<chrono::Utc>,
        active_session: Option<&str>,
        max_following: usize,
        allow_completion: bool,
    ) -> anyhow::Result<Option<SequenceEvidence>> {
        const MAX_EPISODES: usize = 64;
        const MAX_ROWS: usize = 2048;
        if !(3..=16).contains(&observations.len())
            || observations.iter().any(|s| s.trim().is_empty())
        {
            return Ok(None);
        }
        let mut distinct = Vec::new();
        for &s in observations {
            if !distinct.iter().any(|&t| same_words(s, t)) {
                distinct.push(s);
            }
        }
        if distinct.len() < 3 {
            return Ok(None);
        }

        let conn = self.read_conn();
        let mut conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let tx = conn.transaction()?;
        let rank = visibility_rank(visibility);
        let at = self.observation_time();
        let hashes: Vec<_> = observations
            .iter()
            .map(|text| blake3::hash(text.as_bytes()).to_hex())
            .collect();
        let mut episodes = BTreeMap::<String, usize>::new();
        let mut probes = 0;
        let mut anchor = tx.prepare_cached(&format!(
            "SELECT DISTINCT m.episode_id FROM memories m
             WHERE (m.content_hash = ?1 OR m.content_hash IS NULL)
             AND m.content = ?2 COLLATE BINARY AND {VIS_RANK_SQL} >= ?3
             AND m.episode_id IS NOT NULL AND m.episode_id <> '' LIMIT ?4"
        ))?;
        'probe: for (&text, hash) in observations.iter().zip(&hashes) {
            let mut hits = anchor
                .query_map(
                    params![hash.as_str(), text, rank, MAX_EPISODES + 1],
                    |row| row.get::<_, String>(0),
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            // An overfull shortlist can consist almost entirely of future
            // or active-session copies. Retry that cue under a bounded row
            // budget, using the same full-precision parser as the timeline.
            // Never infer uniqueness from a truncated list in either pass.
            if hits.len() > MAX_EPISODES {
                let mut probe = tx.prepare_cached(&format!(
                    "SELECT m.episode_id, {at}, (?4 IS NOT NULL AND EXISTS(
                        SELECT 1 FROM memory_sessions ms
                        WHERE ms.memory_id=m.id AND ms.session_id=?4))
                     FROM memories m
                     WHERE (m.content_hash = ?1 OR m.content_hash IS NULL)
                       AND m.content = ?2 COLLATE BINARY AND {VIS_RANK_SQL} >= ?3
                       AND m.episode_id IS NOT NULL AND m.episode_id <> '' LIMIT ?5"
                ))?;
                let mut rows = probe.query(params![
                    hash.as_str(),
                    text,
                    rank,
                    active_session,
                    MAX_ROWS + 1
                ])?;
                let mut eligible = std::collections::BTreeSet::new();
                let mut scanned = 0;
                while let Some(row) = rows.next()? {
                    scanned += 1;
                    if scanned > MAX_ROWS {
                        continue 'probe;
                    }
                    let ep = row.get_ref(0)?.as_str()?;
                    if Some(ep) == active_session || row.get::<_, bool>(2)? {
                        continue;
                    }
                    if row
                        .get_ref(1)?
                        .as_str_or_null()?
                        .and_then(parse_store_time)
                        .is_some_and(|t| t < before)
                    {
                        eligible.insert(ep.to_owned());
                        if eligible.len() > MAX_EPISODES {
                            continue 'probe;
                        }
                    }
                }
                hits = eligible.into_iter().collect();
            }
            probes += 1;
            for ep in hits {
                *episodes.entry(ep).or_default() += 1;
            }
            if probes >= 2 {
                // A valid run can be missing from at most one complete list.
                episodes.retain(|_, hits| *hits >= probes - 1);
                if episodes.len() <= MAX_EPISODES {
                    break;
                }
            }
        }
        if probes < 2 || episodes.is_empty() || episodes.len() > MAX_EPISODES {
            return Ok(None);
        }
        let fields = fields(at);
        // All IDs come from the visibility-filtered scan in this snapshot.
        let mut fetch =
            tx.prepare_cached(&format!("SELECT {fields} FROM memories m WHERE m.id=?1"))?;
        let mut load = |id: &str| fetch.query_row([id], read_memory);
        let mut read = tx.prepare_cached(&format!(
            "SELECT m.id, {at}, m.content_hash, (?3 IS NOT NULL AND EXISTS(
                SELECT 1 FROM memory_sessions ms WHERE ms.memory_id=m.id AND ms.session_id=?3))
             FROM memories m WHERE m.episode_id=?1 AND {VIS_RANK_SQL} >= ?2"
        ))?;
        let mut remaining = MAX_ROWS;
        let mut result = None;
        let mut completion = None;
        let mut ambiguous_gap = false;
        let mut following_ids = Vec::new();
        'episode: for ep in episodes.into_keys() {
            if Some(ep.as_str()) == active_session {
                continue;
            }
            let mut rows = read.query(params![ep, rank, active_session])?;
            let mut timeline = Vec::new();
            while let Some(row) = rows.next()? {
                if remaining == 0 {
                    return Ok(None);
                }
                remaining -= 1;
                // A live, future or undated episode cannot establish a prior.
                if row.get::<_, bool>(3)? {
                    continue 'episode;
                }
                let Some(time) = row
                    .get::<_, Option<String>>(1)?
                    .as_deref()
                    .and_then(parse_store_time)
                    .filter(|t| *t < before)
                else {
                    continue 'episode;
                };
                timeline.push(Step {
                    id: row.get(0)?,
                    time,
                    hash: row.get(2)?,
                });
            }
            timeline.sort_unstable_by(|a, b| a.time.cmp(&b.time).then_with(|| a.id.cmp(&b.id)));
            let n = observations.len();
            'window: for (start, window) in timeline.windows(n).enumerate() {
                if !ordered(&timeline, start, n) {
                    continue;
                }
                // Hashes can rule out exact steps but never establish a match.
                // Legacy rows without a hash go through byte verification.
                let mut misses = window.iter().zip(&hashes).filter(|(step, hash)| {
                    step.hash.as_deref().is_some_and(|h| h != hash.as_str())
                });
                if misses.nth(1).is_some() {
                    continue;
                }
                let mut variant = None;
                let mut matched = Vec::with_capacity(n);
                for (i, (step, &text)) in window.iter().zip(observations).enumerate() {
                    let memory = load(&step.id)?;
                    if memory.content != text {
                        if variant.is_some() || !same_words(&memory.content, text) {
                            continue 'window;
                        }
                        variant = Some(i);
                    }
                    matched.push(memory);
                }
                if result.is_some() {
                    return Ok(None);
                }
                result = Some(SequenceEvidence::Consecutive(SequenceMatch {
                    matched,
                    following: Vec::new(),
                    variant,
                }));
                completion = None;
                following_ids.clear();
                // Avoid loading potentially long follow-ups until this is
                // known to be the only alignment across all episodes.
                following_ids.extend(
                    timeline[start + n..]
                        .iter()
                        .take(max_following)
                        .map(|m| m.id.clone()),
                );
            }
            if !allow_completion || result.is_some() || ambiguous_gap {
                continue;
            }
            'windows: for (start, window) in timeline.windows(n + 1).enumerate() {
                let gaps = possible_gaps(window, &hashes);
                if gaps.is_empty() || !ordered(&timeline, start, n + 1) {
                    continue;
                }
                'gap: for gap in gaps {
                    let mut matched = Vec::with_capacity(n);
                    for (i, &text) in observations.iter().enumerate() {
                        let memory = load(&window[i + usize::from(i >= gap)].id)?;
                        if memory.content != text {
                            continue 'gap;
                        }
                        matched.push(memory);
                    }
                    if completion.is_some() {
                        // A later episode may still contain a consecutive run.
                        ambiguous_gap = true;
                        completion = None;
                        break 'windows;
                    }
                    // The skipped record can be an arbitrarily long note.
                    // Keep only its ID until every rival has been checked.
                    completion = Some((matched, gap, window[gap].id.clone()));
                    following_ids.extend(
                        timeline[start + n + 1..]
                            .iter()
                            .take(max_following)
                            .map(|m| m.id.clone()),
                    );
                }
            }
        }
        if let Some((matched, before_observation, id)) = completion {
            result = Some(SequenceEvidence::Completion(SequenceCompletion {
                matched,
                before_observation,
                missing: load(&id)?,
                following: Vec::new(),
            }));
        }
        if let Some(run) = &mut result {
            let following = match run {
                SequenceEvidence::Consecutive(run) => &mut run.following,
                SequenceEvidence::Completion(run) => &mut run.following,
            };
            *following = following_ids
                .iter()
                .map(|id| load(id))
                .collect::<rusqlite::Result<_>>()?;
        }
        Ok(result)
    }
}

/// Repeated use of two versions together, even across unrelated vocabularies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsedTogether {
    pub anchor_id: String,
    pub memory: EncounterMemory,
    pub turns: usize,
}

/// One observed route to a companion. Counts are per route. Two routes
/// can share a historical turn, so these counts must not be summed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionSupport {
    pub observation: usize,
    pub anchor_id: String,
    pub turns: usize,
}

/// A current memory repeatedly useful with at least two distinct cues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub memory: EncounterMemory,
    pub via: Vec<ConnectionSupport>,
}

/// A cue with an independently identified current version. The observation
/// index is into the original input, never a completed or retrieved record.
pub struct UseAnchor<'a> {
    pub observation: usize,
    pub cue: &'a str,
    pub id: &'a str,
    pub hash: &'a str,
}

// SQLite rounds fractional seconds when parsing a timestamp. Convert the
// whole second to UTC and preserve the fractional digits separately. Both
// schema upgrades and old read-only databases use this exact expression.
fn utc_sql(column: &str) -> String {
    let zone = format!(
        "CASE WHEN substr({column},-6,1) IN ('+', '-') THEN substr({column},-6) ELSE '' END"
    );
    format!(
        "CASE WHEN julianday({column}) IS NOT NULL THEN
           datetime(substr({column},1,19) || ({zone})) || '.' ||
           substr(substr({column},21,max(0,length(rtrim({column},'Zz'))-length({zone})-20))
                  || '000000000',1,9) END"
    )
}

// Put the sortable commit time next to the memory ID. Keep the event's
// timestamp authoritative even for imports and writers using the old schema.
// No new membership, version or visibility evidence is inferred on upgrade.
pub(super) fn install_use_clock(conn: &rusqlite::Connection) -> anyhow::Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let event_time = utc_sql("committed_at");
    let new_time = utc_sql("NEW.committed_at");
    if tx
        .prepare("SELECT used_at_utc FROM turn_members LIMIT 0")
        .is_err()
    {
        tx.execute_batch(&format!(
            "ALTER TABLE turn_members ADD COLUMN used_at_utc TEXT;
             UPDATE turn_members SET used_at_utc=(
                SELECT {event_time} FROM turn_events e
                 WHERE e.occurrence_id=turn_members.occurrence_id)
             WHERE outcome='used' AND delivered_hash IS NOT NULL AND scope_rank IS NOT NULL;"
        ))?;
    }
    // Ascending times keep pages denser on chronological imports. SQLite
    // can traverse the matching memory's range backward for recent uses.
    // No query reads members through the outcome index, yet every delivery
    // and every reported outcome wrote to it. Drop it after the backfill
    // above, which still uses it on an old file.
    tx.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS idx_turn_members_memory_time
             ON turn_members(memory_id,used_at_utc);
         DROP INDEX IF EXISTS idx_turn_members_memory;
         DROP INDEX IF EXISTS idx_turn_members_outcome;
         CREATE TRIGGER IF NOT EXISTS turn_clock_commit AFTER UPDATE OF committed_at ON turn_events
         WHEN NEW.committed_at IS NOT OLD.committed_at BEGIN
             UPDATE turn_members SET used_at_utc=(SELECT {new_time})
              WHERE occurrence_id=NEW.occurrence_id AND +outcome='used';
         END;
         CREATE TRIGGER IF NOT EXISTS turn_clock_insert AFTER INSERT ON turn_members
         WHEN NEW.outcome='used' AND EXISTS(
             SELECT 1 FROM turn_events WHERE occurrence_id=NEW.occurrence_id AND committed_at IS NOT NULL)
         BEGIN
             UPDATE turn_members SET used_at_utc=(
                 SELECT {event_time} FROM turn_events WHERE occurrence_id=NEW.occurrence_id)
              WHERE rowid=NEW.rowid;
         END;
         CREATE TRIGGER IF NOT EXISTS turn_clock_change
         AFTER UPDATE OF outcome, occurrence_id ON turn_members
         WHEN OLD.used_at_utc IS NOT NULL OR (NEW.outcome='used' AND EXISTS(
             SELECT 1 FROM turn_events WHERE occurrence_id=NEW.occurrence_id AND committed_at IS NOT NULL))
         BEGIN
             UPDATE turn_members SET used_at_utc=(
                 SELECT {event_time} FROM turn_events WHERE occurrence_id=NEW.occurrence_id
                   AND NEW.outcome='used')
              WHERE rowid=NEW.rowid;
         END;"
    ))?;
    tx.commit()?;
    Ok(())
}

// The composite index seeks directly to the cutoff for this memory. Keep
// the conversation, version and visibility checks inside the limit. Unary
// + prevents SQLite choosing the outcome index for either join.
fn co_use_sql(indexed: bool) -> String {
    let utc = if indexed {
        "t.used_at_utc".to_owned()
    } else {
        utc_sql("e.committed_at")
    };
    format!(
        "WITH recent AS (
             SELECT t.occurrence_id, t.delivered_hash, e.committed_at
             FROM turn_members t JOIN turn_events e USING (occurrence_id)
             JOIN memories m ON m.id=t.memory_id AND m.content_hash=t.delivered_hash
             WHERE t.memory_id=?1 AND +t.outcome='used' AND t.scope_rank >= ?2
               AND {VIS_RANK_SQL} >= ?2 AND e.voided_at IS NULL AND e.committed_at IS NOT NULL
               AND {utc} <= ?3
               AND (?4 IS NULL OR e.session_id IS NOT ?4)
               AND (?5 IS NULL OR t.delivered_hash=?5)
             ORDER BY {utc} DESC, t.occurrence_id LIMIT 128
         )
         SELECT t.memory_id, t.delivered_hash, r.committed_at
         FROM recent r CROSS JOIN turn_members t USING (occurrence_id)
         JOIN memories m ON m.id=t.memory_id AND m.content_hash=t.delivered_hash
         WHERE t.memory_id<>?1 AND t.delivered_hash<>r.delivered_hash
           AND +t.outcome='used' AND t.scope_rank >= ?2 AND {VIS_RANK_SQL} >= ?2"
    )
}

fn connection_cutoff(before: chrono::DateTime<chrono::Utc>) -> String {
    before.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

impl SqliteStore {
    /// Rank current versions by distinct, committed uses with the anchor.
    /// The conversation, anchor and companion must all be visible. Old
    /// unversioned deliveries remain in the ledger but cannot prove a link.
    pub fn used_together(
        &self,
        id: &str,
        visibility: Visibility,
        before: chrono::DateTime<chrono::Utc>,
        limit: usize,
    ) -> anyhow::Result<Vec<UsedTogether>> {
        self.used_together_in_context(id, visibility, before, None, limit)
    }

    /// Exclude feedback from the live session before bounding the history.
    pub fn used_together_in_context(
        &self,
        id: &str,
        visibility: Visibility,
        before: chrono::DateTime<chrono::Utc>,
        active_session: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<UsedTogether>> {
        if limit == 0 || !self.has_observed_at {
            return Ok(Vec::new());
        }
        let conn = self.read_conn();
        let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let fields = fields(self.observation_time());
        let pairs = co_use_sql(self.has_use_clock);
        let mut stmt = conn.prepare_cached(&format!(
            "WITH shared AS (
                 SELECT memory_id, COUNT(*) AS uses FROM ({pairs})
                 GROUP BY memory_id HAVING COUNT(*) >= 2
                 ORDER BY uses DESC, memory_id LIMIT ?6
             )
             SELECT {fields}, s.uses FROM shared s JOIN memories m ON m.id=s.memory_id
             ORDER BY s.uses DESC, m.id"
        ))?;
        let rows = stmt.query_map(
            params![
                id,
                visibility_rank(visibility),
                connection_cutoff(before),
                active_session,
                rusqlite::types::Null,
                limit
            ],
            |row| {
                Ok(UsedTogether {
                    anchor_id: id.to_owned(),
                    memory: read_memory(row)?,
                    turns: row.get(6)?,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Intersect full neighborhoods before ranking. A companion outside
    /// every single-anchor top three can still be the best shared neighbor.
    pub fn shared_connections(
        &self,
        anchors: &[UseAnchor<'_>],
        visibility: Visibility,
        before: chrono::DateTime<chrono::Utc>,
        active_session: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<Connection>> {
        if limit == 0 || !self.has_observed_at || !(2..=16).contains(&anchors.len()) {
            return Ok(Vec::new());
        }
        // Duplicate sightings, formatting variants, and byte-identical
        // copies get one vote. Exclude all their versions as companions.
        let mut distinct: Vec<&UseAnchor<'_>> = Vec::new();
        let mut hashes = std::collections::HashSet::new();
        for anchor in anchors {
            if hashes.insert(anchor.hash) && !distinct.iter().any(|a| same_words(a.cue, anchor.cue))
            {
                distinct.push(anchor);
            }
        }
        if distinct.len() < 2 {
            return Ok(Vec::new());
        }

        let conn = self.read_conn();
        let mut conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let tx = conn.transaction()?;
        let mut pairs = tx.prepare_cached(&co_use_sql(self.has_use_clock))?;
        let mut support = HashMap::<String, Vec<ConnectionSupport>>::new();
        let cutoff = connection_cutoff(before);
        let mut remaining = 4096;
        for anchor in distinct {
            let mut rows = pairs.query(params![
                anchor.id,
                visibility_rank(visibility),
                cutoff,
                active_session,
                anchor.hash
            ])?;
            let mut counts = HashMap::<String, usize>::new();
            while let Some(row) = rows.next()? {
                // Do not rank a truncated graph. Validate the original
                // timestamp before counting a route toward shared support.
                if remaining == 0 {
                    return Ok(Vec::new());
                }
                remaining -= 1;
                if hashes.contains(row.get_ref(1)?.as_str()?)
                    || !parse_store_time(row.get_ref(2)?.as_str()?).is_some_and(|t| t <= before)
                {
                    continue;
                }
                let id = row.get_ref(0)?.as_str()?;
                if let Some(n) = counts.get_mut(id) {
                    *n += 1;
                } else {
                    counts.insert(id.to_owned(), 1);
                }
            }
            for (id, turns) in counts {
                if turns >= 2 {
                    support.entry(id).or_default().push(ConnectionSupport {
                        observation: anchor.observation,
                        anchor_id: anchor.id.to_owned(),
                        turns,
                    });
                }
            }
        }

        // Breadth first, then the weakest route. A frequent association
        // with just one cue cannot outweigh independent corroboration.
        let mut ranked: Vec<_> = support
            .into_iter()
            .filter(|(_, via)| via.len() >= 2)
            .map(|(id, via)| {
                let weakest = via.iter().map(|v| v.turns).min().unwrap_or_default();
                ((Reverse(via.len()), Reverse(weakest), id), via)
            })
            .collect();
        ranked.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let fields = fields(self.observation_time());
        let mut fetch =
            tx.prepare_cached(&format!("SELECT {fields} FROM memories m WHERE m.id=?1"))?;
        ranked
            .into_iter()
            .take(limit)
            .map(|((_, _, id), via)| {
                Ok(Connection {
                    memory: fetch.query_row([id], read_memory)?,
                    via,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn co_use_probe_starts_at_the_anchor_and_follows_only_its_turns() -> anyhow::Result<()> {
        let db = SqliteStore::open_in_memory()?;
        let conn = db.read_conn();
        // An old file opened read-only still holds this index.
        conn.lock()
            .unwrap()
            .execute_batch("CREATE INDEX idx_turn_members_outcome ON turn_members(outcome)")?;
        let conn = conn.lock().unwrap();
        let sql = format!("EXPLAIN QUERY PLAN {}", co_use_sql(true));
        let plan = conn
            .prepare(&sql)?
            .query_map(
                params!["anchor", 3, "2026-01-01T00:00:00Z", "session", "hash"],
                |row| row.get::<_, String>(3),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .join("\n");
        assert!(
            plan.contains("idx_turn_members_memory_time") && plan.contains("used_at_utc<?"),
            "{plan}"
        );
        assert!(
            plan.contains("occurrence_id=?") && !plan.contains("idx_turn_members_outcome"),
            "{plan}"
        );
        Ok(())
    }
}
