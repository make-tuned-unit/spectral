//! Candidate selection in the same evidence window as recognition.
//!
//! SQL predicates alone cannot isolate BM25, whose document counts and
//! average lengths span the whole FTS table. When a row is out of scope,
//! score an in-memory, contentless index of just the surviving rows. Keep
//! primary SQLite as the sole authority for hits, rank signals and signatures.
use super::super::{memory_hit_from_row, word_search, WordQuery, MEMORY_COLUMNS};
use super::{prior_window, visibility_rank, SqliteStore, Visibility, VIS_RANK_SQL};
use crate::MemoryHit;

mod associations;
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};

/// The source of candidates for all three TACT tiers in one turn.
#[derive(Clone, Copy)]
pub struct RecallReader<'a> {
    store: &'a SqliteStore,
    scope: Visibility,
    at: Option<DateTime<Utc>>,
    session: Option<&'a str>,
}

impl SqliteStore {
    /// Restrict all candidate sources before scoring, truncation and fallback.
    pub fn recall_reader<'a>(
        &'a self,
        scope: Visibility,
        at: DateTime<Utc>,
        session: Option<&'a str>,
    ) -> RecallReader<'a> {
        RecallReader {
            store: self,
            scope,
            at: Some(at),
            session,
        }
    }

    /// Restrict by visibility and omit consolidated sources. For a turn with
    /// a clock or an active session use [Self::recall_reader] instead.
    pub fn visible_reader(&self, scope: Visibility) -> RecallReader<'_> {
        RecallReader {
            store: self,
            scope,
            at: None,
            session: None,
        }
    }
}

/// The current clock may move both forward and backward within these bounds.
#[derive(Default)]
struct Interval {
    since: Option<DateTime<Utc>>,
    until: Option<DateTime<Utc>>,
}

impl Interval {
    fn contains(&self, now: DateTime<Utc>) -> bool {
        self.since.is_none_or(|t| t <= now) && self.until.is_none_or(|t| now < t)
    }
    fn split(&mut self, t: DateTime<Utc>, now: DateTime<Utc>) {
        if t <= now {
            self.since = Some(self.since.map_or(t, |s| s.max(t)));
        } else {
            self.until = Some(self.until.map_or(t, |u| u.min(t)));
        }
    }
}

pub(crate) struct RecallProjection {
    scope: Visibility,
    timed: bool,
    interval: Interval,
    revision: (u64, i64, u64),
    active: HashSet<String>,
    excluded: HashSet<String>,
    // Built on demand, only when a word query needs alternative statistics.
    words: Option<Connection>,
}

impl RecallProjection {
    fn word_index(&mut self, conn: &Connection, fusion: bool) -> Result<Option<&Connection>> {
        if !self.excluded.is_empty() && self.words.is_none() {
            self.words = Some(build_index(conn, &self.excluded, fusion)?);
        }
        Ok(self.words.as_ref())
    }

    fn empty(scope: Visibility, timed: bool) -> Self {
        Self {
            scope,
            timed,
            interval: Interval::default(),
            revision: (0, i64::MIN, 0),
            active: HashSet::new(),
            excluded: HashSet::new(),
            words: None,
        }
    }
}

fn track_metadata(conn: &Connection) -> Result<()> {
    if !conn.is_readonly(rusqlite::MAIN_DB)? {
        // Signal changes and delivery writes never change the indexed
        // corpus. The content revision already covers edits to the body,
        // timestamps, identifier, audience and key.
        conn.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS recall_metadata(n INTEGER NOT NULL);
             INSERT INTO recall_metadata SELECT 0 WHERE NOT EXISTS(SELECT 1 FROM recall_metadata);
             CREATE TEMP TRIGGER IF NOT EXISTS recall_location
             AFTER UPDATE OF description,wing,key,id ON main.memories
             WHEN old.id IS NOT new.id OR old.key IS NOT new.key
               OR ((old.description IS NOT new.description OR old.wing IS NOT new.wing)
                   AND old.content IS new.content)
             BEGIN UPDATE recall_metadata SET n=n+1; END;
             CREATE TEMP TRIGGER IF NOT EXISTS recall_hide AFTER INSERT ON main.consolidation_edges
             BEGIN UPDATE recall_metadata SET n=n+1; END;
             CREATE TEMP TRIGGER IF NOT EXISTS recall_move AFTER UPDATE ON main.consolidation_edges
             BEGIN UPDATE recall_metadata SET n=n+1; END;
             CREATE TEMP TRIGGER IF NOT EXISTS recall_reveal AFTER DELETE ON main.consolidation_edges
             BEGIN UPDATE recall_metadata SET n=n+1; END;",
        )?;
    }
    Ok(())
}

