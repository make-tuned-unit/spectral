//! Bridge live, scoped rows and the conversation index. Every selected
//! message is read again at the caller's clearance and clock.
use super::dialogue::{dialogue_end, dialogue_start};
use super::{connection_cutoff, parse_store_time, visibility_rank, SqliteStore, VIS_RANK_SQL};
use crate::document::{
    ConversationChanges, ConversationIndex, ConversationMatch, Embedder, KnownRow,
};
use crate::sqlite_store::CHANGE_LOG;
use crate::MemoryHit;
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::params;
use rusqlite::types::{Value, ValueRef};
use spectral_core::visibility::Visibility;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};

/// The interval over which the same rows stay eligible at this revision.
/// The weak identity keeps another database with equal counters from matching.
#[derive(Clone)]
pub(crate) struct ConversationStamp {
    owner: Weak<Mutex<rusqlite::Connection>>,
    revision: (u64, i64),
    since: Option<String>,
    until: Option<String>,
}

/// Live messages in ranking order, with the reason each was selected.
pub struct ConversationHits {
    pub hits: Vec<MemoryHit>,
    pub matches: Vec<ConversationMatch>,
    /// False if the supplied index no longer described the visible records
    /// and this search brought a copy up to date.
    pub reused_index: bool,
}

/// What a row's stored times work out to: when it was observed, and the
/// moments it enters and leaves validity, normalized for comparison. These
/// depend only on the three stored values in `raw`.
#[derive(Clone)]
pub(crate) struct RowTimes {
    raw: [Value; 3],
    at: Option<DateTime<Utc>>,
    enters: Option<String>,
    leaves: Option<String>,
}

/// Fill in times from the three columns starting at `at`.
fn work(times: &mut RowTimes, r: &rusqlite::Row<'_>, at: usize) -> Result<()> {
    times.at = r.get_ref(at)?.as_str_or_null()?.and_then(parse_store_time);
    // An unreadable time is null, and such a row is never valid.
    times.enters = r.get(at + 1)?;
    times.leaves = r.get(at + 2)?;
    Ok(())
}

/// A row the audience can see, valid or not.
struct Scanned {
    key: String,
    episode: Option<String>,
    hash: Option<blake3::Hash>,
    times: RowTimes,
}

impl SqliteStore {
    /// Index every message visible to this audience and valid at `before`.
    pub fn conversation_index(
        &self,
        visibility: Visibility,
        before: DateTime<Utc>,
        embedder: Option<Arc<dyn Embedder>>,
    ) -> Result<ConversationIndex> {
        let mut index = ConversationIndex::empty(visibility, embedder);
        self.refresh_conversation_index(&mut index, before)?;
        Ok(index)
    }

