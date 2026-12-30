//! Bridge the live, scoped primary rows and the document review index.
//! The rank comparison is audit evidence. Only the final shortlist is delivered.
use super::super::{memory_hit_from_row, MEMORY_COLUMNS};
use super::{
    connection_cutoff, stored_visibility, utc_sql, visibility_rank, Changed, SqliteStore,
    VIS_RANK_SQL,
};
use super::{SituationOutcome, SituationVerdict};
use crate::document::{
    DocumentChanges, DocumentIndex, DocumentRanking, NewDocument, ReviewJudgment, ReviewWitness,
    SourceReview,
};
use crate::MemoryHit;
use anyhow::{ensure, Result};
use chrono::{DateTime, Utc};
use rusqlite::types::{Value, ValueRef};
use rusqlite::{params, OptionalExtension};
use spectral_core::visibility::Visibility;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

/// The primary connection owns both revision counters. A weak identity
/// prevents a reopened or different database with equal counters matching.
#[derive(Clone)]
pub(crate) struct DocumentStamp {
    owner: Weak<Mutex<rusqlite::Connection>>,
    revision: (u64, i64),
    visibility: Visibility,
    since: String,
    until: String,
}

/// What a row's stored times work out to: when it enters and leaves the
/// stamp's interval, and the Julian dates the validity filter compares.
/// These depend only on the three stored values in `raw`.
#[derive(Clone)]
pub(crate) struct DocumentTimes {
    raw: [Value; 3],
    enters: Option<String>,
    leaves: Option<String>,
    from: Option<f64>,
    to: Option<f64>,
}

/// Fill in times from the four columns starting at `at`.
fn work_times(times: &mut DocumentTimes, r: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<()> {
    times.enters = r.get(at)?;
    times.leaves = r.get(at + 1)?;
    times.from = r.get(at + 2)?;
    times.to = r.get(at + 3)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewReference {
    pub review_id: String,
    pub similarity: f64,
}

impl From<ReviewWitness<'_>> for ReviewReference {
    fn from(w: ReviewWitness<'_>) -> Self {
        Self {
            review_id: w.review_id.to_owned(),
            similarity: w.similarity,
        }
    }
}

/// Both positions are one-based. A displaced source is never a receipt member.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceRank {
    pub key: String,
    pub rank: usize,
    pub passage_rank: usize,
    pub score: f64,
    pub passage_score: f64,
    pub support: Vec<ReviewReference>,
    pub rejection: Option<ReviewReference>,
    /// An exact prior rejection or dispute vetoes bonus weight without
    /// removing the direct match or erasing the supporting review.
    pub situation: Option<SituationVerdict>,
}

pub struct RankedSources {
    pub hits: Vec<MemoryHit>,
    pub ranks: Vec<SourceRank>,
    pub reused_index: bool,
    pub routed_ranking: Option<DocumentRanking>,
}

#[derive(Clone, Copy)]
pub struct ReviewedSearch<'a> {
    pub reviews: &'a [SourceReview],
    pub limit: usize,
    pub index: Option<&'a DocumentIndex>,
}

/// Direct query routing and relevance reviews are mutually exclusive.
#[derive(Clone, Copy)]
pub enum DocumentSearch<'a> {
    Reviewed(ReviewedSearch<'a>),
    Routed {
        index: &'a DocumentIndex,
        limit: usize,
    },
}

impl<'a> From<ReviewedSearch<'a>> for DocumentSearch<'a> {
    fn from(search: ReviewedSearch<'a>) -> Self {
        Self::Reviewed(search)
    }
}