fn stamp(conn: &Connection) -> Result<(u64, i64, u64)> {
    let (n, ext, _) = SqliteStore::projection_revision(conn)?;
    let metadata = if conn.is_readonly(rusqlite::MAIN_DB)? {
        0
    } else {
        conn.prepare_cached("SELECT n FROM temp.recall_metadata")?
            .query_row([], |r| r.get(0))?
    };
    Ok((n, ext, metadata))
}

fn session_members(conn: &Connection, session: Option<&str>) -> Result<HashSet<String>> {
    let Some(id) = session else {
        return Ok(HashSet::new());
    };
    let mut q = conn.prepare_cached(
        "SELECT id FROM memories WHERE episode_id=?1
         UNION ALL SELECT memory_id FROM memory_sessions WHERE session_id=?1",
    )?;
    let rows = q.query_map([id], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

impl RecallReader<'_> {
    /// When the previous check admitted every record, allow separate WAL
    /// readers to score words in parallel. Pin a snapshot *before* checking
    /// the cache revision on its original connection. This order covers a
    /// concurrent commit on another handle. Keep local writes excluded until
    /// the handoff is complete. A less trusted audience, a new session or a
    /// clock outside the known interval must satisfy its own constraints.
    fn admits_all(&self, snapshot: &Connection) -> Result<bool> {
        if self.at.is_none() && self.session.is_none() && self.scope == Visibility::Private {
            return Ok(!snapshot
                .prepare_cached("SELECT 1 FROM consolidation_edges LIMIT 1")?
                .exists([])?);
        }
        let Ok(main) = self.store.conn.try_lock() else {
            return Ok(false);
        };
        if !main.is_autocommit() {
            return Ok(false);
        }
        let cache = self
            .store
            .recall_projection
            .lock()
            .map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let Some(p) = cache.as_ref() else {
            return Ok(false);
        };
        if !p.excluded.is_empty()
            || visibility_rank(self.scope) > visibility_rank(p.scope)
            || self.at.is_some_and(|t| !p.timed || !p.interval.contains(t))
        {
            return Ok(false);
        }
        snapshot
            .prepare_cached("SELECT 1 FROM memories LIMIT 1")?
            .exists([])?;
        Ok(p.revision == stamp(&main)? && session_members(snapshot, self.session)?.is_empty())
    }

    /// A read inside an existing transaction must see its own writes.
    /// Updating the shared projection here could expose rolled-back data
    /// when a later write reuses the same change counter.
    fn uncommitted<T>(
        &self,
        conn: &Connection,
        read: impl FnOnce(&Connection, &mut RecallProjection) -> Result<T>,
    ) -> Result<T> {
        let mut view = RecallProjection::empty(self.scope, self.at.is_some());
        view.refresh(conn, self, (0, 0, 0), session_members(conn, self.session)?)?;
        read(conn, &mut view)
    }

    fn read<T>(
        &self,
        read: impl FnOnce(&Connection, &mut RecallProjection) -> Result<T>,
    ) -> Result<T> {
        if !self.store.readers.is_empty()
            || (self.at.is_none() && self.session.is_none() && self.scope == Visibility::Private)
        {
            let pool = self.store.read_conn();
            let conn = pool.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            if !conn.is_autocommit() {
                return self.uncommitted(&conn, read);
            }
            let snapshot = conn.unchecked_transaction()?;
            if self.admits_all(&snapshot)? {
                return read(
                    &snapshot,
                    &mut RecallProjection::empty(self.scope, self.at.is_some()),
                );
            }
        }
        let conn = self
            .store
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        if !conn.is_autocommit() {
            return self.uncommitted(&conn, read);
        }
        let mut cache = self
            .store
            .recall_projection
            .lock()
            .map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        if cache.is_none() {
            track_metadata(&conn)?;
        }
        let tx = conn.unchecked_transaction()?;
        // Establish a main database snapshot before consulting data_version.
        tx.prepare_cached("SELECT 1 FROM memories LIMIT 1")?
            .exists([])?;
        let revision = stamp(&tx)?;
        let active = session_members(&tx, self.session)?;
        // Discard the entire view on a refresh error. A transaction for
        // the FTS updates alone would not roll back the in-memory sets.
        let mut p = cache
            .take()
            .unwrap_or_else(|| RecallProjection::empty(self.scope, self.at.is_some()));
        p.refresh(&tx, self, revision, active)?;
        *cache = Some(p);
        read(&tx, cache.as_mut().unwrap())
    }

    /// Look up words or fill a wing. Only admitted rows affect the ranking.
    pub fn search(
        &self,
        terms: &[String],
        max: usize,
        wing: Option<&str>,
    ) -> Result<Vec<MemoryHit>> {
        if max == 0 || (terms.is_empty() && wing.is_none()) {
            return Ok(Vec::new());
        }
        self.search_query(&WordQuery::new(terms, self.store.fusion), max, wing)
    }

    pub(in crate::sqlite_store) fn search_query(
        &self,
        query: &WordQuery,
        max: usize,
        wing: Option<&str>,
    ) -> Result<Vec<MemoryHit>> {
        if max == 0 || (query.stemmed.is_empty() && wing.is_none()) {
            return Ok(Vec::new());
        }
        self.read(|conn, p| {
            let mut hits = if query.stemmed.is_empty() {
                Vec::new()
            } else {
                let index = p.word_index(conn, self.store.fusion)?;
                word_search(conn, self.store.fusion, query, max, self.scope, wing, index)?
            };
            if let Some(wing) = wing.filter(|_| hits.len() < max) {
                let found: HashSet<_> = hits.iter().map(|h| h.id.as_str()).collect();
                let mut stmt = conn.prepare_cached(
                    "SELECT id FROM memories WHERE wing=?1 ORDER BY signal_score DESC,id",
                )?;
                let mut rows = stmt.query([wing])?;
                let mut rest = Vec::new();
                while let Some(r) = rows.next()? {
                    let id = r.get_ref(0)?.as_str()?;
                    if !p.excluded.contains(id) && !found.contains(id) {
                        rest.push(id.to_owned());
                        if rest.len() >= max - hits.len() {
                            break;
                        }
                    }
                }
                hits.extend(fetch_ids(conn, &rest)?);
            }
            Ok(hits)
        })
    }

    /// Check expansion candidates against exactly the same tokenizer, scope
    /// and posting lists as search. A word in an excluded row cannot use up
    /// the remaining term budget or change a proximity calculation.
    pub fn vocabulary_filter(&self, terms: &[String]) -> Result<Vec<String>> {
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        self.read(|conn, p| {
            let index = p.word_index(conn, self.store.fusion)?.unwrap_or(conn);
            let mut stemmed = index
                .prepare_cached("SELECT 1 FROM memories_fts WHERE memories_fts MATCH ?1 LIMIT 1")?;
            let mut raw = if self.store.fusion {
                Some(index.prepare_cached(
                    "SELECT 1 FROM memories_fts_raw WHERE memories_fts_raw MATCH ?1 LIMIT 1",
                )?)
            } else {
                None
            };
            let mut kept = Vec::with_capacity(terms.len());
            for term in terms.iter().filter(|t| !t.is_empty()) {
                let mut present = stemmed.exists([super::super::stemmed_match_term(term)])?;
                if !present {
                    if let Some(raw) = raw.as_mut() {
                        present = raw.exists([super::super::raw_match_term(term)])?;
                    }
                }
                if present {
                    kept.push(term.clone());
                }
            }
            Ok(kept)
        })
    }

    /// Both ends of a temporal fingerprint must be admitted. One visible
    /// endpoint cannot borrow votes from another session or a hidden record.
    pub fn fingerprints(
        &self,
        wing: &str,
        hall: &str,
        hashes: &[String],
        max: usize,
    ) -> Result<Vec<MemoryHit>> {
        if hashes.is_empty() || max == 0 {
            return Ok(Vec::new());
        }
        self.read(|conn, p| {
            let marks = vec!["?"; hashes.len()].join(",");
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT anchor_memory_id,target_memory_id FROM constellation_fingerprints
                 WHERE wing=?1 AND target_hall=?2
                 UNION
                 SELECT anchor_memory_id,target_memory_id FROM constellation_fingerprints
                 WHERE wing=?1 AND anchor_hall=?2 AND anchor_hall IS NOT target_hall
                 UNION
                 SELECT anchor_memory_id,target_memory_id FROM constellation_fingerprints
                 WHERE wing=?1 AND fingerprint_hash IN ({marks})"
            ))?;
            let bindings = [wing, hall]
                .into_iter()
                .chain(hashes.iter().map(String::as_str));
            let mut rows = stmt.query(rusqlite::params_from_iter(bindings))?;
            let mut counts: HashMap<String, usize> = HashMap::new();
            while let Some(row) = rows.next()? {
                let (a, b) = (row.get_ref(0)?.as_str()?, row.get_ref(1)?.as_str()?);
                if p.excluded.contains(a) || p.excluded.contains(b) {
                    continue;
                }
                for id in [a, b] {
                    if let Some(n) = counts.get_mut(id) {
                        *n += 1;
                    } else {
                        counts.insert(id.to_owned(), 1);
                    }
                }
            }
            // Move counts next to their keys. Selection and sorting no
            // longer rehash two IDs on every comparison.
            let mut ranks: Vec<_> = counts.into_iter().collect();
            let order = |a: &(String, usize), b: &(String, usize)| {
                b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0))
            };
            if ranks.len() > max {
                ranks.select_nth_unstable_by(max, order);
                ranks.truncate(max);
            }
            ranks.sort_unstable_by(order);
            let ids: Vec<_> = ranks.iter().map(|(id, _)| id.as_str()).collect();
            let mut hits = fetch_ids(conn, &ids)?;
            anyhow::ensure!(hits.len() == ranks.len(), "missing fingerprint endpoint");
            for (hit, (_, votes)) in hits.iter_mut().zip(ranks) {
                hit.hits = votes;
            }
            Ok(hits)
        })
    }

    /// Latest valid creation time of an admitted record. Parse instants
    /// before comparing so a UTC offset cannot move the corpus clock.
    pub fn latest_created_at(&self) -> Result<Option<DateTime<Utc>>> {
        self.read(|conn, p| {
            let mut stmt = conn.prepare_cached("SELECT id,created_at FROM memories")?;
            let mut rows = stmt.query([])?;
            let mut latest = None;
            while let Some(row) = rows.next()? {
                if !p.excluded.contains(row.get_ref(0)?.as_str()?) {
                    latest = latest.max(
                        row.get_ref(1)?
                            .as_str_or_null()?
                            .and_then(super::super::parse_store_time),
                    );
                }
            }
            Ok(latest)
        })
    }

    /// Secondary recall also resolves the live version in the same snapshot.
    pub fn candidate(&self, id: &str) -> Result<Option<MemoryHit>> {
        self.read(|conn, p| {
            if p.excluded.contains(id) {
                return Ok(None);
            }
            Ok(fetch_ids(conn, &[id])?.pop())
        })
    }

    /// Retrieve eligible episode companions before proximity sorting.
    pub fn episode(&self, episode: &str) -> Result<Vec<MemoryHit>> {
        self.read(|conn, p| {
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT {MEMORY_COLUMNS} FROM memories WHERE episode_id=?1 ORDER BY created_at,id"
            ))?;
            let mut rows = stmt.query([episode])?;
            let mut visible = Vec::new();
            while let Some(row) = rows.next()? {
                if !p.excluded.contains(row.get_ref(0)?.as_str()?) {
                    visible.push(memory_hit_from_row(row, 0)?);
                }
            }
            Ok(visible)
        })
    }
}