    /// Bring an index up to date with the records its audience can see at
    /// `before`. The result equals a fresh index. Only new and edited text
    /// is read and tokenized, and what came only from removed text is
    /// dropped. Unchanged text is recognized by its stored hash.
    pub fn refresh_conversation_index(
        &self,
        index: &mut ConversationIndex,
        before: DateTime<Utc>,
    ) -> Result<ConversationChanges> {
        let visibility = index.visibility();
        let cutoff = connection_cutoff(before);
        if self.describes(index, visibility, &cutoff)? {
            return Ok(index.unchanged());
        }
        if let Some(changes) = self.refresh_from_log(index, visibility, &cutoff)? {
            return Ok(changes);
        }
        let revision = self.recognition_revision()?;
        let observed = self.observation_time();
        let (from, start) = (
            dialogue_start(observed),
            dialogue_start("COALESCE(m.valid_from,m.created_at)"),
        );
        let end = dialogue_end("m.valid_to");
        let rank = visibility_rank(visibility);
        let reader = self.read_conn();
        let conn = reader.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        // Every read below sees one snapshot.
        let snapshot = conn.unchecked_transaction()?;
        // A row's times depend only on its stored columns, so an unchanged
        // row keeps what the index worked out before.
        let mut known = std::mem::take(&mut index.times);
        let mut scanned = Vec::<Scanned>::new();
        let mut pending = Vec::new();
        {
            let mut read = snapshot.prepare(&format!(
                "SELECT m.key, m.episode_id, m.content_hash, {observed},
                        COALESCE(m.valid_from,m.created_at), m.valid_to
                 FROM memories m WHERE {VIS_RANK_SQL} >= ?1"
            ))?;
            let mut rows = read.query(params![rank])?;
            while let Some(r) = rows.next()? {
                let key: String = r.get(0)?;
                let raw = [r.get_ref(3)?, r.get_ref(4)?, r.get_ref(5)?];
                let same = |times: &RowTimes| {
                    times
                        .raw
                        .iter()
                        .zip(&raw)
                        .all(|(a, b)| ValueRef::from(a) == *b)
                };
                let times = known.remove(&key).filter(same).unwrap_or_else(|| {
                    pending.push(scanned.len());
                    RowTimes {
                        raw: raw.map(Value::from),
                        at: None,
                        enters: None,
                        leaves: None,
                    }
                });
                let hash = r.get_ref(2)?.as_str_or_null()?;
                scanned.push(Scanned {
                    key,
                    episode: r.get(1)?,
                    hash: hash.and_then(|h| blake3::Hash::from_hex(h).ok()),
                    times,
                });
            }
        }
        // Work out the times of new and changed rows: one at a time if they
        // are few, otherwise in a single scan.
        let times = format!("{observed}, max({from}, {start}), {end}");
        if pending.len() * 8 <= scanned.len() {
            let sql = format!("SELECT {times} FROM memories m WHERE m.key = ?1");
            let mut read = snapshot.prepare_cached(&sql)?;
            for &i in &pending {
                let mut rows = read.query(params![scanned[i].key])?;
                let row = rows
                    .next()?
                    .ok_or_else(|| anyhow::anyhow!("a message vanished"))?;
                work(&mut scanned[i].times, row, 0)?;
            }
        } else {
            let place: HashMap<String, usize> = pending
                .iter()
                .map(|&i| (scanned[i].key.clone(), i))
                .collect();
            let mut read = snapshot.prepare(&format!(
                "SELECT m.key, {times} FROM memories m WHERE {VIS_RANK_SQL} >= ?1"
            ))?;
            let mut rows = read.query(params![rank])?;
            while let Some(r) = rows.next()? {
                if let Some(&i) = place.get(r.get_ref(0)?.as_str()?) {
                    work(&mut scanned[i].times, r, 1)?;
                }
            }
        }
        // Rows enter at the later of observation and validity, and leave
        // when they expire. Nothing changes between two such moments.
        let (mut since, mut until) = (None::<String>, None::<String>);
        let mut valid = Vec::new();
        for (i, row) in scanned.iter().enumerate() {
            let (enters, leaves) = (row.times.enters.as_deref(), row.times.leaves.as_deref());
            for moment in [enters, leaves].into_iter().flatten() {
                if moment <= &*cutoff {
                    if !since.as_deref().is_some_and(|t| moment <= t) {
                        since = Some(moment.to_owned());
                    }
                } else if !until.as_deref().is_some_and(|t| t <= moment) {
                    until = Some(moment.to_owned());
                }
            }
            let cutoff = Some(&*cutoff);
            if enters.is_some() && enters <= cutoff && cutoff < leaves {
                valid.push(i);
            }
        }
        // Read the text of rows the index does not hold at their hash: one
        // at a time if they are few, otherwise in a single scan.
        let mut texts = vec![None::<String>; scanned.len()];
        let wanted: Vec<usize> = {
            let held = index.digests();
            let unheld = |&&i: &&usize| {
                let row = &scanned[i];
                row.hash.is_none() || held.get(row.key.as_str()) != row.hash.as_ref()
            };
            valid.iter().filter(unheld).copied().collect()
        };
        if wanted.len() * 8 <= valid.len() {
            let mut read =
                snapshot.prepare_cached("SELECT content FROM memories WHERE key = ?1")?;
            for &i in &wanted {
                texts[i] = Some(read.query_row(params![scanned[i].key], |r| r.get(0))?);
            }
        } else {
            let place: HashMap<&str, usize> = wanted
                .iter()
                .map(|&i| (scanned[i].key.as_str(), i))
                .collect();
            let mut read = snapshot.prepare(&format!(
                "SELECT m.key, m.content FROM memories m WHERE {VIS_RANK_SQL} >= ?1"
            ))?;
            let mut rows = read.query(params![rank])?;
            while let Some(r) = rows.next()? {
                if let Some(&i) = place.get(r.get_ref(0)?.as_str()?) {
                    texts[i] = Some(r.get(1)?);
                }
            }
        }
        anyhow::ensure!(
            wanted.iter().all(|&i| texts[i].is_some()),
            "a message vanished"
        );
        snapshot.finish()?;
        drop(conn);
        let rows = valid.iter().map(|&i| {
            let (row, text) = (&scanned[i], texts[i].as_deref());
            KnownRow {
                key: &row.key,
                conversation: row.episode.as_deref(),
                at: row.times.at,
                // A row read again is indexed by its text, not its stored hash.
                digest: match text {
                    Some(text) => blake3::hash(text.as_bytes()),
                    None => row.hash.expect("unread rows have a hash"),
                },
                text,
            }
        });
        let changes = index.apply(rows.collect())?;
        index.times = scanned
            .into_iter()
            .map(|row| (row.key, row.times))
            .collect();
        if self.recognition_revision()? == revision {
            index.stamp = Some(ConversationStamp {
                owner: Arc::downgrade(&self.conn),
                revision,
                since,
                until,
            });
        }
        Ok(changes)
    }

