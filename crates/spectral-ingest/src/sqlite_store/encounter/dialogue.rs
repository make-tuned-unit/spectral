//! Bounded, read-only context for review and dialogue retrieval.
use super::{
    connection_cutoff, parse_store_time, read_memory, utc_sql, visibility_rank, Changed,
    EncounterMemory, SituationOutcome, SituationVerdict, SourceRank, SqliteStore, VIS_RANK_SQL,
};
use crate::{
    document::ReviewedDocuments,
    sqlite_store::{memory_hit_from_row, MEMORY_COLUMNS, VALID_TO_SENTINEL},
    MemoryHit,
};
use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension, Statement};
use spectral_core::visibility::Visibility;
use std::collections::{hash_map::Entry, HashMap, HashSet, VecDeque};

/// A current, visible record chosen for a conversation context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogueTurn {
    pub memory: EncounterMemory,
    /// ID of the visible hit that contributed this adjacent record. None
    /// means the record was selected directly from the ranked results.
    pub via: Option<String>,
}

type Timeline = Vec<(DateTime<Utc>, String)>;

fn timeline(
    statement: &mut Statement<'_>,
    episode: &str,
    rank: i64,
    cutoff: DateTime<Utc>,
) -> anyhow::Result<Timeline> {
    let mut rows = statement.query(params![episode, rank])?;
    let mut records = Vec::new();
    let mut inspected = 0;
    while let Some(row) = rows.next()? {
        inspected += 1;
        // Never infer adjacency from a truncated or undated episode.
        if inspected > 2048 {
            return Ok(Vec::new());
        }
        let Some(at) = row.get_ref(1)?.as_str_or_null()?.and_then(parse_store_time) else {
            return Ok(Vec::new());
        };
        if at <= cutoff {
            records.push((at, row.get(0)?));
        }
    }
    records.sort_unstable();
    Ok(records)
}

fn neighbors<'a>(ordered: &'a Timeline, at: DateTime<Utc>, id: &str) -> Vec<&'a str> {
    let i = ordered.partition_point(|entry| entry.0 < at);
    let unique = |j: usize| {
        (j == 0 || ordered[j - 1].0 != ordered[j].0)
            && (j + 1 == ordered.len() || ordered[j].0 != ordered[j + 1].0)
    };
    if i == ordered.len() || ordered[i].1 != id || !unique(i) {
        return vec![];
    }
    [i.checked_sub(1), (i + 1 < ordered.len()).then_some(i + 1)]
        .into_iter()
        .flatten()
        .filter(|&j| unique(j))
        .map(|j| ordered[j].1.as_str())
        .collect()
}

type Stored = (EncounterMemory, Option<String>);
type Lookup<'a> = dyn FnMut(&str, Option<&MemoryHit>) -> rusqlite::Result<Option<Stored>> + 'a;
type OrderingFor<'a> = dyn FnMut(&str) -> anyhow::Result<Timeline> + 'a;

// Whole-second SQLite and RFC 3339 clocks need no fraction extraction.
// Keep SQLite's date validation and offset conversion. All other forms,
// including nanosecond boundaries, use the shared normalization.
pub(super) fn dialogue_start(column: &str) -> String {
    let general = utc_sql(column);
    format!(
        "CASE WHEN {column} GLOB '????-??-??[T ]??:??:??[+-]??:??'
                OR {column} GLOB '????-??-??[T ]??:??:??'
              THEN datetime({column}) || '.000000000'
              ELSE {general} END"
    )
}

pub(super) fn dialogue_end(column: &str) -> String {
    let general = utc_sql(column);
    // Even an open record expires at the sentinel. Normalize the constant
    // once instead of running the full conversion on every candidate.
    let end = connection_cutoff(parse_store_time(VALID_TO_SENTINEL).expect("UTC sentinel"));
    format!("CASE WHEN {column} = '{VALID_TO_SENTINEL}' THEN '{end}' ELSE {general} END")
}