/// Read the configured FTS tokenizer from the primary table, including on
/// read-only handles opened with different builder defaults. Only bare-word
/// options accepted by the writer can be interpolated into the shadow DDL.
fn tokenizer(conn: &Connection) -> Result<String> {
    let sql: String = conn.query_row(
        "SELECT sql FROM sqlite_master WHERE name='memories_fts'",
        [],
        |r| r.get(0),
    )?;
    let Some((_, tail)) = sql.split_once("tokenize") else {
        return Ok(String::new());
    };
    let spec = tail
        .split_once('=')
        .and_then(|(_, s)| s.trim_start().strip_prefix('\''))
        .and_then(|s| s.split_once('\''))
        .map(|(name, _)| name)
        .filter(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b' ' || b == b'_')
        })
        .ok_or_else(|| anyhow::anyhow!("unrecognized primary FTS tokenizer"))?;
    Ok(format!(",tokenize='{spec}'"))
}

fn build_index(conn: &Connection, excluded: &HashSet<String>, fusion: bool) -> Result<Connection> {
    let shadow = Connection::open_in_memory()?;
    let tokens = tokenizer(conn)?;
    let tx = shadow.unchecked_transaction()?;
    tx.execute_batch(&format!(
        "CREATE TABLE memories(id TEXT PRIMARY KEY,key TEXT NOT NULL UNIQUE,wing TEXT);
         CREATE VIRTUAL TABLE memories_fts USING fts5(key,content,description,
           content='',contentless_delete=1{tokens});"
    ))?;
    if fusion {
        tx.execute_batch(
            "CREATE VIRTUAL TABLE memories_fts_raw USING fts5(
            content,content='',contentless_delete=1,tokenize='unicode61'
        )",
        )?;
    }
    let mut stmt =
        conn.prepare_cached("SELECT id,key,wing,content,COALESCE(description,'') FROM memories")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if !excluded.contains(row.get_ref(0)?.as_str()?) {
            add_document(&tx, row, fusion)?;
        }
    }
    tx.commit()?;
    Ok(shadow)
}