    /// Read again only the rows whose keys this connection changed since the
    /// index was stamped, if it remembers all of them and no other handle
    /// wrote. `None` leaves the index untouched for a full refresh.
    fn refresh_from_log(
        &self,
        index: &mut ConversationIndex,
        visibility: Visibility,
        cutoff: &str,
    ) -> Result<Option<ConversationChanges>> {
        let Some(stamp) = index.stamp.clone() else {
            return Ok(None);
        };
        if index.visibility() != visibility
            || !stamp.owner.ptr_eq(&Arc::downgrade(&self.conn))
            || stamp.since.as_deref().is_some_and(|t| cutoff < t)
            || stamp.until.as_deref().is_some_and(|t| t <= cutoff)
        {
            return Ok(None);
        }
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        if conn.is_readonly(rusqlite::MAIN_DB)? {
            return Ok(None);
        }
        let external = |conn: &rusqlite::Connection| -> Result<i64> {
            Ok(conn
                .prepare_cached("PRAGMA data_version")?
                .query_row([], |r| r.get(0))?)
        };
        let (from, to): (u64, u64) = (
            stamp.revision.0,
            conn.prepare_cached("SELECT n FROM temp.recognition_changes")?
                .query_row([], |r| r.get(0))?,
        );
        if external(&conn)? != stamp.revision.1 || to <= from || to - from > CHANGE_LOG {
            return Ok(None);
        }
        let mut keys = Vec::new();
        {
            let mut read = conn.prepare_cached(
                "SELECT key, old_key FROM temp.memory_changes WHERE n > ?1 AND n <= ?2",
            )?;
            let mut rows = read.query(params![from, to])?;
            let mut logged = 0;
            while let Some(r) = rows.next()? {
                logged += 1;
                keys.push(r.get::<_, String>(0)?);
                keys.extend(r.get::<_, Option<String>>(1)?);
            }
            if logged != to - from {
                return Ok(None);
            }
        }
        let changed: HashSet<&str> = keys.iter().map(String::as_str).collect();
        // Past this share of a large index, one scan of every row costs less.
        if changed.len() * 8 > index.len().max(512) {
            return Ok(None);
        }
        let held = index.held(&changed);
        let observed = self.observation_time();
        let (start, valid_from) = (
            dialogue_start(observed),
            dialogue_start("COALESCE(m.valid_from,m.created_at)"),
        );
        let end = dialogue_end("m.valid_to");
        let mut read = conn.prepare_cached(&format!(
            "SELECT m.episode_id, m.content_hash, {observed},
                    COALESCE(m.valid_from,m.created_at), m.valid_to,
                    {observed}, max({start}, {valid_from}), {end}, {VIS_RANK_SQL} >= ?2
             FROM memories m WHERE m.key = ?1"
        ))?;
        let mut text = conn.prepare_cached("SELECT content FROM memories WHERE key = ?1")?;
        let rank = visibility_rank(visibility);
        let (mut since, mut until) = (stamp.since, stamp.until);
        // Per changed key: its row and text if it is valid now, and its times
        // if the audience can see it.
        let mut found = Vec::new();
        for &key in &changed {
            let mut rows = read.query(params![key, rank])?;
            let Some(r) = rows.next()?.filter(|r| r.get(8).unwrap_or(false)) else {
                found.push((key, None, None));
                continue;
            };
            let mut times = RowTimes {
                raw: [r.get_ref(2)?, r.get_ref(3)?, r.get_ref(4)?].map(Value::from),
                at: None,
                enters: None,
                leaves: None,
            };
            work(&mut times, r, 5)?;
            let (enters, leaves) = (times.enters.as_deref(), times.leaves.as_deref());
            for moment in [enters, leaves].into_iter().flatten() {
                if moment <= cutoff {
                    if !since.as_deref().is_some_and(|t| moment <= t) {
                        since = Some(moment.to_owned());
                    }
                } else if !until.as_deref().is_some_and(|t| t <= moment) {
                    until = Some(moment.to_owned());
                }
            }
            let valid = enters.is_some() && enters <= Some(cutoff) && Some(cutoff) < leaves;
            let row = if valid {
                let episode: Option<String> = r.get(0)?;
                let hash = r.get_ref(1)?.as_str_or_null()?;
                let hash = hash.and_then(|h| blake3::Hash::from_hex(h).ok());
                let unheld = hash.is_none() || held.get(key).map(|h| h.1) != hash;
                let content = if unheld {
                    Some(text.query_row(params![key], |r| r.get::<_, String>(0))?)
                } else {
                    None
                };
                Some((episode, hash, content))
            } else {
                None
            };
            found.push((key, Some(times), row));
        }
        drop((read, text));
        // A commit by another handle while reading: start over in full.
        if external(&conn)? != stamp.revision.1 {
            return Ok(None);
        }
        drop(conn);
        let rows = found.iter().filter_map(|(key, times, row)| {
            let (episode, hash, content) = row.as_ref()?;
            Some(KnownRow {
                key,
                conversation: episode.as_deref(),
                at: times.as_ref().and_then(|t| t.at),
                // A row read again is indexed by its text, not its stored hash.
                digest: match content {
                    Some(text) => blake3::hash(text.as_bytes()),
                    None => hash.expect("unread rows have a hash"),
                },
                text: content.as_deref(),
            })
        });
        let changes = index.apply_changes(&held, rows.collect())?;
        for (key, times, _) in found {
            match times {
                Some(times) => index.times.insert(key.to_owned(), times),
                None => index.times.remove(key),
            };
        }
        index.stamp = Some(ConversationStamp {
            owner: stamp.owner,
            revision: (to, stamp.revision.1),
            since,
            until,
        });
        Ok(Some(changes))
    }