impl SqliteStore {
    /// Reopen exactly the requested receipt prefix in ledger order. Dropping
    /// just one stale member would reassign all the subsequent citation IDs.
    pub fn citation_sources(
        &self,
        occurrence: &str,
        visibility: Visibility,
        count: usize,
    ) -> Result<Vec<super::EncounterMemory>> {
        if count == 0 {
            return Ok(Vec::new());
        }
        let at = self.observation_time();
        let fields = super::fields(at);
        let observed = utc_sql(at);
        let delivered = utc_sql("e.delivered_at");
        let start = utc_sql("COALESCE(m.valid_from,m.created_at)");
        let end = utc_sql("m.valid_to");
        let reader = self.read_conn();
        let conn = reader.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {fields}, t.rank FROM turn_members t
             JOIN turn_events e USING(occurrence_id)
             JOIN memories m ON m.id=t.memory_id AND m.key=t.memory_key
                AND m.content_hash=t.delivered_hash
             WHERE t.occurrence_id=?1 AND t.rank>=0 AND t.rank<?2
               AND e.voided_at IS NULL AND t.scope_rank>=?3 AND {VIS_RANK_SQL}>=?3
               AND {observed}<={delivered} AND {start}<=?4 AND ?4<{end}
             ORDER BY t.rank"
        ))?;
        let mut rows = stmt.query(params![
            occurrence,
            count,
            visibility_rank(visibility),
            connection_cutoff(Utc::now())
        ])?;
        let mut sources = Vec::new();
        while let Some(row) = rows.next()? {
            ensure!(
                row.get::<_, usize>(6)? == sources.len(),
                "unavailable citation source"
            );
            sources.push(super::read_memory(row)?);
        }
        ensure!(sources.len() == count, "unavailable citation source");
        Ok(sources)
    }

    /// Bring an index up to date with the documents its audience can see
    /// now. The result equals a fresh [Self::document_index]. Only new and
    /// edited text is read and tokenized, and what came only from removed
    /// text is dropped. Unchanged text is recognized by its stored hash, and
    /// a row's times are worked out again only when its stored times change.
    pub fn refresh_document_index(&self, index: &mut DocumentIndex) -> Result<DocumentChanges> {
        index.recover();
        let visibility = index.visibility();
        let revision = self.recognition_revision()?;
        let rank = visibility_rank(visibility);
        let observed = self.observation_time();
        let reader = self.read_conn();
        let conn = reader.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        // Every read below sees one snapshot.
        let snapshot = conn.unchecked_transaction()?;
        let now: f64 = snapshot.query_row("SELECT julianday('now')", [], |r| r.get(0))?;
        let mut known = std::mem::take(&mut index.times);
        let mut rows = Vec::<(String, Option<blake3::Hash>, DocumentTimes)>::new();
        let mut pending = Vec::new();
        {
            let mut read = snapshot.prepare(&format!(
                "SELECT m.key, m.content_hash, {observed},
                        COALESCE(m.valid_from,m.created_at), m.valid_to
                 FROM memories m WHERE {VIS_RANK_SQL} >= ?1"
            ))?;
            let mut found = read.query(params![rank])?;
            while let Some(r) = found.next()? {
                let key: String = r.get(0)?;
                let raw = [r.get_ref(2)?, r.get_ref(3)?, r.get_ref(4)?];
                let same = |times: &DocumentTimes| {
                    times
                        .raw
                        .iter()
                        .zip(&raw)
                        .all(|(a, b)| ValueRef::from(a) == *b)
                };
                let times = known.remove(&key).filter(same).unwrap_or_else(|| {
                    pending.push(rows.len());
                    DocumentTimes {
                        raw: raw.map(Value::from),
                        enters: None,
                        leaves: None,
                        from: None,
                        to: None,
                    }
                });
                let hash = r.get_ref(1)?.as_str_or_null()?;
                let hash = hash.and_then(|h| blake3::Hash::from_hex(h).ok());
                rows.push((key, hash, times));
            }
        }
        // The same expressions the stamp and the validity filter always
        // used, now evaluated once per stored value.
        let times = format!(
            "max({}, {}), {}, julianday(COALESCE(m.valid_from,m.created_at)),
             julianday(m.valid_to)",
            utc_sql(observed),
            utc_sql("COALESCE(m.valid_from,m.created_at)"),
            utc_sql("m.valid_to"),
        );
        if pending.len() * 8 <= rows.len() {
            let sql = format!("SELECT {times} FROM memories m WHERE m.key = ?1");
            let mut read = snapshot.prepare_cached(&sql)?;
            for &i in &pending {
                let mut found = read.query(params![rows[i].0])?;
                let row = found
                    .next()?
                    .ok_or_else(|| anyhow::anyhow!("a document vanished"))?;
                work_times(&mut rows[i].2, row, 0)?;
            }
        } else {
            let place: HashMap<String, usize> =
                pending.iter().map(|&i| (rows[i].0.clone(), i)).collect();
            let mut read = snapshot.prepare(&format!(
                "SELECT m.key, {times} FROM memories m WHERE {VIS_RANK_SQL} >= ?1"
            ))?;
            let mut found = read.query(params![rank])?;
            while let Some(r) = found.next()? {
                if let Some(&i) = place.get(r.get_ref(0)?.as_str()?) {
                    work_times(&mut rows[i].2, r, 1)?;
                }
            }
        }
        let valid: Vec<usize> = (0..rows.len())
            .filter(|&i| {
                let times = &rows[i].2;
                times.from.is_some_and(|from| from <= now) && times.to.is_some_and(|to| now < to)
            })
            .collect();
        // Read the text of valid rows the index does not hold at their hash:
        // one at a time if they are few, otherwise in a single scan.
        let wanted: HashMap<&str, usize> = valid
            .iter()
            .filter(|&&i| {
                let (key, hash, _) = &rows[i];
                hash.is_none() || index.stored_hash(key) != *hash
            })
            .map(|&i| (rows[i].0.as_str(), i))
            .collect();
        let mut texts = vec![None::<String>; rows.len()];
        if wanted.len() * 8 <= valid.len() {
            let mut read =
                snapshot.prepare_cached("SELECT content FROM memories WHERE key = ?1")?;
            for (&key, &i) in &wanted {
                texts[i] = Some(read.query_row([key], |r| r.get(0))?);
            }
        } else {
            let mut read = snapshot.prepare(&format!(
                "SELECT m.key, m.content FROM memories m WHERE {VIS_RANK_SQL} >= ?1"
            ))?;
            let mut found = read.query(params![rank])?;
            while let Some(r) = found.next()? {
                if let Some(&i) = wanted.get(r.get_ref(0)?.as_str()?) {
                    texts[i] = Some(r.get(1)?);
                }
            }
        }
        ensure!(
            wanted.len() == texts.iter().flatten().count(),
            "a document vanished"
        );
        drop(wanted);
        snapshot.finish()?;
        drop(conn);

        let visible: std::collections::HashSet<&str> =
            valid.iter().map(|&i| rows[i].0.as_str()).collect();
        let gone: Vec<String> = index
            .keys()
            .filter(|key| !visible.contains(key))
            .map(str::to_owned)
            .collect();
        let mut fresh = Vec::new();
        for &i in &valid {
            let (key, hash, _) = &rows[i];
            let Some(text) = &texts[i] else {
                continue;
            };
            let (key, title, body) = super::super::document_row(key, text);
            if index.holds(key, title, body) {
                index.set_stored(key, *hash);
            } else {
                fresh.push(NewDocument {
                    key,
                    title,
                    body,
                    stored: *hash,
                });
            }
        }
        let changes = index.apply_changes(&gone, fresh)?;
        index.stamp = self.document_stamp(visibility, revision, valid.len(), &rows)?;
        index.times = rows
            .into_iter()
            .map(|(key, _, times)| (key, times))
            .collect();
        Ok(changes)
    }

    /// Prove the interval over which *all* visible records are in the index.
    /// Expired, future, undated or concurrently edited rows can disable this
    /// shortcut. The full version comparison remains authoritative then.
    fn document_stamp(
        &self,
        visibility: Visibility,
        revision: (u64, i64),
        indexed: usize,
        rows: &[(String, Option<blake3::Hash>, DocumentTimes)],
    ) -> Result<Option<DocumentStamp>> {
        if indexed == 0 || indexed != rows.len() {
            return Ok(None);
        }
        let (mut since, mut until) = (None::<&str>, None::<&str>);
        for (_, _, times) in rows {
            let (Some(enters), Some(leaves)) = (&times.enters, &times.leaves) else {
                return Ok(None);
            };
            since = since.max(Some(enters));
            until = Some(until.map_or(leaves.as_str(), |u| u.min(leaves)));
        }
        let (Some(since), Some(until)) = (since, until) else {
            return Ok(None);
        };
        if self.recognition_revision()? != revision {
            return Ok(None);
        }
        Ok(Some(DocumentStamp {
            owner: Arc::downgrade(&self.conn),
            revision,
            visibility,
            since: since.to_owned(),
            until: until.to_owned(),
        }))
    }

    /// Read the corpus once or verify an unchanged snapshot and read only
    /// selected rows. Both routes apply the same visibility and clock.
    pub fn rank_turn_sources<'a>(
        &self,
        query: &str,
        visibility: Visibility,
        before: DateTime<Utc>,
        search: impl Into<DocumentSearch<'a>>,
        prior: &[SituationOutcome],
    ) -> Result<RankedSources> {
        self.rank_turn_sources_in_session(query, visibility, before, None, search, prior)
    }

    /// A reusable corpus must describe the same prior evidence as a fresh read.
    pub fn rank_turn_sources_in_session<'a>(
        &self,
        query: &str,
        visibility: Visibility,
        before: DateTime<Utc>,
        session: Option<&str>,
        search: impl Into<DocumentSearch<'a>>,
        prior: &[SituationOutcome],
    ) -> Result<RankedSources> {
        let (reviews, limit, index) = match search.into() {
            DocumentSearch::Reviewed(s) => (Some(s.reviews), s.limit, s.index),
            DocumentSearch::Routed { index, limit } => (None, limit, Some(index)),
        };
        ensure!(
            limit > 0 && !query.trim().is_empty(),
            "document delivery needs a query and positive limit"
        );
        let observed = utc_sql(self.observation_time());
        let start = utc_sql("COALESCE(m.valid_from,m.created_at)");
        let end = utc_sql("m.valid_to");
        let cutoff = connection_cutoff(before);
        let excluded = self.excluded_turn_keys(session)?;
        let stamp = index.and_then(|i| i.stamp.as_ref()).filter(|s| {
            s.visibility == visibility
                && s.owner.ptr_eq(&Arc::downgrade(&self.conn))
                && s.since < cutoff
                && cutoff < s.until
        });
        let verified = match stamp {
            Some(s) if s.revision == self.recognition_revision()? => Some(s),
            _ => None,
        };
        let eligible = format!(
            "{VIS_RANK_SQL} >= ?1 AND {observed} < ?2
                               AND {start} <= ?2 AND ?2 < {end}"
        );
        let mut candidates = if verified.is_some() {
            Vec::new()
        } else {
            let conn = self.read_conn();
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let mut stmt = conn.prepare(&format!(
                "SELECT {MEMORY_COLUMNS} FROM memories m WHERE {eligible} ORDER BY m.key"
            ))?;
            let rows = stmt.query_map(params![visibility_rank(visibility), cutoff], |r| {
                memory_hit_from_row(r, 0)
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if !excluded.is_empty() {
            candidates.retain(|m| !excluded.contains(&m.key));
        }
        let documents = || {
            candidates
                .iter()
                .map(|m| super::super::document_row(&m.key, &m.content))
        };
        // An expired row can change IDF even if it never appears on the
        // shortlist. Without a valid stamp, verify even nonmatching rows.
        let reusable =
            index.filter(|i| verified.is_some() || i.matches_rows(documents(), visibility));
        let built;
        let mut filtered = false;
        let index = if let Some(index) = reusable {
            // A verified index needs only the exclusions, never another
            // read of every body. A prepared review over the full corpus
            // cannot be reused after the session changes term frequencies.
            if verified.is_some() && excluded.iter().any(|key| index.revision_of(key).is_some()) {
                filtered = true;
                let mut scoped = index.clone();
                let mut gone: Vec<_> = excluded.into_iter().collect();
                gone.sort_unstable();
                scoped.apply_changes(&gone, Vec::new())?;
                built = scoped;
                &built
            } else {
                index
            }
        } else {
            built = match index {
                // A copy of an index for this audience needs only the
                // changes, and scores exactly as a new index would.
                Some(stale) if stale.visibility() == visibility => {
                    let mut copy = stale.clone();
                    copy.update(documents())?;
                    copy
                }
                _ => DocumentIndex::build_scoped(documents(), visibility)?,
            };
            &built
        };
        let mut ranks = Vec::new();
        let mut routed_ranking = None;
        let selected: Vec<&str> = if let Some(reviews) = reviews {
            ranks = review_ranks(index, reviews, prior, query, limit)?;
            ranks.iter().take(limit).map(|r| r.key.as_str()).collect()
        } else {
            let ranking = DocumentRanking::for_query(query);
            routed_ranking = Some(ranking);
            index
                .search(query, limit, ranking)?
                .into_iter()
                .map(|hit| hit.key)
                .collect()
        };
        if let Some(stamp) = verified {
            // Read fresh metadata for the shortlist. Never cache a hit, a
            // feedback verdict or a delivery. Release this lock before
            // checking the primary revision (readers may share its mutex).
            {
                let reader = self.read_conn();
                let conn = reader.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
                let mut stmt = conn.prepare_cached(&format!(
                    "SELECT {MEMORY_COLUMNS} FROM memories m WHERE m.key=?3 AND {eligible}"
                ))?;
                for key in &selected {
                    candidates.extend(
                        stmt.query_row(params![visibility_rank(visibility), cutoff, key], |r| {
                            memory_hit_from_row(r, 0)
                        })
                        .optional()?,
                    );
                }
            }
            ensure!(
                self.recognition_revision()? == stamp.revision,
                Changed("memory changed during ranked read")
            );
            ensure!(candidates.len() == selected.len(), "unavailable source");
            return Ok(RankedSources {
                hits: candidates,
                ranks,
                reused_index: !filtered,
                routed_ranking,
            });
        }
        let positions: HashMap<_, _> = selected
            .into_iter()
            .enumerate()
            .map(|(rank, key)| (key, rank))
            .collect();
        candidates.retain(|m| positions.contains_key(m.key.as_str()));
        candidates.sort_unstable_by_key(|m| positions[m.key.as_str()]);
        ensure!(
            positions.len() == candidates.len(),
            "incomplete document shortlist"
        );
        drop(positions);
        Ok(RankedSources {
            hits: candidates,
            ranks,
            reused_index: reusable.is_some(),
            routed_ranking,
        })
    }

    /// Construct a caller-owned relevance review from a verified delivery.
    /// No raw query is stored in SQLite. The supplied text must match its hash.
    pub fn review_delivery(
        &self,
        occurrence: &str,
        query: &str,
        visibility: Visibility,
        judgments: &[(&str, ReviewJudgment)],
    ) -> Result<SourceReview> {
        ensure!(!judgments.is_empty(), "missing source judgments");
        let mut scope = visibility;
        let mut selected = Vec::new();
        {
            let observed = utc_sql(self.observation_time());
            let delivered = utc_sql("e.delivered_at");
            let start = utc_sql("COALESCE(m.valid_from,m.created_at)");
            let end = utc_sql("m.valid_to");
            let conn = self.read_conn();
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let mut stmt = conn.prepare(&format!(
                "SELECT m.key, m.content, t.scope_rank, {VIS_RANK_SQL} FROM turn_members t
                 JOIN turn_events e USING(occurrence_id)
                 JOIN memories m ON m.id=t.memory_id AND m.key=t.memory_key
                    AND m.content_hash=t.delivered_hash
                 WHERE t.occurrence_id=?1 AND e.query_hash=?2 AND e.voided_at IS NULL
                   AND t.scope_rank IS NOT NULL AND {observed} <= {delivered}
                   AND {start} <= ?3 AND ?3 < {end}"
            ))?;
            let mut rows = stmt.query(params![
                occurrence,
                crate::hash_query(query),
                connection_cutoff(Utc::now())
            ])?;
            while let Some(row) = rows.next()? {
                let key: String = row.get(0)?;
                if judgments.iter().any(|(k, _)| *k == key) {
                    scope = scope
                        .min(stored_visibility(row.get(2)?))
                        .min(stored_visibility(row.get(3)?));
                    selected.push((key, row.get::<_, String>(1)?));
                }
            }
        }
        ensure!(
            selected.len() == judgments.len(),
            "review must name distinct, current sources from the original query and delivery"
        );
        let index = DocumentIndex::build_scoped(
            selected
                .iter()
                .map(|(k, s)| super::super::document_row(k, s)),
            scope,
        )?;
        let mut review = index.review(occurrence, query, scope, judgments.iter().copied())?;
        review.receipt_bound = true;
        Ok(review)
    }

    /// A content digest alone cannot distinguish an edit and restoration.
    /// Validate before indexing the questions, including prepared reviews.
    /// The delivery guard permanently retires this link on an edit.
    pub fn current_reviews(
        &self,
        reviews: &[SourceReview],
        visibility: Visibility,
    ) -> Result<Option<Vec<SourceReview>>> {
        let ids: Vec<_> = reviews
            .iter()
            .filter(|r| r.receipt_bound && r.visibility.allows(visibility))
            .map(|r| r.id.as_str())
            .collect();
        if ids.is_empty() {
            return Ok(None);
        }
        let reader = self.read_conn();
        let conn = reader.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT t.occurrence_id, t.memory_key FROM turn_members t
             JOIN turn_events e USING(occurrence_id)
             JOIN memories m ON m.id=t.memory_id AND m.key=t.memory_key AND m.content_hash=t.delivered_hash
             WHERE t.occurrence_id IN (SELECT value FROM json_each(?1))
               AND e.voided_at IS NULL AND t.scope_rank>=?2 AND {VIS_RANK_SQL}>=?2"
        ))?;
        let mut live = HashMap::<String, std::collections::HashSet<String>>::new();
        let mut rows = stmt.query(params![
            serde_json::to_string(&ids)?,
            visibility_rank(visibility)
        ])?;
        while let Some(row) = rows.next()? {
            live.entry(row.get(0)?).or_default().insert(row.get(1)?);
        }
        let keep = |r: &SourceReview, key: &str| {
            !r.receipt_bound
                || !r.visibility.allows(visibility)
                || live.get(&r.id).is_some_and(|keys| keys.contains(key))
        };
        if reviews.iter().all(|r| r.sources.keys().all(|k| keep(r, k))) {
            return Ok(None);
        }
        let mut checked = reviews.to_vec();
        for (r, old) in checked.iter_mut().zip(reviews) {
            r.sources.retain(|k, _| keep(old, k));
        }
        checked.retain(|r| !r.sources.is_empty());
        Ok(Some(checked))
    }
}

fn review_ranks(
    index: &DocumentIndex,
    reviews: &[SourceReview],
    prior: &[SituationOutcome],
    query: &str,
    limit: usize,
) -> Result<Vec<SourceRank>> {
    let reviewed = index.with_reviews(reviews)?;
    let reports: HashMap<_, _> = prior
        .iter()
        .map(|p| (p.memory.key.as_str(), p.verdict()))
        .collect();
    let ranks: Vec<_> = reviewed
        .search_with_guard(query, usize::MAX, |key| {
            matches!(
                reports.get(key),
                Some(SituationVerdict::Rejected | SituationVerdict::Contested)
            )
        })?
        .into_iter()
        .filter(|h| h.rank <= limit || h.passage_rank <= limit)
        .map(|h| SourceRank {
            key: h.key.to_owned(),
            rank: h.rank,
            passage_rank: h.passage_rank,
            score: h.score,
            passage_score: h.passage_score,
            support: h.support.into_iter().map(ReviewReference::from).collect(),
            rejection: h.rejection.map(ReviewReference::from),
            situation: reports.get(h.key).copied(),
        })
        .collect();
    Ok(ranks)
}

#[cfg(test)]
#[path = "document_refresh_tests.rs"]
mod document_refresh_tests;