impl ReviewedDocuments<'_> {
    /// Apply live situation verdicts to the same prepared review index.
    /// Suppression has to happen before the cutoff. An earlier rejection
    /// may change which source enters the final shortlist.
    pub fn compare_for_turn(
        &self,
        query: &str,
        limit: usize,
        prior: &[SituationOutcome],
    ) -> anyhow::Result<Vec<SourceRank>> {
        self.compare_with_support(query, limit, prior, 0.0)
    }

    /// Apply additional review weight relative to the best direct match.
    /// Retain borrowed keys and witnesses until both prefixes are known.
    /// A zero weight recovers the ordinary reviewed comparison.
    pub fn compare_with_support(
        &self,
        query: &str,
        limit: usize,
        prior: &[SituationOutcome],
        weight: f64,
    ) -> anyhow::Result<Vec<SourceRank>> {
        anyhow::ensure!((0.0..=2.0).contains(&weight), "invalid support weight");
        if limit == 0 {
            return Ok(Vec::new());
        }
        let reports: HashMap<_, _> = prior
            .iter()
            .map(|p| (p.memory.key.as_str(), p.verdict()))
            .collect();
        let blocked = |key: &str| {
            matches!(
                reports.get(key),
                Some(SituationVerdict::Rejected | SituationVerdict::Contested)
            )
        };
        let mut hits = self.search_with_guard(query, usize::MAX, blocked)?;
        if weight > 0.0 {
            let scale = weight * hits.iter().map(|h| h.passage_score).fold(0.0, f64::max);
            for h in &mut hits {
                if !h.support.is_empty() && h.rejection.is_none() && !blocked(h.key) {
                    h.score += scale * h.support.iter().map(|w| w.similarity.powi(2)).sum::<f64>();
                }
            }
            hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.key.cmp(b.key)));
            for (i, h) in hits.iter_mut().enumerate() {
                h.rank = i + 1;
            }
        }
        Ok(hits
            .into_iter()
            .filter(|r| r.rank <= limit || r.passage_rank <= limit)
            .map(|h| SourceRank {
                key: h.key.to_owned(),
                rank: h.rank,
                passage_rank: h.passage_rank,
                score: h.score,
                passage_score: h.passage_score,
                support: h.support.into_iter().map(Into::into).collect(),
                rejection: h.rejection.map(Into::into),
                situation: reports.get(h.key).copied(),
            })
            .collect())
    }
}

impl SqliteStore {
    /// Read selected sources in ranking order, including current metadata.
    /// A missing, newly hidden or changed row invalidates the entire read.
    /// Use the exact observation and validity bounds of rank_turn_sources.
    pub fn promoted_review_hits(
        &self,
        keys: &[&str],
        visibility: Visibility,
        before: DateTime<Utc>,
        revision: (u64, i64),
    ) -> anyhow::Result<Vec<MemoryHit>> {
        self.scoped_projection(keys, visibility, before, revision, MEMORY_COLUMNS, |r| {
            memory_hit_from_row(r, 0)
        })
    }

    /// Read just the candidate wings, in input order. Even a large contextual
    /// pool need not load message bodies, descriptions, or signatures.
    pub fn candidate_wings(
        &self,
        keys: &[&str],
        visibility: Visibility,
        before: DateTime<Utc>,
        revision: (u64, i64),
    ) -> anyhow::Result<Vec<Option<String>>> {
        self.scoped_projection(keys, visibility, before, revision, "m.wing", |r| r.get(0))
    }

    /// Read only the selected bridge seed texts. No source is silently skipped.
    pub fn candidate_texts(
        &self,
        keys: &[&str],
        visibility: Visibility,
        before: DateTime<Utc>,
        revision: (u64, i64),
    ) -> anyhow::Result<Vec<String>> {
        self.scoped_projection(keys, visibility, before, revision, "m.content", |r| {
            r.get(0)
        })
    }