    fn describes(
        &self,
        index: &ConversationIndex,
        visibility: Visibility,
        cutoff: &str,
    ) -> Result<bool> {
        let Some(stamp) = &index.stamp else {
            return Ok(false);
        };
        Ok(index.visibility() == visibility
            && stamp.owner.ptr_eq(&Arc::downgrade(&self.conn))
            && !stamp.since.as_deref().is_some_and(|t| cutoff < t)
            && !stamp.until.as_deref().is_some_and(|t| t <= cutoff)
            && stamp.revision == self.recognition_revision()?)
    }

    /// Search messages and read the selected ones. A supplied index is used
    /// only if it still describes exactly the records visible at `before`.
    pub fn conversation_hits(
        &self,
        index: Option<&ConversationIndex>,
        query: &str,
        visibility: Visibility,
        before: DateTime<Utc>,
        max_messages: usize,
        max_bytes: usize,
    ) -> Result<ConversationHits> {
        let revision = self.recognition_revision()?;
        let cutoff = connection_cutoff(before);
        let reused = match index {
            Some(index) if self.describes(index, visibility, &cutoff)? => Some(index),
            _ => None,
        };
        let updated;
        let index = match reused {
            Some(index) => index,
            None => {
                // Start from what the caller has. Another audience's index
                // is never a starting point.
                let mut copy = match index {
                    Some(index) if index.visibility() == visibility => index.clone(),
                    Some(index) => {
                        let mut empty =
                            ConversationIndex::empty(visibility, index.embedder.clone());
                        empty.speaker_cue = index.speaker_cue;
                        empty.date_cue = index.date_cue;
                        empty
                    }
                    None => ConversationIndex::empty(visibility, None),
                };
                self.refresh_conversation_index(&mut copy, before)?;
                updated = copy;
                &updated
            }
        };
        let matches = index.search(query, max_messages, max_bytes)?;
        let keys: Vec<_> = matches.iter().map(|m| m.key.as_str()).collect();
        Ok(ConversationHits {
            hits: self.promoted_review_hits(&keys, visibility, before, revision)?,
            matches,
            reused_index: reused.is_some(),
        })
    }
}

#[cfg(test)]
#[path = "conversation_log_tests.rs"]
mod log_tests;