fn add_document(shadow: &Connection, row: &rusqlite::Row<'_>, fusion: bool) -> Result<()> {
    let key = row.get_ref(1)?.as_str()?;
    let content = row.get_ref(3)?.as_str()?;
    shadow
        .prepare_cached("INSERT INTO memories(id,key,wing) VALUES(?1,?2,?3)")?
        .execute(params![
            row.get_ref(0)?.as_str()?,
            key,
            row.get_ref(2)?.as_str_or_null()?
        ])?;
    let rowid = shadow.last_insert_rowid();
    shadow
        .prepare_cached(
            "INSERT INTO memories_fts(rowid,key,content,description) VALUES(?1,?2,?3,?4)",
        )?
        .execute(params![rowid, key, content, row.get_ref(4)?.as_str()?])?;
    if fusion {
        shadow
            .prepare_cached("INSERT INTO memories_fts_raw(rowid,content) VALUES(?1,?2)")?
            .execute(params![rowid, content])?;
    }
    Ok(())
}

/// Small or large ranked lists use the same indexed statement. No SQL
/// parameter limit, and order never depends on an IN query's access plan.
pub(crate) fn fetch_ids(conn: &Connection, ids: &[impl AsRef<str>]) -> Result<Vec<MemoryHit>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {MEMORY_COLUMNS} FROM memories WHERE id=?1"
    ))?;
    let mut result = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(hit) = stmt
            .query_row([id.as_ref()], |r| memory_hit_from_row(r, 0))
            .optional()?
        {
            result.push(hit);
        }
    }
    Ok(result)
}

