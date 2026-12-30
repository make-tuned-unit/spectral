//! Bridge live, scoped rows and the conversation index. Every selected
//! message is read again at the caller's clearance and clock.
use super::dialogue::{dialogue_end, dialogue_start};
use super::{
    connection_cutoff, fields, parse_store_time, plain_utc, read_memory, visibility_rank, Changed,
    EncounterMemory, SqliteStore, VIS_RANK_SQL,
};
use crate::document::{
    Body, ConstellationHit, ConversationChanges, ConversationIndex, ConversationMatch,
    ConversationQuery, Embedder, KnownRow,
};
use crate::sqlite_store::VALID_TO_SENTINEL;
use crate::MemoryHit;
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::types::{Value, ValueRef};
use rusqlite::{params, OptionalExtension};
use spectral_core::visibility::Visibility;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Bound::{Excluded, Included, Unbounded};
use std::sync::{Arc, Mutex, Weak};

/// The interval over which the same rows stay eligible at this revision.
/// The weak identity keeps another database with equal counters from matching.
#[derive(Clone)]
pub(crate) struct ConversationStamp {
    owner: Weak<Mutex<rusqlite::Connection>>,
    revision: (u64, i64, u64),
    since: Option<String>,
    until: Option<String>,
    floor: String,
    boundaries: BTreeMap<String, HashSet<String>>,
}

impl ConversationStamp {
    // Allow nearby requests to arrive out of order.
    fn history_floor(before: DateTime<Utc>) -> String {
        connection_cutoff(
            before
                .checked_sub_signed(chrono::Duration::minutes(5))
                .unwrap_or(before),
        )
    }

    fn track(&mut self, key: &str, times: &RowTimes, end: &str) {
        for t in times.moments() {
            if t > self.floor.as_str() && t != end {
                self.boundaries
                    .entry(t.to_owned())
                    .or_default()
                    .insert(key.to_owned());
            }
        }
    }

    fn untrack(&mut self, key: &str, times: &RowTimes) {
        for t in times.moments() {
            if let Some(keys) = self.boundaries.get_mut(t) {
                keys.remove(key);
                if keys.is_empty() {
                    self.boundaries.remove(t);
                }
            }
        }
    }

    fn interval(&mut self, cutoff: &str, end: &str) {
        // Only discard old crossings after applying them to the index.
        if let Some(floor) = parse_store_time(cutoff).map(Self::history_floor) {
            if floor > self.floor {
                self.floor = floor;
                while self
                    .boundaries
                    .first_key_value()
                    .is_some_and(|(t, _)| t <= &self.floor)
                {
                    self.boundaries.pop_first();
                }
            }
        }
        let mut past = self
            .boundaries
            .range::<str, _>((Unbounded, Included(cutoff)));
        let mut future = self
            .boundaries
            .range::<str, _>((Excluded(cutoff), Unbounded));
        self.since = Some(past.next_back().map_or(&self.floor, |(t, _)| t).clone());
        self.until = Some(
            future
                .next()
                .map_or(end, |(t, _)| t.as_str().min(end))
                .to_owned(),
        );
    }
}

/// Live messages in ranking order, with the reason each was selected.
pub struct ConversationHits {
    pub hits: Vec<MemoryHit>,
    pub matches: Vec<ConversationMatch>,
    /// False if the supplied index no longer described the visible records
    /// and this search brought a copy up to date.
    pub reused_index: bool,
}

/// One inspected prior record with a matching cognitive action profile.
#[derive(Debug, Clone, PartialEq)]
pub struct StructuralAnalogy {
    pub memory: EncounterMemory,
    /// Symmetric cognitive profile similarity in [0, 1].
    pub similarity: f64,
    pub action_type: spectral_core::cognitive::ActionType,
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

impl RowTimes {
    /// Nothing worked out yet.
    fn of(raw: [ValueRef<'_>; 3]) -> Self {
        Self {
            raw: raw.map(Value::from),
            at: None,
            enters: None,
            leaves: None,
        }
    }

    /// Work out times in the forms this store writes, as SQLite would. Any
    /// other form returns false and is left for [work].
    fn work_plain(&mut self) -> bool {
        let [Value::Text(observed), Value::Text(start), Value::Text(end)] = &self.raw else {
            return false;
        };
        let plain = |time: &str| plain_utc(time.as_bytes());
        let (Some(from), Some(leaves)) = (plain(observed), plain(end)) else {
            return false;
        };
        let start = if start == observed {
            None
        } else {
            match plain(start) {
                None => return false,
                start => start,
            }
        };
        self.at = parse_store_time(observed);
        self.enters = start.max(Some(from));
        self.leaves = Some(leaves);
        true
    }

    fn moments(&self) -> impl Iterator<Item = &str> {
        self.enters.iter().chain(&self.leaves).map(String::as_str)
    }

    fn valid_at(&self, cutoff: &str) -> bool {
        let (enters, leaves) = (self.enters.as_deref(), self.leaves.as_deref());
        enters.is_some() && enters <= Some(cutoff) && Some(cutoff) < leaves
    }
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
    /// Track episode-only moves once an index actually depends on the
    /// grouping. Keep them out of the content revision and the text log.
    /// A rollback restores both counters. External writes use data_version.
    fn conversation_revision(&self, start_tracking: bool) -> Result<(u64, i64, u64)> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        if start_tracking && !conn.is_readonly(rusqlite::MAIN_DB)? {
            conn.execute_batch(
                "CREATE TEMP TRIGGER IF NOT EXISTS conversation_move
                 AFTER UPDATE OF episode_id ON main.memories
                 WHEN OLD.episode_id IS NOT NEW.episode_id AND OLD.content IS NEW.content
                 BEGIN UPDATE recognition_changes SET layout=layout+1; END;",
            )?;
        }
        Self::projection_revision(&conn)
    }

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