    fn scoped_projection<T>(
        &self,
        keys: &[&str],
        visibility: Visibility,
        before: DateTime<Utc>,
        revision: (u64, i64),
        columns: &'static str,
        mut project: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> anyhow::Result<Vec<T>> {
        let unchanged = || -> anyhow::Result<()> {
            anyhow::ensure!(
                self.recognition_revision()? == revision,
                Changed("review snapshot changed")
            );
            Ok(())
        };
        unchanged()?;
        let mut hits = Vec::with_capacity(keys.len());
        let rank = visibility_rank(visibility);
        let cutoff = connection_cutoff(before);
        let observed = dialogue_start(self.observation_time());
        let start = dialogue_start("COALESCE(m.valid_from,m.created_at)");
        let end = dialogue_end("m.valid_to");
        {
            let read = self.read_conn();
            let mut conn = read.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let tx = conn.transaction()?;
            let mut get = tx.prepare_cached(&format!(
                "SELECT {columns} FROM memories m
                 WHERE m.key=?3 AND {VIS_RANK_SQL} >= ?1 AND {observed} <= ?2
                   AND {start} <= ?2 AND ?2 < {end}"
            ))?;
            for key in keys {
                hits.extend(
                    get.query_row(params![rank, cutoff, key], &mut project)
                        .optional()?,
                );
            }
        }
        // The primary and read handles can share a mutex.
        unchanged()?;
        anyhow::ensure!(hits.len() == keys.len(), "unavailable review source");
        Ok(hits)
    }

    /// Read just the text of a projected set of review candidates in one
    /// snapshot. The caller supplies IDs and expected hashes after applying
    /// its clock and session exclusions. Reject the whole set on a mismatch.
    pub fn review_texts<'a>(
        &self,
        visibility: Visibility,
        sources: &[(&'a str, &str)],
    ) -> anyhow::Result<HashMap<&'a str, String>> {
        let mut texts = HashMap::with_capacity(sources.len());
        if sources.is_empty() {
            return Ok(texts);
        }
        let read = self.read_conn();
        let mut conn = read.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let tx = conn.transaction()?;
        let rank = visibility_rank(visibility);
        let mut get = tx.prepare_cached(&format!(
            "SELECT m.content FROM memories m
             WHERE m.id=?1 AND {VIS_RANK_SQL}>=?2 AND m.content_hash=?3"
        ))?;
        for &(id, expected) in sources {
            let content: String = get
                .query_row(params![id, rank, expected], |r| r.get(0))
                .optional()?
                .ok_or(Changed("recognition candidate changed during review"))?;
            anyhow::ensure!(
                blake3::hash(content.as_bytes()).to_hex().as_str() == expected,
                "recognition candidate changed during review"
            );
            texts.insert(id, content);
        }
        Ok(texts)
    }

    // Use one scoped transaction for both the ranked hits and any
    // neighboring records. Neither closure outlives the read lock.
    fn with_dialogue_snapshot<T>(
        &self,
        visibility: Visibility,
        cutoff: DateTime<Utc>,
        session: Option<&str>,
        prior_only: bool,
        visit: impl FnOnce(&mut Lookup<'_>, &mut OrderingFor<'_>) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let read = self.read_conn();
        let mut conn = read.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let tx = conn.transaction()?;
        let rank = visibility_rank(visibility);
        let at = self.observation_time();
        let outside = super::prior_source("?4");
        let observed = dialogue_start(at);
        let op = if prior_only { "<" } else { "<=" };
        let start = dialogue_start("COALESCE(m.valid_from, m.created_at)");
        let end = dialogue_end("m.valid_to");
        let clock = connection_cutoff(cutoff);
        // The hit already owns its text. Check exact bytes in SQLite and
        // project the body only for neighbors. Re-read live observation time,
        // scope and episode in the same transaction in either case.
        let mut get = tx.prepare_cached(&format!(
            "SELECT m.id, m.key, CASE WHEN ?5 IS NULL THEN m.content END,
                    {at}, m.source, m.visibility, m.episode_id FROM memories m
             WHERE m.id=?1 AND {VIS_RANK_SQL}>=?2 AND {start}<=?3 AND ?3<{end}
               AND {observed}{op}?3 AND {outside}
               AND (?5 IS NULL OR (m.key=?5 AND m.content=?6))"
        ))?;
        let mut load = |id: &str, hit: Option<&MemoryHit>| {
            get.query_row(
                params![
                    id,
                    rank,
                    clock,
                    session,
                    hit.map(|h| h.key.as_str()),
                    hit.map(|h| h.content.as_str())
                ],
                |r| {
                    #[cfg(test)]
                    assert_eq!(
                        r.get_ref(2)?.data_type() == rusqlite::types::Type::Null,
                        hit.is_some()
                    );
                    let memory = match hit {
                        Some(h) => EncounterMemory {
                            id: h.id.clone(),
                            key: h.key.clone(),
                            content: h.content.clone(),
                            created_at: r.get(3)?,
                            source: r.get(4)?,
                            visibility: r.get(5)?,
                        },
                        None => read_memory(r)?,
                    };
                    Ok((memory, r.get::<_, Option<String>>(6)?))
                },
            )
            .optional()
        };
        let mut scan = tx.prepare_cached(&format!(
            "SELECT m.id, {at} FROM memories m
             WHERE m.episode_id=?1 AND {VIS_RANK_SQL}>=?2 LIMIT 2049"
        ))?;
        visit(&mut load, &mut |episode| {
            timeline(&mut scan, episode, rank, cutoff)
        })
    }

    /// Recheck ranked hits and read immediate visible neighbors in one
    /// snapshot. Count the UTF-8 content and one newline for each turn.
    pub fn dialogue_context(
        &self,
        hits: &[MemoryHit],
        visibility: Visibility,
        cutoff: DateTime<Utc>,
        max_turns: usize,
        max_bytes: usize,
    ) -> anyhow::Result<Vec<DialogueTurn>> {
        self.dialogue_context_in_session(
            hits, visibility, cutoff, None, false, max_turns, max_bytes,
        )
    }

    /// Keep session members as gaps in the timeline, never as evidence.
    #[allow(clippy::too_many_arguments)]
    pub fn dialogue_context_in_session(
        &self,
        hits: &[MemoryHit],
        visibility: Visibility,
        cutoff: DateTime<Utc>,
        session: Option<&str>,
        prior_only: bool,
        max_turns: usize,
        max_bytes: usize,
    ) -> anyhow::Result<Vec<DialogueTurn>> {
        if hits.is_empty() || max_turns == 0 || max_bytes == 0 {
            return Ok(vec![]);
        }
        self.with_dialogue_snapshot(visibility, cutoff, session, prior_only, |load, ordering| {
            let mut timelines = HashMap::new();
            let mut remaining = max_bytes;
            let mut seen = HashSet::new();
            let mut selected = Vec::new();
            let mut add = |memory: EncounterMemory, via: Option<&str>| {
                let cost = memory.content.len() + 1;
                if cost <= remaining && seen.insert(memory.id.clone()) {
                    remaining -= cost;
                    selected.push(DialogueTurn {
                        memory,
                        via: via.map(str::to_owned),
                    });
                }
                selected.len() == max_turns || remaining == 0
            };

            // Read two valid candidates per round. The nth round expands the
            // nth valid hit, even if the byte budget or deduplication skipped it.
            // Never fetch the unused tail once the context is full.
            let mut candidates = hits.iter().take(40);
            let mut anchors = VecDeque::new();
            'selection: loop {
                let mut valid = 0;
                for hit in candidates.by_ref() {
                    let Some((memory, episode)) = load(&hit.id, Some(hit))? else {
                        continue;
                    };
                    let Some(time) = memory.created_at.as_deref().and_then(parse_store_time) else {
                        continue;
                    };
                    // A revision between ranking and this snapshot cannot seed context.
                    if time > cutoff || memory.key != hit.key || memory.content != hit.content {
                        continue;
                    }
                    anchors.push_back((hit.id.as_str(), episode, time));
                    if add(memory, None) {
                        break 'selection;
                    }
                    valid += 1;
                    if valid == 2 {
                        break;
                    }
                }
                if valid == 0 {
                    break;
                }
                let Some((id, Some(ep), time)) = anchors.pop_front() else {
                    continue;
                };
                if ep.is_empty() {
                    continue;
                }
                let ordered = match timelines.entry(ep) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => {
                        let records = ordering(entry.key())?;
                        entry.insert(records)
                    }
                };
                for neighbor in neighbors(ordered, time, id) {
                    if let Some((memory, _)) = load(neighbor, None)? {
                        if add(memory, Some(id)) {
                            break 'selection;
                        }
                    }
                }
            }
            Ok(selected)
        })
    }

    /// Build chronologically ordered windows around the first forty
    /// revalidated hits. Each group has exactly one direct turn. A source
    /// shared by two groups carries the provenance of each occurrence.
    /// Stop in either direction at an ambiguous time or invalid record.
    pub fn dialogue_windows(
        &self,
        hits: &[MemoryHit],
        visibility: Visibility,
        cutoff: DateTime<Utc>,
    ) -> anyhow::Result<Vec<Vec<DialogueTurn>>> {
        self.dialogue_windows_in_session(hits, visibility, cutoff, None)
    }

    /// Keep session members as gaps in the timeline, never as evidence.
    pub fn dialogue_windows_in_session(
        &self,
        hits: &[MemoryHit],
        visibility: Visibility,
        cutoff: DateTime<Utc>,
        session: Option<&str>,
    ) -> anyhow::Result<Vec<Vec<DialogueTurn>>> {
        if hits.is_empty() {
            return Ok(Vec::new());
        }
        self.with_dialogue_snapshot(visibility, cutoff, session, true, |load, ordering| {
            let mut cache: HashMap<String, Option<Stored>> = HashMap::new();
            let mut lookup =
                |id: &str, anchor: Option<&MemoryHit>| -> anyhow::Result<Option<Stored>> {
                    if let Some(item) = cache.get(id) {
                        return Ok(item.clone());
                    }
                    let item = load(id, anchor)?;
                    // A stale anchor can still be a valid neighbor in this snapshot.
                    if item.is_some() || anchor.is_none() {
                        cache.insert(id.to_owned(), item.clone());
                    }
                    Ok(item)
                };
            let mut groups = Vec::new();
            let mut timelines = HashMap::new();
            let mut seen = HashSet::new();
            for hit in hits.iter().take(40) {
                let Some((memory, episode)) = lookup(&hit.id, Some(hit))? else {
                    continue;
                };
                let Some(at) = memory.created_at.as_deref().and_then(parse_store_time) else {
                    continue;
                };
                if at > cutoff
                    || memory.key != hit.key
                    || memory.content != hit.content
                    || !seen.insert(&hit.id)
                {
                    continue;
                }
                let mut group = VecDeque::from([DialogueTurn { memory, via: None }]);
                if let Some(ep) = episode.filter(|s| !s.is_empty()) {
                    let records = match timelines.entry(ep) {
                        Entry::Occupied(e) => e.into_mut(),
                        Entry::Vacant(e) => {
                            let order = ordering(e.key())?;
                            e.insert(order)
                        }
                    };
                    let mid = records.partition_point(|v| v.0 < at);
                    let unique = |i: usize| {
                        (i == 0 || records[i - 1].0 != records[i].0)
                            && (i + 1 == records.len() || records[i + 1].0 != records[i].0)
                    };
                    if mid < records.len() && records[mid].1 == hit.id && unique(mid) {
                        for direction in [-1isize, 1] {
                            for d in 1..=8 {
                                let Some(i) = mid.checked_add_signed(direction * d) else {
                                    break;
                                };
                                if i >= records.len() || !unique(i) {
                                    break;
                                }
                                let Some((memory, _)) = lookup(&records[i].1, None)? else {
                                    break;
                                };
                                let turn = DialogueTurn {
                                    memory,
                                    via: Some(hit.id.clone()),
                                };
                                if direction < 0 {
                                    group.push_front(turn);
                                } else {
                                    group.push_back(turn);
                                }
                            }
                        }
                    }
                }
                groups.push(group.into());
            }
            Ok(groups)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn promotion_is_ordered_scoped_and_atomic_at_the_turn_clock() -> anyhow::Result<()> {
        let store = SqliteStore::open_in_memory()?;
        let now = "2026-03-01T01:00:00.000000001+01:00";
        let later = "2026-03-01T00:00:00.000000002Z";
        let before = "2026-02-28T23:59:59Z";
        for (key, visibility, observed, start, end) in [
            ("left", "public", now, now, later),
            ("right", "public", before, before, later),
            ("private", "private", before, before, later),
            ("unknown", "unrecognized", before, before, later),
            ("late", "public", later, before, later),
            ("future", "public", before, later, VALID_TO_SENTINEL),
            ("expired", "public", before, before, now),
            ("malformed", "public", "not-a-date", before, later),
        ] {
            store.conn().execute(
                "INSERT INTO memories(id,key,content,visibility,created_at,
                                      content_observed_at,valid_from,valid_to,source)
                 VALUES (?1,?1,?1,?2,?3,?4,?5,?6,'test')",
                params![key, visibility, before, observed, start, end],
            )?;
        }
        let rev = store.recognition_revision()?;
        let at = now.parse()?;
        let read = |keys: &[&str]| store.promoted_review_hits(keys, Visibility::Public, at, rev);
        let hits = read(&["right", "left"])?;
        assert_eq!(
            hits.iter().map(|h| h.key.as_str()).collect::<Vec<_>>(),
            ["right", "left"]
        );
        assert_eq!(hits[1].source.as_deref(), Some("test"));
        // The earlier anchor reuses the projected body. The other starts
        // at the cutoff, so it is not yet eligible as prior dialogue.
        let direct =
            || store.dialogue_context_in_session(&hits, Visibility::Public, at, None, true, 2, 100);
        let windows = || store.dialogue_windows(&hits, Visibility::Public, at);
        assert_eq!(direct()?[0].memory.content, "right");
        assert_eq!(windows()?, [direct()?]);
        let texts = |keys: &[&str]| store.candidate_texts(keys, Visibility::Public, at, rev);
        let wings = |keys: &[&str]| store.candidate_wings(keys, Visibility::Public, at, rev);
        assert_eq!(
            texts(&["right", "left", "right"])?,
            ["right", "left", "right"]
        );
        assert_eq!(
            wings(&["right", "left"])?,
            [hits[0].wing.clone(), hits[1].wing.clone()]
        );
        for hidden in [
            "private",
            "unknown",
            "late",
            "future",
            "expired",
            "malformed",
            "missing",
        ] {
            assert!(read(&["left", hidden, "right"]).is_err(), "{hidden}");
            assert!(texts(&["left", hidden, "right"]).is_err(), "{hidden}");
            assert!(wings(&["left", hidden, "right"]).is_err(), "{hidden}");
        }
        assert_eq!(
            store
                .promoted_review_hits(&["private"], Visibility::Private, at, rev)?
                .len(),
            1
        );
        store.conn().execute(
            "UPDATE memories SET content='revision' WHERE key='right'",
            [],
        )?;
        assert!(direct()?.is_empty());
        assert!(windows()?.is_empty());
        assert!(read(&["left", "right"]).is_err());
        assert!(texts(&["left", "right"]).is_err());
        assert!(wings(&["left", "right"]).is_err());
        Ok(())
    }

    #[test]
    fn review_reads_only_current_visible_bytes_and_rejects_partial_sets() -> anyhow::Result<()> {
        let store = SqliteStore::open_in_memory()?;
        let hash = blake3::hash(b"rain").to_hex().to_string();
        store.conn().execute(
            "INSERT INTO memories(id,key,content,visibility,content_hash) VALUES
            ('ok','a','rain','public',?1), ('hidden','b','rain','private',?1),
            ('broken','c','snow','public',?1), ('unknown','d','rain','other',?1)",
            [&hash],
        )?;
        let ok = ("ok", hash.as_str());
        assert_eq!(store.review_texts(Visibility::Public, &[ok])?["ok"], "rain");
        for id in ["missing", "hidden", "broken", "unknown"] {
            assert!(store
                .review_texts(Visibility::Public, &[ok, (id, &hash)])
                .is_err());
        }
        assert!(store
            .review_texts(Visibility::Private, &[("ok", "obsolete")])
            .is_err());
        assert_eq!(
            store.review_texts(Visibility::Private, &[("hidden", &hash)])?["hidden"],
            "rain"
        );
        Ok(())
    }

    #[test]
    fn dialogue_clocks_preserve_the_general_sql_including_invalid_times() -> anyhow::Result<()> {
        let db = Connection::open_in_memory()?;
        let mut check = db.prepare(&format!(
            "SELECT {}, {}, {}",
            utc_sql("?1"),
            dialogue_start("?1"),
            dialogue_end("?1")
        ))?;
        let mut compare = |input: Option<&str>| -> anyhow::Result<()> {
            let values = check.query_row([input], |row| {
                Ok([row.get::<_, Option<String>>(0)?, row.get(1)?, row.get(2)?])
            })?;
            assert_eq!(values[1], values[0], "start {input:?}");
            assert_eq!(values[2], values[0], "end {input:?}");
            Ok(())
        };
        compare(None)?;
        for time in [
            "",
            "bogus",
            "2026-13-03 10:10:10",
            "2026-10-03T25:11:22+00:00",
            "2026-01-01T00:00:00+77:00",
            "9999-12-31T23:59:59.998999999Z",
            VALID_TO_SENTINEL,
            "9999-12-31T23:59:59.999000001Z",
        ] {
            compare(Some(time))?;
        }
        for day in ["2024-02-29", "2025-01-01", "2025-12-31", "9999-12-31"] {
            for clock in [" 00:00:00", "T23:59:59", "T12:34:56", "T24:00:00"] {
                for fraction in ["", ".1", ".000000001", ".999999999"] {
                    for zone in ["", "Z", "+00:00", "-03:30", "+05:45", "-14:00"] {
                        compare(Some(&format!("{day}{clock}{fraction}{zone}")))?;
                    }
                }
            }
        }
        Ok(())
    }
}