impl RecallProjection {
    fn refresh(
        &mut self,
        conn: &Connection,
        reader: &RecallReader<'_>,
        revision: (u64, i64, u64),
        active: HashSet<String>,
    ) -> Result<()> {
        // Local edits and session moves are usually tiny. Keep a conservative
        // clock interval: retaining a boundary for an old version can cause
        // an early rebuild but never allows a stale row through.
        let can_patch = self.scope == reader.scope
            && self.timed == reader.at.is_some()
            && self.revision.1 == revision.1
            && self.revision.2 == revision.2
            && reader.at.is_none_or(|at| self.interval.contains(at));
        if can_patch && self.revision.0 == revision.0 && self.active == active {
            return Ok(());
        }
        let mut changes = if !can_patch {
            None
        } else if self.revision.0 == revision.0 {
            Some(Vec::new())
        } else {
            SqliteStore::changed_keys(conn, self.revision.0, revision.0)?
        };
        if let Some(keys) = changes.as_mut() {
            let mut lookup = conn.prepare_cached("SELECT key FROM memories WHERE id=?1")?;
            for id in self.active.symmetric_difference(&active) {
                if let Some(key) = lookup.query_row([id], |r| r.get(0)).optional()? {
                    keys.push(key);
                }
            }
            keys.sort_unstable();
            keys.dedup();
        }
        self.revision = revision;
        self.active = active;
        let observed = reader.store.observation_time();
        let columns = format!(
            "m.id,{VIS_RANK_SQL},{observed},COALESCE(m.valid_from,m.created_at),m.valid_to,
             EXISTS(SELECT 1 FROM consolidation_edges c WHERE c.source_key=m.key)"
        );
        if let Some(keys) = changes {
            let mut stmt =
                conn.prepare_cached(&format!("SELECT {columns} FROM memories m WHERE m.key=?1"))?;
            // The shadow never owns a memory, only postings and tie breakers.
            let words = self.words.take();
            let write = words
                .as_ref()
                .map(Connection::unchecked_transaction)
                .transpose()?;
            for key in keys {
                let mut rows = stmt.query([&key])?;
                let Some(row) = rows.next()? else { continue };
                let admitted = self.observe(row, reader.at)?;
                if let Some(index) = write.as_deref() {
                    replace_document(index, conn, &key, admitted, reader.store.fusion)?;
                }
            }
            write.map(rusqlite::Transaction::commit).transpose()?;
            if !self.excluded.is_empty() {
                self.words = words;
            }
        } else {
            self.scope = reader.scope;
            self.timed = reader.at.is_some();
            self.interval = Interval::default();
            self.excluded.clear();
            self.words = None;
            let mut stmt = conn.prepare_cached(&format!("SELECT {columns} FROM memories m"))?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                self.observe(row, reader.at)?;
            }
        }
        Ok(())
    }

    fn observe(&mut self, row: &rusqlite::Row<'_>, at: Option<DateTime<Utc>>) -> Result<bool> {
        let id = row.get_ref(0)?.as_str()?;
        let mut admitted = row.get::<_, i64>(1)? >= visibility_rank(self.scope)
            && !self.active.contains(id)
            && !row.get::<_, bool>(5)?;
        if let Some(now) = at.filter(|_| admitted) {
            admitted = prior_window(row, 2, 3)?.is_some_and(|w| {
                self.interval.split(w.start, now);
                self.interval.split(w.end, now);
                w.contains(now)
            });
        }
        if admitted {
            self.excluded.remove(id);
        } else {
            self.excluded.insert(id.to_owned());
        }
        Ok(admitted)
    }
}