    /// Like [`Self::conversation_index`], persisting per-memory vectors in the
    /// local `memory_vectors` table keyed by `(memory_id, model_id, content_hash)`.
    /// Only visible, clock-valid messages are ever read from cache or passed to
    /// `embedder`. Read-only stores read cached vectors without mutating disk.
    pub fn conversation_index_cached(
        &self,
        visibility: Visibility,
        before: DateTime<Utc>,
        model_id: &str,
        embedder: Arc<dyn Embedder>,
    ) -> Result<ConversationIndex> {
        anyhow::ensure!(!model_id.trim().is_empty(), "model_id must not be empty");
        let mut index = ConversationIndex::empty(visibility, Some(embedder));
        index.embedder_model_id = Some(model_id.to_owned());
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
        let revision = self.conversation_revision(true)?;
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
        index.stamp = None;
        let mut known = std::mem::take(&mut index.times);
        let mut scanned = Vec::<Scanned>::new();
        let mut texts = Vec::<Option<String>>::new();
        let mut pending = Vec::new();
        // An empty index lacks every text, so this scan can bring them too.
        let everything = index.len() == 0;
        {
            let text = if everything { ", m.content" } else { "" };
            let mut read = snapshot.prepare(&format!(
                "SELECT m.key, m.episode_id, m.content_hash, {observed},
                        COALESCE(m.valid_from,m.created_at), m.valid_to{text}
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
                    let mut times = RowTimes::of(raw);
                    if !times.work_plain() {
                        pending.push(scanned.len());
                    }
                    times
                });
                let read_now = everything && times.valid_at(&cutoff);
                texts.push(read_now.then(|| r.get(6)).transpose()?);
                // It only says whether the index holds this text already.
                let hash = r.get_ref(2)?.as_str_or_null()?.filter(|_| !everything);
                scanned.push(Scanned {
                    key,
                    episode: r.get(1)?,
                    hash: hash.and_then(|h| blake3::Hash::from_hex(h).ok()),
                    times,
                });
            }
        }
        // Work out the other times of new and changed rows: one at a time if
        // they are few, otherwise in a single scan.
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
        let sentinel = plain_utc(VALID_TO_SENTINEL.as_bytes()).expect("UTC sentinel");
        let mut stamp = ConversationStamp {
            owner: Arc::downgrade(&self.conn),
            revision,
            since: None,
            until: None,
            floor: ConversationStamp::history_floor(before),
            boundaries: BTreeMap::new(),
        };
        let mut valid = Vec::new();
        for (i, row) in scanned.iter().enumerate() {
            stamp.track(&row.key, &row.times, &sentinel);
            for moment in row.times.moments() {
                if moment <= &*cutoff {
                    if !stamp.since.as_deref().is_some_and(|t| moment <= t) {
                        stamp.since = Some(moment.to_owned());
                    }
                } else if !stamp.until.as_deref().is_some_and(|t| t <= moment) {
                    stamp.until = Some(moment.to_owned());
                }
            }
            if row.times.valid_at(&cutoff) {
                valid.push(i);
            }
        }
        // Rows the index does not hold at their hash need their text. Read
        // what is missing: one at a time if few, otherwise in a single scan.
        let wanted: Vec<usize> = {
            let held = index.digests();
            let unheld = |&&i: &&usize| {
                let row = &scanned[i];
                row.hash.is_none() || held.get(row.key.as_str()) != row.hash.as_ref()
            };
            valid.iter().filter(unheld).copied().collect()
        };
        let unread = wanted.iter().filter(|&&i| texts[i].is_none()).copied();
        let unread: Vec<usize> = unread.collect();
        if unread.len() * 8 <= valid.len() {
            let mut read =
                snapshot.prepare_cached("SELECT content FROM memories WHERE key = ?1")?;
            for i in unread {
                texts[i] = Some(read.query_row(params![scanned[i].key], |r| r.get(0))?);
            }
        } else {
            let place: HashMap<&str, usize> = unread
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
        let mut cached_vectors: HashMap<usize, Vec<f32>> = HashMap::new();
        if let (Some(model_id), Some(embedder)) = (
            index.embedder_model_id.as_deref(),
            index.embedder.as_deref(),
        ) {
            if !wanted.is_empty() {
                let items: Vec<(&str, &str, blake3::Hash)> = wanted
                    .iter()
                    .map(|&i| {
                        let text = texts[i].as_deref().expect("checked");
                        (scanned[i].key.as_str(), text, blake3::hash(text.as_bytes()))
                    })
                    .collect();
                let resolved =
                    self.resolve_cached_vectors(model_id, embedder, index, revision, &items)?;
                for (&i, vec) in wanted.iter().zip(resolved) {
                    if let Some(v) = vec {
                        cached_vectors.insert(i, v);
                    }
                }
            }
        }
        let rows = valid.iter().map(|&i| {
            let (row, text) = (&scanned[i], texts[i].as_deref());
            KnownRow {
                key: &row.key,
                conversation: row.episode.as_deref(),
                at: row.times.at,
                // A row read again is indexed by its text, not its stored hash.
                body: match text {
                    Some(text) => Body::Text(text),
                    None => Body::Held(row.hash.expect("unread rows have a hash")),
                },
                vector: cached_vectors.remove(&i),
            }
        });
        let changes = index.apply(rows.collect())?;
        index.times = scanned
            .into_iter()
            .map(|row| (row.key, row.times))
            .collect();
        if self.conversation_revision(false)? == revision {
            index.stamp = Some(stamp);
        }
        Ok(changes)
    }

    /// Only logged rows and rows crossed by the clock can have changed.
    /// `None` leaves the index untouched for a full refresh.
    fn refresh_from_log(
        &self,
        index: &mut ConversationIndex,
        visibility: Visibility,
        cutoff: &str,
    ) -> Result<Option<ConversationChanges>> {
        let Some(stamp) = &index.stamp else {
            return Ok(None);
        };
        let sentinel = plain_utc(VALID_TO_SENTINEL.as_bytes()).expect("UTC sentinel");
        // Any point in the stamped interval describes the old rows.
        let old = stamp
            .since
            .as_deref()
            .unwrap_or(&stamp.floor)
            .max(&stamp.floor);
        if index.visibility() != visibility
            || !stamp.owner.ptr_eq(&Arc::downgrade(&self.conn))
            || cutoff < stamp.floor.as_str()
            || old.max(cutoff) >= sentinel.as_str()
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
        let from = stamp.revision.0;
        let (to, version, layout) = Self::projection_revision(&conn)?;
        if version != stamp.revision.1 || layout != stamp.revision.2 {
            return Ok(None);
        }
        let keys = if from == to {
            Vec::new()
        } else {
            let Some(keys) = Self::changed_keys(&conn, from, to)? else {
                return Ok(None);
            };
            keys
        };
        // Both entry and expiry take effect at the boundary itself.
        let crossed = (Excluded(old.min(cutoff)), Included(old.max(cutoff)));
        let crossed = stamp
            .boundaries
            .range::<str, _>(crossed)
            .flat_map(|(_, group)| group.iter().cloned());
        // Stop before a large clock step turns into many single-row reads.
        let mut changed = HashSet::new();
        for key in keys.into_iter().chain(crossed) {
            changed.insert(key);
            if changed.len() > index.len().max(512) / 8 {
                return Ok(None);
            }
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
        // Per changed key: its row and text if it is valid now, and its times
        // if the audience can see it.
        let mut found = Vec::new();
        for key in changed.iter().map(String::as_str) {
            let mut rows = read.query(params![key, rank])?;
            let Some(r) = rows.next()?.filter(|r| r.get(8).unwrap_or(false)) else {
                found.push((key, None, None));
                continue;
            };
            let mut times = RowTimes::of([r.get_ref(2)?, r.get_ref(3)?, r.get_ref(4)?]);
            work(&mut times, r, 5)?;
            let valid = times.valid_at(cutoff);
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
        let mut cached_vectors: HashMap<usize, Vec<f32>> = HashMap::new();
        if let (Some(model_id), Some(embedder)) = (
            index.embedder_model_id.as_deref(),
            index.embedder.as_deref(),
        ) {
            let unheld_indices: Vec<usize> = found
                .iter()
                .enumerate()
                .filter_map(|(idx, (_, _, row))| {
                    row.as_ref()
                        .and_then(|(_, _, content)| content.as_ref().map(|_| idx))
                })
                .collect();
            if !unheld_indices.is_empty() {
                let items: Vec<(&str, &str, blake3::Hash)> = unheld_indices
                    .iter()
                    .map(|&idx| {
                        let (key, _, row) = &found[idx];
                        let text = row.as_ref().unwrap().2.as_deref().unwrap();
                        (*key, text, blake3::hash(text.as_bytes()))
                    })
                    .collect();
                let resolved = self.resolve_cached_vectors(
                    model_id,
                    embedder,
                    index,
                    (to, version, layout),
                    &items,
                )?;
                for (idx, vec) in unheld_indices.into_iter().zip(resolved) {
                    if let Some(v) = vec {
                        cached_vectors.insert(idx, v);
                    }
                }
            }
        }
        // A small step back should undo a suffix even after a batch of saves.
        let mut valid: Vec<_> = (0..found.len()).filter(|&i| found[i].2.is_some()).collect();
        valid.sort_unstable_by_key(|&i| {
            let (key, times, _) = &found[i];
            (times.as_ref().and_then(|t| t.enters.as_deref()), *key)
        });
        let rows = valid.into_iter().map(|idx| {
            let (key, times, row) = &found[idx];
            let (episode, hash, content) = row.as_ref().expect("valid row");
            KnownRow {
                key,
                conversation: episode.as_deref(),
                at: times.as_ref().and_then(|t| t.at),
                // A row read again is indexed by its text, not its stored hash.
                body: match content {
                    Some(text) => Body::Text(text),
                    None => Body::Held(hash.expect("unread rows have a hash")),
                },
                vector: cached_vectors.remove(&idx),
            }
        });
        // Applying the patch invalidates the stamp. Keep its tree without
        // copying it, and restore the proof if tokenization fails.
        let mut stamp = index.stamp.take().expect("checked");
        let changes = match index.apply_changes(&held, rows.collect()) {
            Ok(changes) => changes,
            Err(e) => {
                index.stamp = Some(stamp);
                return Err(e);
            }
        };
        for (key, times, _) in found {
            if let (Some(old), Some(new)) = (index.times.get(key), &times) {
                if old.raw == new.raw {
                    continue;
                }
            }
            if let Some(old) = index.times.remove(key) {
                stamp.untrack(key, &old);
            }
            if let Some(times) = times {
                stamp.track(key, &times, &sentinel);
                index.times.insert(key.to_owned(), times);
            }
        }
        stamp.revision = (to, version, layout);
        stamp.interval(cutoff, &sentinel);
        index.stamp = Some(stamp);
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
            && stamp.revision == self.conversation_revision(false)?)
    }

    /// True iff `index` already matches the exact live records visible to
    /// `visibility` at `before` without needing any clone or refresh.
    pub fn conversation_index_is_current(
        &self,
        index: &ConversationIndex,
        visibility: Visibility,
        before: DateTime<Utc>,
    ) -> Result<bool> {
        let cutoff = connection_cutoff(before);
        self.describes(index, visibility, &cutoff)
    }

    /// An index of another store or for another audience never fits. One
    /// that is out of date fits again once it is refreshed.
    fn ensure_current(
        &self,
        index: &ConversationIndex,
        visibility: Visibility,
        before: DateTime<Utc>,
    ) -> Result<()> {
        let store = Arc::downgrade(&self.conn);
        let ours = index.stamp.as_ref().is_none_or(|s| s.owner.ptr_eq(&store));
        anyhow::ensure!(
            ours && index.visibility() == visibility,
            "foreign conversation index"
        );
        anyhow::ensure!(
            self.conversation_index_is_current(index, visibility, before)?,
            Changed("stale conversation index")
        );
        Ok(())
    }

    /// Reuse visible profiles but read session membership and source bytes
    /// together. A session link can change without a content revision.
    pub fn structural_analogies(
        &self,
        index: &ConversationIndex,
        observation: &str,
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
        limit: usize,
    ) -> Result<Vec<StructuralAnalogy>> {
        if limit == 0 || observation.trim().is_empty() {
            return Ok(Vec::new());
        }
        let cutoff = connection_cutoff(before);
        self.ensure_current(index, visibility, before)?;
        let rank = visibility_rank(visibility);
        let active = active_session.filter(|s| !s.trim().is_empty());
        let target = spectral_core::cognitive::CognitiveProfile::from_text(observation);
        let mut result = Vec::new();
        {
            let reader = self.read_conn();
            let conn = reader.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let tx = conn.unchecked_transaction()?;
            let mut linked = HashSet::new();
            if let Some(session) = active {
                let mut read = tx.prepare_cached(&format!(
                    "SELECT m.key FROM memory_sessions ms JOIN memories m ON m.id=ms.memory_id
                     WHERE ms.session_id=?1 AND {VIS_RANK_SQL} >= ?2"
                ))?;
                let mut rows = read.query(params![session, rank])?;
                while let Some(row) = rows.next()? {
                    linked.insert(row.get::<_, String>(0)?);
                }
            }
            let selected = index.analogy_candidates(
                &target,
                blake3::hash(observation.as_bytes()),
                before,
                active,
                &linked,
                limit,
            );
            let at = self.observation_time();
            let columns = fields(at);
            let observed = dialogue_start(at);
            let since = dialogue_start("COALESCE(m.valid_from,m.created_at)");
            let until = dialogue_end("m.valid_to");
            let mut read = tx.prepare_cached(&format!(
                "SELECT {columns} FROM memories m
                 WHERE m.key=?1 AND {VIS_RANK_SQL} >= ?2 AND {observed} < ?3
                   AND {since} <= ?3 AND ?3 < {until}
                   AND (?4 IS NULL OR m.episode_id IS NOT ?4)"
            ))?;
            for (key, digest, similarity) in selected {
                let mut rows = read.query(params![key, rank, cutoff, active])?;
                // The index describes this very state unless a write landed.
                let row = rows.next()?.ok_or(Changed("unavailable analogy"))?;
                let memory = read_memory(row)?;
                anyhow::ensure!(
                    blake3::hash(memory.content.as_bytes()) == digest,
                    Changed("analogy version changed")
                );
                result.push(StructuralAnalogy {
                    memory,
                    similarity,
                    action_type: target.action_type,
                });
            }
        }
        anyhow::ensure!(
            self.describes(index, visibility, &cutoff)?,
            Changed("analogy snapshot changed")
        );
        Ok(result)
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
        self.conversation_hits_in_session(
            index,
            query,
            visibility,
            before,
            None,
            false,
            max_messages,
            max_bytes,
        )
    }

    /// A turn uses only prior evidence. Never stamp the filtered copy as a
    /// complete index or carry its omissions over to a different session.
    pub fn prior_conversations(
        &self,
        index: &ConversationIndex,
        before: DateTime<Utc>,
        session: Option<&str>,
    ) -> Result<Option<ConversationIndex>> {
        let mut excluded = self.excluded_turn_keys(session)?;
        // A general-purpose index includes a row at its observation time.
        // Inspect only keys crossing this instant, preserving inclusive
        // valid_from for an observation made earlier.
        if let Some(keys) = index
            .stamp
            .as_ref()
            .and_then(|s| s.boundaries.get(&connection_cutoff(before)))
        {
            excluded.extend(
                keys.iter()
                    .filter(|k| index.slot_observed_at(k) == Some(before))
                    .cloned(),
            );
        }
        let held = index.held(&excluded);
        if held.is_empty() {
            return Ok(None);
        }
        let mut filtered = index.clone();
        filtered.stamp = None;
        filtered.apply_changes(&held, Vec::new())?;
        Ok(Some(filtered))
    }

    /// Rank against the live session's eligible conversations only.
    #[allow(clippy::too_many_arguments)]
    pub fn conversation_hits_in_session(
        &self,
        index: Option<&ConversationIndex>,
        query: &str,
        visibility: Visibility,
        before: DateTime<Utc>,
        session: Option<&str>,
        prior_only: bool,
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
                        empty.embedder_model_id = index.embedder_model_id.clone();
                        empty.speaker_cue = index.speaker_cue;
                        empty.date_cue = index.date_cue;
                        empty.event_date_cue = index.event_date_cue;
                        empty.isolate_notes = index.isolate_notes;
                        empty
                    }
                    None => ConversationIndex::empty(visibility, None),
                };
                self.refresh_conversation_index(&mut copy, before)?;
                updated = copy;
                &updated
            }
        };
        let scoped = if prior_only {
            self.prior_conversations(index, before, session)?
        } else {
            None
        };
        let index = scoped.as_ref().unwrap_or(index);
        let matches = index.search(query, max_messages, max_bytes)?;
        let keys: Vec<_> = matches.iter().map(|m| m.key.as_str()).collect();
        Ok(ConversationHits {
            hits: self.promoted_review_hits(&keys, visibility, before, revision)?,
            matches,
            reused_index: reused.is_some(),
        })
    }

    /// Persist Shazam-style landmark constellation pairs (`anchor_key`,
    /// `target_key`, `hash`, `gap_bucket`) into `constellation_fingerprints`
    /// under `anchor_hall = 'landmark'`, `target_hall = 'landmark'`.
    /// Rows inherit `ON DELETE CASCADE` from `memories.id`, so `Brain::forget`
    /// purges them automatically under D1–D5 deletion guarantees.
    pub fn store_landmark_constellations(
        &self,
        pairs: &[(String, String, String, &'static str)],
    ) -> Result<usize> {
        self.store_landmarks(pairs, None)
    }

    /// Persist pairs only for this audience and this exact reading of the
    /// store. An edit during extraction invalidates the whole batch.
    pub fn persist_index_landmarks(
        &self,
        index: &ConversationIndex,
        before: DateTime<Utc>,
        max_turn_gap: usize,
        max_pairs_per_conv: usize,
    ) -> Result<usize> {
        let scope = index.visibility();
        self.ensure_current(index, scope, before)?;
        let revision = index
            .stamp
            .as_ref()
            .expect("checked current index")
            .revision;
        let pairs = index.extract_landmark_constellations(max_turn_gap, max_pairs_per_conv);
        self.store_landmarks(&pairs, Some((scope, revision)))
    }

    fn store_landmarks(
        &self,
        pairs: &[(String, String, String, &'static str)],
        snapshot: Option<(Visibility, (u64, i64, u64))>,
    ) -> Result<usize> {
        if pairs.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        if conn.is_readonly(rusqlite::MAIN_DB)? {
            return Ok(0);
        }
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let prefix = if let Some((scope, revision)) = snapshot {
            anyhow::ensure!(
                Self::projection_revision(&tx)? == revision,
                Changed("memory changed during landmark extraction")
            );
            format!("lmfp|{}|", visibility_rank(scope))
        } else {
            "lmfp|".to_owned()
        };
        let mut inserted = 0usize;
        {
            // Cache by borrowed key so an anchor participating in many
            // pairs requires just one lookup. Surface SQL errors to callers.
            let mut lookup = tx.prepare_cached("SELECT id, wing FROM memories WHERE key=?1")?;
            let mut endpoints = HashMap::new();
            for (a, b, _, _) in pairs {
                for key in [a.as_str(), b.as_str()] {
                    if let std::collections::hash_map::Entry::Vacant(place) = endpoints.entry(key) {
                        let row: Option<(String, Option<String>)> = lookup
                            .query_row([key], |r| Ok((r.get(0)?, r.get(1)?)))
                            .optional()?;
                        anyhow::ensure!(
                            snapshot.is_none() || row.is_some(),
                            "missing landmark endpoint"
                        );
                        place.insert(row);
                    }
                }
            }
            let mut insert = tx.prepare_cached(
                "INSERT INTO constellation_fingerprints
                 (id, fingerprint_hash, anchor_memory_id, target_memory_id, wing,
                  anchor_hall, target_hall, time_delta_bucket)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'landmark', 'landmark', ?6)
                 ON CONFLICT(id) DO NOTHING",
            )?;
            for (anchor_key, target_key, hash, bucket) in pairs {
                let Some((a_id, wing)) = &endpoints[anchor_key.as_str()] else {
                    continue;
                };
                let Some((t_id, _)) = &endpoints[target_key.as_str()] else {
                    continue;
                };
                if a_id == t_id {
                    continue;
                }
                let (lo, hi) = if a_id <= t_id {
                    (a_id, t_id)
                } else {
                    (t_id, a_id)
                };
                let row_id = format!(
                    "{prefix}{:016x}",
                    u64::from_be_bytes(
                        blake3::hash(format!("{hash}|{lo}|{hi}").as_bytes()).as_bytes()[..8]
                            .try_into()
                            .expect("blake3 >= 8 bytes")
                    )
                );
                inserted += insert.execute(params![
                    row_id,
                    hash,
                    a_id,
                    t_id,
                    wing.as_deref().unwrap_or("default"),
                    bucket
                ])?;
            }
        }
        tx.commit()?;
        Ok(inserted)
    }

    /// Fast O(log N) PRIMARY KEY range-seek check for whether any Shazam
    /// landmark constellations (`id LIKE 'lmfp|%'`) are persisted — takes ~3us
    /// even when millions of legacy categorical `constellation_fingerprints` exist.
    pub fn has_landmark_constellations(&self) -> Result<bool> {
        let reader = self.read_conn();
        let conn = reader.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let has_any: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM constellation_fingerprints WHERE id >= 'lmfp|' AND id < 'lmfp}' LIMIT 1)",
            [],
            |r| r.get(0),
        )?;
        Ok(has_any)
    }

    /// Query persisted Shazam-style landmark constellation rows matching `hashes`,
    /// strictly enforcing audience visibility, observation clock `before`, and
    /// `[valid_from, valid_to)` bounds on BOTH endpoints of every pair.
    /// Fast-exits in O(log N) via PRIMARY KEY seek when no landmark rows exist.
    pub fn query_landmark_constellations(
        &self,
        hashes: &[String],
        visibility: Visibility,
        before: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<(String, usize)>> {
        if hashes.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let mut counts = HashMap::new();
        for (ka, kt, _) in self.landmark_pairs(hashes, visibility, before, true)? {
            *counts.entry(ka).or_insert(0) += 1;
            *counts.entry(kt).or_insert(0) += 1;
        }
        let mut out: Vec<(String, usize)> = counts.into_iter().collect();
        out.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        out.truncate(limit);
        Ok(out)
    }

    /// Validate every old nomination against the live transcript. Never
    /// give unscoped legacy rows or a different audience's statistics a vote.
    pub fn indexed_landmark_hits(
        &self,
        index: &ConversationIndex,
        query: &ConversationQuery<'_>,
        before: DateTime<Utc>,
        max_turn_gap: usize,
        limit: usize,
    ) -> Result<Vec<ConstellationHit>> {
        if max_turn_gap == 0 || limit == 0 || !self.has_landmark_constellations()? {
            return Ok(Vec::new());
        }
        let visibility = index.visibility();
        self.ensure_current(index, visibility, before)?;
        index.persisted_landmark_hits(query, max_turn_gap, limit, |hashes| {
            self.landmark_pairs(hashes, visibility, before, false)
        })
    }

    fn landmark_pairs(
        &self,
        hashes: &[String],
        visibility: Visibility,
        before: DateTime<Utc>,
        include_legacy: bool,
    ) -> Result<Vec<(String, String, String)>> {
        let reader = self.read_conn();
        let conn = reader.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let rank = visibility_rank(visibility);
        let cutoff = connection_cutoff(before);
        let observed = self.observation_time();
        let obs_a = dialogue_start(&observed.replace("m.", "a."));
        let from_a = dialogue_start("COALESCE(a.valid_from,a.created_at)");
        let end_a = dialogue_end("a.valid_to");
        let obs_t = dialogue_start(&observed.replace("m.", "t."));
        let from_t = dialogue_start("COALESCE(t.valid_from,t.created_at)");
        let end_t = dialogue_end("t.valid_to");
        let vis_a = VIS_RANK_SQL.replace("m.", "a.");
        let vis_t = VIS_RANK_SQL.replace("m.", "t.");

        // One cached statement for all query widths. IN treats repeated
        // hashes as one request, even across the old 128-parameter boundary.
        let sql = format!(
            "SELECT a.key, t.key, f.fingerprint_hash
             FROM constellation_fingerprints f
             JOIN memories a ON a.id = f.anchor_memory_id
             JOIN memories t ON t.id = f.target_memory_id
             WHERE f.anchor_hall = 'landmark' AND f.target_hall = 'landmark'
               AND f.fingerprint_hash IN (SELECT value FROM json_each(?3))
               AND (substr(f.id,1,7)=?4 OR (?5 AND length(f.id)=21 AND substr(f.id,1,5)='lmfp|'))
               AND a.episode_id=t.episode_id AND a.episode_id<>''
               AND {vis_a} >= ?1 AND {vis_t} >= ?1
               AND {obs_a} < {obs_t}
               AND {obs_a} <= ?2 AND {from_a} <= ?2 AND ?2 < {end_a}
               AND {obs_t} <= ?2 AND {from_t} <= ?2 AND ?2 < {end_t}"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let json = serde_json::to_string(hashes)?;
        let rows = stmt.query_map(
            params![rank, cutoff, json, format!("lmfp|{rank}|"), include_legacy],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Look up cached vectors in `memory_vectors` for visible keys matching
    /// `(memory_id, model_id, content_hash)`, call `embedder` ONLY for misses,
    /// and persist newly computed vectors when the store is writable.
    fn resolve_cached_vectors(
        &self,
        model_id: &str,
        embedder: &dyn Embedder,
        index: &ConversationIndex,
        revision: (u64, i64, u64),
        items: &[(&str, &str, blake3::Hash)],
    ) -> Result<Vec<Option<Vec<f32>>>> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let rank = visibility_rank(index.visibility());
        let mut resolved = vec![None; items.len()];
        let mut ids = Vec::with_capacity(items.len());
        let mut width = index.vector_width();
        let mut inconsistent = false;
        let has_table: bool;
        {
            let reader = self.read_conn();
            let conn = reader.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            has_table = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='memory_vectors')",
                [],
                |r| r.get(0),
            )?;
            if has_table {
                let mut stmt = conn.prepare_cached(&format!(
                    "SELECT m.id, mv.content_hash, mv.dims, mv.vector
                     FROM memories m
                     LEFT JOIN memory_vectors mv
                       ON mv.memory_id = m.id AND mv.model_id = ?2
                     WHERE m.key = ?1 AND {VIS_RANK_SQL} >= ?3"
                ))?;
                for (idx, &(key, _, digest)) in items.iter().enumerate() {
                    let row: Option<(String, _)> = stmt
                        .query_row(params![key, model_id, rank], |r| {
                            // A malformed cache value is a miss, a database
                            // error is not.
                            let cached =
                                if r.get_ref(1)?.as_str().ok() == Some(digest.to_hex().as_str()) {
                                    let dims = r
                                        .get_ref(2)?
                                        .as_i64()
                                        .ok()
                                        .and_then(|v| usize::try_from(v).ok());
                                    let bytes = r.get_ref(3)?.as_blob().ok();
                                    dims.zip(bytes).and_then(|(d, b)| decode_vector(d, b))
                                } else {
                                    None
                                };
                            Ok((r.get(0)?, cached))
                        })
                        .optional()?;
                    // A row that vanished or was hidden since then is a write
                    // that the check below would find too.
                    let (id, cached) = row.ok_or(Changed("changed embedding snapshot"))?;
                    ids.push(id);
                    if let Some(vector) = cached {
                        if *width.get_or_insert(vector.len()) == vector.len() {
                            resolved[idx] = Some(vector);
                        } else if index.vector_width().is_none() {
                            // Without an existing index there is no authority
                            // for which of two cached dimensions was correct.
                            inconsistent = true;
                        }
                    }
                }
            }
        }
        anyhow::ensure!(
            self.conversation_revision(false)? == revision,
            Changed("changed embedding snapshot")
        );
        if inconsistent {
            resolved.fill(None);
            width = None;
        }
        let misses: Vec<_> = (0..items.len())
            .filter(|&i| resolved[i].is_none())
            .collect();
        if misses.is_empty() {
            return Ok(resolved);
        }
        // The model ID promises a stable mapping from text to vector. Share
        // computation across exact copies, keeping one cache row per memory
        // for independent visibility, version checks and erasure.
        let mut by_text = HashMap::with_capacity(items.len());
        for (i, vector) in resolved.iter().enumerate() {
            if vector.is_some() {
                by_text.insert(items[i].2, i);
            }
        }
        let mut unique = Vec::new();
        let mut copies = Vec::new();
        for &i in &misses {
            if let Some(&prior) = by_text.get(&items[i].2) {
                copies.push((i, prior));
            } else {
                by_text.insert(items[i].2, i);
                unique.push(i);
            }
        }
        if !unique.is_empty() {
            let texts: Vec<_> = unique.iter().map(|&i| items[i].1).collect();
            let computed = embedder.embed(&texts)?;
            anyhow::ensure!(
                computed.len() == unique.len(),
                "one vector per text required"
            );
            for (i, vector) in unique.into_iter().zip(computed) {
                anyhow::ensure!(
                    !vector.is_empty() && vector.len() == *width.get_or_insert(vector.len()),
                    "vector length changed"
                );
                anyhow::ensure!(
                    vector.iter().map(|v| v * v).sum::<f32>().is_finite(),
                    "vector is not finite"
                );
                resolved[i] = Some(vector);
            }
        }
        for (to, from) in copies {
            resolved[to] = resolved[from].clone();
        }
        // Never hold the store across a call into an embedder. Recheck the
        // snapshot under a write reservation before publishing any result.
        let mut conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        if has_table && !conn.is_readonly(rusqlite::MAIN_DB)? {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            anyhow::ensure!(
                Self::projection_revision(&tx)? == revision,
                Changed("changed embedding snapshot")
            );
            {
                let mut insert = tx.prepare_cached(
                    "INSERT OR REPLACE INTO memory_vectors
                     (memory_id, model_id, content_hash, dims, vector)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )?;
                for i in misses {
                    let vector = resolved[i].as_ref().expect("resolved cache miss");
                    insert.execute(params![
                        ids[i],
                        model_id,
                        items[i].2.to_hex().as_str(),
                        vector.len() as i64,
                        encode_vector(vector)
                    ])?;
                }
            }
            tx.commit()?;
        } else {
            anyhow::ensure!(
                Self::projection_revision(&conn)? == revision,
                Changed("changed embedding snapshot")
            );
        }
        Ok(resolved)
    }
}

fn encode_vector(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 4);
    for &x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

fn decode_vector(dims: usize, blob: &[u8]) -> Option<Vec<f32>> {
    if dims == 0 || blob.len() != dims.checked_mul(4)? {
        return None;
    }
    let mut out = Vec::with_capacity(dims);
    let mut norm = 0.0_f32;
    for chunk in blob.chunks_exact(4) {
        let x = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        norm += x * x;
        out.push(x);
    }
    norm.is_finite().then_some(out)
}

#[cfg(test)]
#[path = "conversation_log_tests.rs"]
mod log_tests;

#[cfg(test)]
mod changed_tests {
    use super::*;

    struct Unasked;

    impl Embedder for Unasked {
        fn embed(&self, _: &[&str]) -> Result<Vec<Vec<f32>>> {
            panic!("the change is noticed before any text is embedded")
        }
    }

    /// A write that lands before the kept vectors are read is a change to
    /// read again, not a failure. So is one that takes a note away.
    #[test]
    fn a_write_before_the_vectors_are_read_is_a_change() -> Result<()> {
        let store = SqliteStore::open_in_memory()?;
        store.conn.lock().unwrap().execute(
            "INSERT INTO memories(id, key, content, visibility, created_at, valid_to,
                 content_hash)
             VALUES ('a', 'a', 'Ana: the ferry leaves at nine.', 'public',
                 '2025-05-01T09:00:00+00:00', ?1, 'h')",
            [crate::sqlite_store::VALID_TO_SENTINEL],
        )?;
        let index = store.conversation_index(Visibility::Public, Utc::now(), None)?;
        let (count, version, layout) = store.conversation_revision(false)?;
        let item = [("a", "text", blake3::hash(b"text"))];
        let earlier = (count.wrapping_sub(1), version, layout);
        let current = store.conversation_revision(false)?;
        for (write, revision) in [
            ("", earlier),
            ("UPDATE memories SET visibility = 'private'", current),
            ("DELETE FROM memories", current),
        ] {
            store.conn.lock().unwrap().execute_batch(write)?;
            let error = store
                .resolve_cached_vectors("letters", &Unasked, &index, revision, &item)
                .expect_err("the memory moved on");
            assert!(error.downcast_ref::<Changed>().is_some(), "{error:#}");
        }
        Ok(())
    }
}