fn replace_document(
    index: &Connection,
    conn: &Connection,
    key: &str,
    admitted: bool,
    fusion: bool,
) -> Result<()> {
    let old: Option<i64> = index
        .prepare_cached("DELETE FROM memories WHERE key=?1 RETURNING rowid")?
        .query_row([key], |r| r.get(0))
        .optional()?;
    if let Some(rowid) = old {
        index
            .prepare_cached("DELETE FROM memories_fts WHERE rowid=?1")?
            .execute([rowid])?;
        if fusion {
            index
                .prepare_cached("DELETE FROM memories_fts_raw WHERE rowid=?1")?
                .execute([rowid])?;
        }
    }
    if admitted {
        let mut stmt = conn.prepare_cached(
            "SELECT id,key,wing,content,COALESCE(description,'') FROM memories WHERE key=?1",
        )?;
        let mut rows = stmt.query([key])?;
        if let Some(row) = rows.next()? {
            add_document(index, row, fusion)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite_store::SqliteStoreConfig;
    use tempfile::TempDir;

    #[test]
    fn rolled_back_changes_cannot_enter_the_shared_index() -> Result<()> {
        let store = SqliteStore::open_in_memory()?;
        let sql = |statement: &str| store.conn.lock().unwrap().execute_batch(statement);
        sql("INSERT INTO memories(id,key,content,visibility) VALUES
               ('x','sealed','orchid','private'), ('a','public','gardens','public')")?;
        let reader = store.visible_reader(Visibility::Public);
        let query = |word: &str| reader.search(&[word.to_owned()], 1, None);
        assert_eq!(query("gardens")?.len(), 1);
        sql("BEGIN; UPDATE memories SET content='orchid' WHERE id='a'")?;
        assert_eq!(query("orchid")?.len(), 1);
        assert!(query("gardens")?.is_empty());
        sql("ROLLBACK; UPDATE memories SET content='catalog' WHERE id='a'")?;
        assert!(query("orchid")?.is_empty());
        assert_eq!(query("catalog")?.len(), 1);
        Ok(())
    }

    #[test]
    fn pooled_snapshot_stays_pinned_and_rechecks_each_boundary() -> Result<()> {
        use Visibility::{Private, Public};
        let dir = TempDir::new()?;
        let path = dir.path().join("memory.db");
        let store = SqliteStore::open_with_config(
            &path,
            &SqliteStoreConfig {
                read_pool_size: Some(2),
                ..Default::default()
            },
        )?;
        assert_eq!(store.readers.len(), 2);
        let other = Connection::open(&path)?;
        other.execute_batch(
            "INSERT INTO memories(id,key,content,wing,visibility,created_at) VALUES
             ('a','one','yellow gardens','museum','public','2023-01-01T00:00:01Z')",
        )?;
        let at = "2024-02-02T02:02:02Z".parse::<DateTime<Utc>>()?;
        let reader = store.recall_reader(Public, at, None);
        let query = ["gardens".to_owned()];
        assert_eq!(reader.search(&query, 1, None)?[0].key, "one");
        // Interleave reads and an external write without timing assumptions.
        reader.read(|conn, p| {
            assert!(p.excluded.is_empty());
            assert!(conn.is_readonly(rusqlite::MAIN_DB)?);
            assert!(store.conn.try_lock().is_ok());
            assert!(store.recall_projection.try_lock().is_ok());
            other.execute_batch("UPDATE memories SET visibility='private' WHERE id='a'")?;
            assert_eq!(fetch_ids(conn, &["a"])?[0].visibility, "public");
            Ok(())
        })?;
        assert!(reader.search(&query, 1, None)?.is_empty());
        assert_eq!(
            store
                .recall_reader(Private, at, None)
                .search(&query, 1, None)?
                .len(),
            1
        );
        // Exposure on the previous private read cannot authorize Public.
        assert!(reader.search(&query, 1, None)?.is_empty());
        other.execute_batch("UPDATE memories SET visibility='public' WHERE id='a'")?;
        assert_eq!(reader.search(&query, 1, None)?.len(), 1);
        // Attaching a session does not alter the content revision.
        store.conn.lock().unwrap().execute_batch(
            "INSERT INTO memory_sessions(memory_id,session_id) VALUES ('a','active')",
        )?;
        let active = store.recall_reader(Public, at, Some("active"));
        assert!(active.search(&query, 1, None)?.is_empty());
        assert_eq!(reader.search(&query, 1, None)?.len(), 1);
        let past = store.recall_reader(Public, "2023-01-01T00:00:01Z".parse()?, None);
        assert!(past.search(&query, 1, None)?.is_empty());
        assert_eq!(reader.search(&query, 1, None)?.len(), 1);
        Ok(())
    }

    #[test]
    fn edits_session_moves_and_backtracking_match_a_fresh_view() -> Result<()> {
        for fusion in [false, true] {
            let dir = TempDir::new()?;
            let path = dir.path().join("memory.db");
            let store = SqliteStore::open_with_config(
                &path,
                &SqliteStoreConfig {
                    fts_fusion: fusion,
                    ..Default::default()
                },
            )?;
            let at = "2024-02-02T02:02:02Z".parse::<DateTime<Utc>>()?;
            let sql = |stmt: &str| store.conn.lock().unwrap().execute_batch(stmt);
            sql(
                "INSERT INTO memories(id,key,content,wing,visibility,created_at) VALUES
                   ('a','first','curators assemble','museum','public','2023-01-01T00:00:01Z'),
                   ('b','second','catalog gardens','museum','public','2023-01-01T00:00:02Z'),
                   ('p','private','restores catalogs','museum','private','2023-01-01T00:00:03Z')",
            )?;
            let edits=[
                "",
                "INSERT INTO memories(id,key,content,wing,visibility,created_at)
                 VALUES ('c','third','catalogue of gardens','museum','public','2023-12-09T09:08:07Z')",
                "UPDATE memories SET content='gardens in autumn' WHERE id='a'",
                "INSERT INTO memory_sessions(memory_id,session_id) VALUES('a','now')",
                "UPDATE memories SET episode_id='now' WHERE id='b'",
                "DELETE FROM memory_sessions",
                "UPDATE memories SET visibility='private' WHERE id='a'",
                "UPDATE memories SET content='catalog restoration',visibility='public' WHERE id='a'",
                "UPDATE memories SET wing='another' WHERE id='c'",
                "UPDATE memories SET description='assemble catalogs' WHERE id='c'",
                "UPDATE memories SET episode_id=NULL WHERE id='b'",
                "UPDATE memories SET valid_to='2024-02-02T02:02:02.000000001Z' WHERE id='a'",
                "UPDATE memories SET content='garden assembly',key='renamed' WHERE id='a'",
                "UPDATE memories SET key='first',content='curators assemble' WHERE id='a'",
                "BEGIN; UPDATE memories SET content='lost gardens' WHERE id='a'; ROLLBACK",
                "DELETE FROM memories WHERE id='a'",
                "DELETE FROM memories WHERE id='p'",
            ];
            let query = |s: &SqliteStore, t, wing| -> Result<_> {
                let terms = ["curator", "catalog", "gardens", "autumn"].map(String::from);
                Ok(s.recall_reader(Visibility::Public, t, Some("now"))
                    .search(&terms, 8, wing)?
                    .into_iter()
                    .map(|h| (h.key, h.content, h.description))
                    .collect::<Vec<_>>())
            };
            for (i, edit) in edits.iter().enumerate() {
                sql(edit)?;
                let fresh = SqliteStore::open_with_config(
                    &path,
                    &SqliteStoreConfig {
                        read_only: true,
                        fts_fusion: fusion,
                        ..Default::default()
                    },
                )?;
                for wing in [None, Some("museum")] {
                    assert_eq!(
                        query(&store, at, wing)?,
                        query(&fresh, at, wing)?,
                        "{edit}, fusion={fusion}"
                    );
                }
                if (1..=7).contains(&i) {
                    // A private marker in the disposable RAM index makes a
                    // silent rebuild observable even if results stay correct.
                    assert_eq!(
                        store
                            .recall_projection
                            .lock()
                            .unwrap()
                            .as_ref()
                            .unwrap()
                            .words
                            .as_ref()
                            .unwrap()
                            .query_row("SELECT count(*) FROM marker", [], |r| r.get::<_, i64>(0))?,
                        0
                    );
                }
                if i == 0 {
                    store
                        .recall_projection
                        .lock()
                        .unwrap()
                        .as_ref()
                        .unwrap()
                        .words
                        .as_ref()
                        .unwrap()
                        .execute_batch("CREATE TABLE marker(id)")?;
                }
                if edit.contains("valid_to") {
                    let end = at + chrono::Duration::nanoseconds(1);
                    assert_eq!(query(&store, end, None)?, query(&fresh, end, None)?);
                    assert!(!query(&store, end, None)?.iter().any(|h| h.0 == "first"));
                    assert!(query(&store, at, None)?.iter().any(|h| h.0 == "first"));
                }
            }
        }
        Ok(())
    }
}
