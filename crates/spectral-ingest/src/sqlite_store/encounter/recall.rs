//! Candidate selection in the same evidence window as recognition.
//!
//! SQL predicates alone cannot isolate BM25, whose document counts and
//! average lengths span the whole FTS table. So the counts are kept in
//! memory by [`words`], which leaves out the rows that are out of scope. If
//! few rows are left, score an in-memory, contentless index of just those.
//! Keep primary SQLite as the sole authority for hits, rank signals and
//! signatures.
use super::super::{
    any_phrase, fuse_rankings, fusion_depth, memory_hit_from_row, raw_match_terms,
    stemmed_match_term, word_search, WordQuery, CHANGE_LOG, MEMORY_COLUMNS,
};
use super::{prior_window, visibility_rank, SqliteStore, Visibility, VIS_RANK_SQL};
use crate::MemoryHit;

mod associations;
mod words;
pub(crate) use words::KeptWords;
use words::{Index, Question, State};

use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The source of candidates for all three TACT tiers in one turn.
#[derive(Clone, Copy)]
pub struct RecallReader<'a> {
    store: &'a SqliteStore,
    scope: Visibility,
    at: Option<DateTime<Utc>>,
    session: Option<&'a str>,
    keeps_words: bool,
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
            keeps_words: true,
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
            keeps_words: true,
        }
    }

    pub(in crate::sqlite_store) fn kept_words(&self) -> MutexGuard<'_, Option<KeptWords>> {
        self.kept_words.lock().unwrap_or_else(|poisoned| {
            let mut kept = poisoned.into_inner();
            *kept = None;
            kept
        })
    }

    /// How many words of past questions this handle keeps lists for. None
    /// are left after a deletion.
    #[doc(hidden)]
    pub fn kept_word_count(&self) -> usize {
        self.kept_words().as_ref().map_or(0, KeptWords::len)
    }

    /// Bring the kept word lists to the state that `snapshot` shows. `main`
    /// must be the writing connection, which alone knows what changed.
    fn follow_words(&self, main: &Connection, snapshot: &Connection, state: State) -> Result<()> {
        let mut kept = self.kept_words();
        // An error leaves nothing half done.
        *kept = Some(KeptWords::follow(kept.take(), main, snapshot, state)?);
        Ok(())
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

/// The end of a record that was never given one. Nearly all share it.
fn open_end() -> DateTime<Utc> {
    static END: std::sync::OnceLock<DateTime<Utc>> = std::sync::OnceLock::new();
    *END.get_or_init(|| {
        super::super::parse_store_time(super::super::VALID_TO_SENTINEL).expect("valid sentinel")
    })
}

/// Stands for every record that ends at [`open_end`].
const ALL: i64 = i64::MIN;

#[cfg(test)]
thread_local! {
    /// How often this thread looked at every record to renew a view.
    static PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A reader who may see at most one record in so many gets an index of those
/// records alone. Reading the lists of the whole store would cost more.
const FEW: usize = 24;

pub(crate) struct RecallProjection {
    scope: Visibility,
    timed: bool,
    interval: Interval,
    // Every moment at which a clock begins or stops to admit a record, with
    // the record's row number. A clock that leaves `interval` then reads
    // again only the records with a moment between the old clock and the
    // new one. The moment of an older version may stay behind: it costs one
    // needless look at that row. Holds no text and no key.
    edges: BTreeSet<(DateTime<Utc>, i64)>,
    revision: State,
    active: HashSet<String>,
    excluded: HashSet<String>,
    // The row numbers of the same notes.
    hidden: HashSet<i64>,
    // How many records there are, the sum of their row numbers, and the
    // highest of these.
    records: usize,
    sum: i64,
    newest: i64,
    // Built on demand, for a reader who sees few records.
    copy: Option<Connection>,
    // The full-text index does not match the records, or nobody knows how it
    // scores them. The copy is made from the records themselves.
    damaged: bool,
    // The state of the kept word lists that this read may use. Without one
    // it reads the full-text index anew, into lists of its own.
    words: Option<State>,
    own: Option<KeptWords>,
}

impl RecallProjection {
    fn empty(scope: Visibility, timed: bool) -> Self {
        Self {
            scope,
            timed,
            interval: Interval::default(),
            edges: BTreeSet::new(),
            revision: State {
                others: i64::MIN,
                ..State::default()
            },
            active: HashSet::new(),
            excluded: HashSet::new(),
            hidden: HashSet::new(),
            records: 0,
            sum: 0,
            newest: 0,
            copy: None,
            damaged: false,
            words: None,
            own: None,
        }
    }

    /// Whether to rank the admitted records in an index of their own: they
    /// are at most one in `many`, or the shared index is of no use.
    fn needs_copy(&self, many: usize) -> bool {
        let admitted = self.records.saturating_sub(self.hidden.len());
        !self.hidden.is_empty() && (self.damaged || admitted.saturating_mul(many) <= self.records)
    }

    fn copy(&mut self, conn: &Connection, fusion: bool) -> Result<Option<&Connection>> {
        if self.copy.is_none() && self.needs_copy(FEW) {
            self.copy = Some(build_index(conn, &self.excluded, fusion)?);
        }
        Ok(self.copy.as_ref())
    }

    /// The bounds between which a clock at `now` admits the same records.
    fn around(&self, now: DateTime<Utc>) -> Interval {
        use std::ops::Bound::{Excluded, Unbounded};
        Interval {
            since: self
                .edges
                .range(..=(now, i64::MAX))
                .next_back()
                .map(|e| e.0),
            until: self
                .edges
                .range((Excluded((now, i64::MAX)), Unbounded))
                .next()
                .map(|e| e.0),
        }
    }

    /// The rows with a moment between the known interval and a clock that
    /// lies outside it. `None` if they are so many that looking at every
    /// record costs no more.
    fn crossed(&self, now: DateTime<Utc>) -> Option<Vec<i64>> {
        use std::ops::Bound::{Excluded, Included};
        let passed = match (self.interval.since, self.interval.until) {
            (_, Some(until)) if until <= now => {
                (Included((until, i64::MIN)), Included((now, i64::MAX)))
            }
            (Some(since), _) if now < since => {
                (Excluded((now, i64::MAX)), Included((since, i64::MAX)))
            }
            _ => return Some(Vec::new()),
        };
        let most = (self.records / 16).max(64);
        let mut rows = Vec::new();
        for &(_, row) in self.edges.range(passed) {
            if row == ALL || rows.len() == most {
                return None;
            }
            rows.push(row);
        }
        Some(rows)
    }
}

fn track_metadata(conn: &Connection) -> Result<()> {
    if !conn.is_readonly(rusqlite::MAIN_DB)? {
        // Signal changes and delivery writes never change the indexed
        // corpus. The content revision already covers edits to the body,
        // timestamps, identifier, audience and key. Descriptions and wings
        // change nothing about who may see a record. The last rows that got
        // one are kept, by count.
        conn.execute_batch(&format!(
            "CREATE TEMP TABLE IF NOT EXISTS recall_metadata(
                 n INTEGER NOT NULL, descriptions INTEGER NOT NULL);
             INSERT INTO recall_metadata
                 SELECT 0,0 WHERE NOT EXISTS(SELECT 1 FROM recall_metadata);
             CREATE TEMP TABLE IF NOT EXISTS recall_descriptions(
                 n INTEGER PRIMARY KEY, row INTEGER NOT NULL);
             CREATE TEMP TRIGGER IF NOT EXISTS recall_describe
             AFTER UPDATE OF description,wing ON main.memories
             WHEN old.description IS NOT new.description OR old.wing IS NOT new.wing
             BEGIN UPDATE recall_metadata SET descriptions=descriptions+1;
                   INSERT INTO recall_descriptions
                       SELECT descriptions,new.rowid FROM recall_metadata;
                   DELETE FROM recall_descriptions WHERE n <=
                       (SELECT descriptions FROM recall_metadata)-{CHANGE_LOG}; END;
             CREATE TEMP TRIGGER IF NOT EXISTS recall_rename
             AFTER UPDATE OF key,id ON main.memories
             WHEN old.id IS NOT new.id OR old.key IS NOT new.key
             BEGIN UPDATE recall_metadata SET n=n+1; END;
             CREATE TEMP TRIGGER IF NOT EXISTS recall_hide AFTER INSERT ON main.consolidation_edges
             BEGIN UPDATE recall_metadata SET n=n+1; END;
             CREATE TEMP TRIGGER IF NOT EXISTS recall_move AFTER UPDATE ON main.consolidation_edges
             BEGIN UPDATE recall_metadata SET n=n+1; END;
             CREATE TEMP TRIGGER IF NOT EXISTS recall_reveal AFTER DELETE ON main.consolidation_edges
             BEGIN UPDATE recall_metadata SET n=n+1; END;"
        ))?;
    }
    Ok(())
}

/// Rows with a new description or wing. `None` if some are no longer known.
fn described_rows(conn: &Connection, from: u64, to: u64) -> Result<Option<Vec<i64>>> {
    if to <= from || to - from > CHANGE_LOG {
        return Ok(None);
    }
    let mut read =
        conn.prepare_cached("SELECT row FROM temp.recall_descriptions WHERE n > ?1 AND n <= ?2")?;
    let rows = read
        .query_map([from, to], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok((rows.len() as u64 == to - from).then_some(rows))
}

fn stamp(conn: &Connection) -> Result<State> {
    let (records, others, _) = SqliteStore::projection_revision(conn)?;
    let (names, descriptions) = if conn.is_readonly(rusqlite::MAIN_DB)? {
        (0, 0)
    } else {
        conn.prepare_cached("SELECT n,descriptions FROM temp.recall_metadata")?
            .query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?
    };
    Ok(State {
        records,
        descriptions,
        names,
        others,
    })
}

/// A lock, unless another thread keeps it for longer than `patience`. If the
/// last wait was in vain, try only for a moment until the lock is free again.
fn wait_for<'a, T>(
    lock: &'a Mutex<T>,
    patience: Duration,
    in_vain: &AtomicBool,
) -> Option<MutexGuard<'a, T>> {
    const PAUSE: Duration = Duration::from_micros(100);
    let mut free = (0..100).find_map(|_| {
        let free = lock.try_lock().ok();
        if free.is_none() {
            std::thread::yield_now();
        }
        free
    });
    if free.is_none() && !in_vain.load(Relaxed) {
        let start = Instant::now();
        while free.is_none() && start.elapsed() + PAUSE < patience {
            std::thread::sleep(PAUSE);
            free = lock.try_lock().ok();
        }
    }
    in_vain.store(free.is_none(), Relaxed);
    free
}

/// Whether any record was merged into a summary.
fn merged_records(conn: &Connection) -> Result<bool> {
    let mut any = conn.prepare_cached("SELECT 1 FROM consolidation_edges LIMIT 1")?;
    Ok(any.exists([])?)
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
    /// Ask the full-text index itself, and keep no word of the question. For
    /// checking that a deleted note cannot be found.
    #[doc(hidden)]
    pub fn keeping_nothing(mut self) -> Self {
        self.keeps_words = false;
        self
    }

    /// The writing connection. Another search holds it for microseconds and
    /// a save for milliseconds, but a long write can hold it for seconds. So
    /// wait no longer than SQL alone would take to rank all notes.
    fn writer(&self) -> Option<MutexGuard<'_, Connection>> {
        const PER_NOTE: Duration = Duration::from_nanos(500);
        let notes = self.store.kept_words().as_ref().map_or(0, KeptWords::notes);
        let patience = PER_NOTE.saturating_mul(u32::try_from(notes).unwrap_or(u32::MAX));
        wait_for(&self.store.conn, patience, &self.store.writer_is_slow)
    }

    /// Pin a snapshot and name the state it shows. Only the writing
    /// connection counts changes, so no local write may commit meanwhile.
    /// `None` if that connection stays busy.
    fn pin(&self, snapshot: &Connection) -> Result<Option<State>> {
        let Some(main) = self.writer() else {
            return Ok(None);
        };
        if !main.is_autocommit() {
            return Ok(None);
        }
        self.track_locations(&main)?;
        let state = stamp(&main)?;
        snapshot
            .prepare_cached("SELECT 1 FROM memories LIMIT 1")?
            .exists([])?;
        if stamp(&main)? != state {
            return Ok(None);
        }
        self.store.follow_words(&main, snapshot, state)?;
        Ok(Some(state))
    }

    fn track_locations(&self, conn: &Connection) -> Result<()> {
        if self.store.location_tracking.get().is_none() {
            track_metadata(conn)?;
            let _ = self.store.location_tracking.set(());
        }
        Ok(())
    }

    /// When the previous check admitted every record, allow separate WAL
    /// readers to score words in parallel. Pin a snapshot *before* checking
    /// the cache revision on its original connection. This order covers a
    /// concurrent commit on another handle. Keep local writes excluded until
    /// the handoff is complete. A less trusted audience, a new session or a
    /// clock outside the known interval must satisfy its own constraints.
    /// The view returned leaves nothing out.
    fn admits_all(
        &self,
        snapshot: &Connection,
        by_words: bool,
    ) -> Result<Option<RecallProjection>> {
        let mut view = RecallProjection::empty(self.scope, self.at.is_some());
        let by_words = by_words && self.keeps_words;
        if self.is_plain() {
            let pooled = !self.store.readers.is_empty();
            if by_words && pooled {
                view.words = self.pin(snapshot)?;
            }
            let merged = merged_records(snapshot)?;
            if by_words && !pooled && !merged {
                // The snapshot is the writing connection's own.
                let state = stamp(snapshot)?;
                self.store.follow_words(snapshot, snapshot, state)?;
                view.words = Some(state);
            }
            return Ok((!merged).then_some(view));
        }
        let Some(main) = self.writer() else {
            return Ok(None);
        };
        if !main.is_autocommit() {
            return Ok(None);
        }
        let cache = self
            .store
            .recall_projection
            .lock()
            .map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let Some(p) = cache.as_ref() else {
            return Ok(None);
        };
        if !p.excluded.is_empty()
            || visibility_rank(self.scope) > visibility_rank(p.scope)
            || self.at.is_some_and(|t| !p.timed || !p.interval.contains(t))
        {
            return Ok(None);
        }
        snapshot
            .prepare_cached("SELECT 1 FROM memories LIMIT 1")?
            .exists([])?;
        if p.revision != stamp(&main)? || !session_members(snapshot, self.session)?.is_empty() {
            return Ok(None);
        }
        if by_words {
            self.store.follow_words(&main, snapshot, p.revision)?;
            view.words = Some(p.revision);
        }
        Ok(Some(view))
    }

    /// Neither a clock, a session nor an audience leaves a record out.
    fn is_plain(&self) -> bool {
        self.at.is_none() && self.session.is_none() && self.scope == Visibility::Private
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
        let active = session_members(conn, self.session)?;
        view.refresh(conn, self, State::default(), active)?;
        read(conn, &mut view)
    }

    fn read<T>(
        &self,
        read: impl FnOnce(&Connection, &mut RecallProjection) -> Result<T>,
    ) -> Result<T> {
        self.view(false, read)
    }

    /// `by_words` if the read ranks by words, and so needs their lists.
    fn view<T>(
        &self,
        by_words: bool,
        read: impl FnOnce(&Connection, &mut RecallProjection) -> Result<T>,
    ) -> Result<T> {
        if !self.store.readers.is_empty() || self.is_plain() {
            let pool = self.store.read_conn();
            let conn = pool.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            if !conn.is_autocommit() {
                return self.uncommitted(&conn, read);
            }
            if self.store.readers.is_empty() {
                self.track_locations(&conn)?;
            }
            let snapshot = conn.unchecked_transaction()?;
            if let Some(mut all) = self.admits_all(&snapshot, by_words)? {
                return read(&snapshot, &mut all);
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
        self.track_locations(&conn)?;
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
        p.words = None;
        if by_words && self.keeps_words {
            self.store.follow_words(&tx, &tx, revision)?;
            p.words = Some(revision);
        }
        let p = cache.insert(p);
        let found = read(&tx, p);
        p.own = None;
        found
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
        self.view(true, |conn, p| {
            let mut hits = self.by_words(conn, p, query, max, wing)?;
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

    fn by_words(
        &self,
        conn: &Connection,
        p: &mut RecallProjection,
        query: &WordQuery,
        max: usize,
        wing: Option<&str>,
    ) -> Result<Vec<MemoryHit>> {
        if query.stemmed.is_empty() {
            return Ok(Vec::new());
        }
        let fusion = self.store.fusion;
        if let Some(copy) = p.copy(conn, fusion)? {
            return word_search(conn, fusion, query, max, self.scope, wing, Some(copy));
        }
        let depth = if fusion { fusion_depth(max) } else { max };
        let porter = self.best(conn, p, Index::Stemmed, &query.stemmed, wing, depth)?;
        let raw = match fusion {
            true => self.best(conn, p, Index::Raw, &query.raw, wing, depth)?,
            false => Some(Vec::new()),
        };
        match (porter, raw) {
            (Some(porter), Some(raw)) if fusion => {
                fetch_ids(conn, &fuse_rankings(&porter, &raw, max))
            }
            (Some(ids), Some(_)) => fetch_ids(conn, &ids),
            _ => {
                let copy = p.copy(conn, fusion)?;
                word_search(conn, fusion, query, max, self.scope, wing, copy)
            }
        }
    }

    /// The lists for any of the phrases. `None` if only SQL can rank them:
    /// the index itself for who sees every record, a copy for anyone else.
    fn question(
        &self,
        conn: &Connection,
        p: &mut RecallProjection,
        index: Index,
        phrases: &[String],
    ) -> Result<Option<Question>> {
        let whole = p.hidden.is_empty();
        let usable =
            |question: &Question| question.exact() && (whole || question.covers(p.records, p.sum));
        if let Some(state) = p.words {
            let mut kept = self.store.kept_words();
            let kept = kept.as_mut().filter(|kept| kept.state == state);
            if let Some(kept) = kept.filter(|kept| kept.exact(index)) {
                let question = kept.question(conn, index, phrases)?;
                if usable(&question) {
                    return Ok(Some(question));
                }
            }
        }
        if whole {
            return Ok(None);
        }
        // Read the index anew. These lists end with the read.
        let own = p
            .own
            .get_or_insert_with(|| KeptWords::new(State::default()));
        let question = own.question(conn, index, phrases)?;
        if !usable(&question) {
            p.damaged = true;
            return Ok(None);
        }
        Ok(Some(question))
    }

    /// IDs of the best `max` notes for any of the phrases, best first.
    /// `None` if only SQL can rank them as SQL would.
    fn best(
        &self,
        conn: &Connection,
        p: &mut RecallProjection,
        index: Index,
        phrases: &[String],
        wing: Option<&str>,
        max: usize,
    ) -> Result<Option<Vec<String>>> {
        let Some(question) = self.question(conn, p, index, phrases)? else {
            return Ok(None);
        };
        let inside = wing
            .map(|wing| {
                conn.prepare_cached("SELECT rowid FROM memories WHERE wing=?1")?
                    .query_map([wing], |r| r.get(0))?
                    .collect::<rusqlite::Result<Vec<i64>>>()
            })
            .transpose()?;
        // `id` settles ties, as in `word_search`.
        let mut find = conn.prepare_cached("SELECT id FROM memories WHERE rowid=?1")?;
        let mut found = Vec::new();
        for (row, score) in question.best(&p.hidden, inside.as_deref(), max) {
            match find
                .query_row([row], |r| r.get::<_, String>(0))
                .optional()?
            {
                Some(id) => found.push((score, id)),
                None => {
                    p.damaged = true;
                    return Ok(None);
                }
            }
        }
        found.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        found.truncate(max);
        Ok(Some(found.into_iter().map(|(_, id)| id).collect()))
    }

    /// Whether an admitted record holds any of the phrases.
    fn holds(
        &self,
        conn: &Connection,
        p: &mut RecallProjection,
        index: Index,
        phrases: &[String],
    ) -> Result<bool> {
        let copied = p.copy(conn, self.store.fusion)?.is_some();
        let question = match copied || p.hidden.is_empty() {
            true => None,
            false => self.question(conn, p, index, phrases)?,
        };
        let Some(question) = question else {
            let (table, all) = (index.table(), p.copy(conn, self.store.fusion)?);
            let mut any = all.unwrap_or(conn).prepare_cached(&format!(
                "SELECT 1 FROM {table} WHERE {table} MATCH ?1 LIMIT 1"
            ))?;
            return Ok(any.exists([any_phrase(phrases)])?);
        };
        let mut find = conn.prepare_cached("SELECT 1 FROM memories WHERE rowid=?1")?;
        for row in question.rows().filter(|row| !p.hidden.contains(row)) {
            if find.exists([row])? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Check expansion candidates against exactly the same tokenizer, scope
    /// and posting lists as search. A word in an excluded row cannot use up
    /// the remaining term budget or change a proximity calculation.
    pub fn vocabulary_filter(&self, terms: &[String]) -> Result<Vec<String>> {
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        self.view(true, |conn, p| {
            let mut kept = Vec::with_capacity(terms.len());
            for term in terms.iter().filter(|t| !t.is_empty()) {
                if self.holds(conn, p, Index::Stemmed, &[stemmed_match_term(term)])?
                    || (self.store.fusion
                        && self.holds(conn, p, Index::Raw, &raw_match_terms(term))?)
                {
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
        revision: State,
        active: HashSet<String>,
    ) -> Result<()> {
        // Local edits and session moves are usually tiny. Keep a conservative
        // clock interval: retaining a boundary for an old version can cause
        // an early rebuild but never allows a stale row through.
        let steady = self.scope == reader.scope
            && self.timed == reader.at.is_some()
            && self.revision.others == revision.others
            && self.revision.names == revision.names
            // A new date leaves the old one behind until the next full pass.
            && self.edges.len() <= 4 * self.records + 1_000;
        // A clock outside the interval moves only the records in between.
        let moved = reader
            .at
            .filter(|&at| steady && !self.interval.contains(at));
        let passed = moved.and_then(|at| self.crossed(at));
        let can_patch = steady && (moved.is_none() || passed.is_some());
        let described = self.copy.is_some() && self.revision.descriptions != revision.descriptions;
        let same = self.revision.records == revision.records && self.active == active;
        if can_patch && moved.is_none() && same && !described {
            self.revision = revision;
            return Ok(());
        }
        let mut changes = if !can_patch {
            None
        } else if self.revision.records == revision.records {
            Some(Vec::new())
        } else {
            SqliteStore::changed_keys(conn, self.revision.records, revision.records)?
        };
        if let Some(keys) = changes.as_mut() {
            let mut lookup = conn.prepare_cached("SELECT key FROM memories WHERE id=?1")?;
            for id in self.active.symmetric_difference(&active) {
                if let Some(key) = lookup.query_row([id], |r| r.get(0)).optional()? {
                    keys.push(key);
                }
            }
            let (from, to) = (self.revision.descriptions, revision.descriptions);
            if let Some(rows) = described
                .then(|| described_rows(conn, from, to))
                .transpose()?
            {
                let mut lookup = conn.prepare_cached("SELECT key FROM memories WHERE rowid=?1")?;
                for row in rows.iter().flatten() {
                    keys.extend(
                        lookup
                            .query_row([row], |r| r.get::<_, String>(0))
                            .optional()?,
                    );
                }
                self.copy = self.copy.take().filter(|_| rows.is_some());
            }
            let mut lookup = conn.prepare_cached("SELECT key FROM memories WHERE rowid=?1")?;
            for row in passed.iter().flatten() {
                keys.extend(
                    lookup
                        .query_row([row], |r| r.get::<_, String>(0))
                        .optional()?,
                );
            }
            keys.sort_unstable();
            keys.dedup();
            // What the records not read again allow at the new clock. Those
            // read again narrow it further, as any changed record does.
            if let Some(at) = moved {
                self.interval = self.around(at);
            }
        }
        self.revision = revision;
        self.active = active;
        let observed = reader.store.observation_time();
        // A first read looks at every record. Do not ask each one what holds
        // for all: a Private reader sees any audience, and most stores never
        // merge records.
        let rank = match reader.scope {
            Visibility::Private => "0",
            _ => VIS_RANK_SQL,
        };
        let merged = match merged_records(conn)? {
            true => "EXISTS(SELECT 1 FROM consolidation_edges c WHERE c.source_key=m.key)",
            false => "0",
        };
        let columns = format!(
            "m.id,{rank},{observed},COALESCE(m.valid_from,m.created_at),m.valid_to,{merged},m.rowid"
        );
        if let Some(keys) = changes {
            let mut stmt =
                conn.prepare_cached(&format!("SELECT {columns} FROM memories m WHERE m.key=?1"))?;
            // The copy never owns a memory, only postings and tie breakers.
            let copy = self.copy.take();
            let write = copy
                .as_ref()
                .map(Connection::unchecked_transaction)
                .transpose()?;
            let mut intact = true;
            let known = self.newest;
            for key in keys {
                let mut rows = stmt.query([&key])?;
                let Some(row) = rows.next()? else { continue };
                let (number, admitted) = self.observe(row, reader.at)?;
                if number > known {
                    self.count(number);
                }
                if let Some(index) = write.as_deref().filter(|_| intact) {
                    intact = add_if_new(index, conn, &key, admitted, reader.store.fusion)?;
                }
            }
            write.map(rusqlite::Transaction::commit).transpose()?;
            // Building it again costs more than a few searches.
            self.copy = copy.filter(|_| intact && self.needs_copy(FEW / 2));
        } else {
            self.scope = reader.scope;
            self.timed = reader.at.is_some();
            self.interval = Interval::default();
            self.edges.clear();
            self.excluded.clear();
            self.hidden.clear();
            #[cfg(test)]
            PASSES.with(|n| n.set(n.get() + 1));
            (self.records, self.sum, self.newest) = (0, 0, 0);
            (self.copy, self.damaged) = (None, false);
            let mut stmt = conn.prepare_cached(&format!("SELECT {columns} FROM memories m"))?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let (number, _) = self.observe(row, reader.at)?;
                self.count(number);
            }
        }
        Ok(())
    }

    /// Count a record not seen before.
    fn count(&mut self, number: i64) {
        self.records += 1;
        self.sum = self.sum.wrapping_add(number);
    }

    /// The row number of a record, and whether this reader may see it.
    fn observe(
        &mut self,
        row: &rusqlite::Row<'_>,
        at: Option<DateTime<Utc>>,
    ) -> Result<(i64, bool)> {
        let id = row.get_ref(0)?.as_str()?;
        let mut admitted = row.get::<_, i64>(1)? >= visibility_rank(self.scope)
            && !self.active.contains(id)
            && !row.get::<_, bool>(5)?;
        let number: i64 = row.get(6)?;
        if let Some(now) = at.filter(|_| admitted) {
            admitted = prior_window(row, 2, 3)?.is_some_and(|w| {
                self.interval.split(w.start, now);
                self.interval.split(w.end, now);
                self.edges.insert((w.start, number));
                let ends = if w.end == open_end() { ALL } else { number };
                self.edges.insert((w.end, ends));
                w.contains(now)
            });
        }
        self.newest = self.newest.max(number);
        if !admitted {
            self.excluded.insert(id.to_owned());
            self.hidden.insert(number);
        } else if !self.hidden.is_empty() {
            self.excluded.remove(id);
            self.hidden.remove(&number);
        }
        Ok((number, admitted))
    }
}

/// Add a record to the copy, if the reader may see it. False if the copy
/// holds it already, and so must be built anew: in an index without content,
/// FTS5 goes on counting the row and the words of a deleted note, and the
/// score of every other note depends on these counts.
fn add_if_new(
    index: &Connection,
    conn: &Connection,
    key: &str,
    admitted: bool,
    fusion: bool,
) -> Result<bool> {
    let mut held = index.prepare_cached("SELECT 1 FROM memories WHERE key=?1")?;
    if held.exists([key])? {
        return Ok(false);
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
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite_store::SqliteStoreConfig;
    use tempfile::TempDir;

    #[test]
    fn a_short_wait_is_worth_it_and_a_vain_one_not_repeated() {
        let (lock, in_vain) = (&Mutex::new(()), &AtomicBool::new(false));
        let long = Duration::from_secs(60);
        std::thread::scope(|threads| {
            // Other threads ask while this one holds the lock.
            let ask = |patience| {
                threads.spawn(move || {
                    let start = Instant::now();
                    let free = wait_for(lock, patience, in_vain).is_some();
                    (free, start.elapsed() < long / 2)
                })
            };
            let held = lock.lock().unwrap();
            assert_eq!(ask(Duration::from_millis(5)).join().unwrap(), (false, true));
            assert_eq!(ask(long).join().unwrap(), (false, true));
            drop(held);
            assert_eq!(ask(Duration::ZERO).join().unwrap(), (true, true));
            // The lock was free again, so the next one waits.
            let held = lock.lock().unwrap();
            let waiting = ask(long);
            std::thread::sleep(Duration::from_millis(20));
            drop(held);
            assert_eq!(waiting.join().unwrap(), (true, true));
        });
    }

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

    /// Notes in order, each with its score to the last bit.
    type Ranks = Vec<(String, u64)>;

    fn questions(fusion: bool) -> Vec<(Index, Vec<String>)> {
        let mut all = Vec::new();
        for words in ["catalog", "gardens", "ferry", "catalog harbour autumn"] {
            let words: Vec<_> = words.split(' ').map(String::from).collect();
            let query = WordQuery::new(&words, fusion);
            all.push((Index::Stemmed, query.stemmed));
            if fusion {
                all.push((Index::Raw, query.raw));
            }
        }
        all
    }

    /// What a small index answers, scored and sorted as in `word_search`.
    fn ranks(index: &Connection, fusion: bool) -> Result<Ranks> {
        let mut ranks = Vec::new();
        for (channel, phrases) in questions(fusion) {
            let table = channel.table();
            let bm25 = match channel {
                Index::Stemmed => format!("bm25({table}, 1.0, 1.0, 0.5)"),
                Index::Raw => format!("bm25({table})"),
            };
            let mut read = index.prepare(&format!(
                "SELECT m.id,{bm25} FROM {table} f JOIN memories m ON m.rowid = f.rowid
                 WHERE {table} MATCH ?1 ORDER BY {bm25}, m.id"
            ))?;
            let rows = read.query_map([any_phrase(&phrases)], |r| {
                Ok((r.get(0)?, r.get::<_, f64>(1)?.to_bits()))
            })?;
            ranks.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);
        }
        Ok(ranks)
    }

    /// The same for the small index of the last search. `true` if it is the
    /// one that this function saw before.
    fn small_index(store: &SqliteStore, fusion: bool) -> Result<(Ranks, bool)> {
        let view = store.recall_projection.lock().unwrap();
        let index = view.as_ref().unwrap().copy.as_ref();
        let index = index.expect("a small index");
        let seen = index.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 1;
        index.pragma_update(None, "user_version", 1)?;
        Ok((ranks(index, fusion)?, seen))
    }

    /// Notes of two to seven words, one a minute, all but every `few`th private.
    fn add_notes(conn: &Connection, notes: std::ops::Range<usize>, few: usize) -> Result<()> {
        let words = ["catalog", "gardens", "autumn", "harbour", "ferry"];
        let tx = conn.unchecked_transaction()?;
        for n in notes {
            let text: Vec<_> = (0..2 + n % 6).map(|w| words[(n / 3 + w * w) % 5]).collect();
            let at = "2023-01-01T00:00:00Z".parse::<DateTime<Utc>>()?
                + chrono::Duration::minutes(n as i64);
            tx.execute(
                "INSERT INTO memories(id,key,content,visibility,created_at) VALUES(?1,?1,?2,?3,?4)",
                params![
                    format!("n{n:04}"),
                    text.join(" "),
                    if n % few == 0 { "public" } else { "private" },
                    at.to_rfc3339(),
                ],
            )?;
        }
        Ok(tx.commit()?)
    }

    /// FTS5 counts a deleted row for ever in an index without content, and
    /// every score depends on that count. So the small index may grow, but
    /// once a note leaves it, it must be built anew.
    #[test]
    fn a_small_index_scores_as_if_built_anew() -> Result<()> {
        let mut wrong = Vec::new();
        for fusion in [false, true] {
            let dir = TempDir::new()?;
            let path = dir.path().join("memory.db");
            let open = |read_only| {
                let config = SqliteStoreConfig {
                    read_only,
                    fts_fusion: fusion,
                    ..Default::default()
                };
                SqliteStore::open_with_config(&path, &config)
            };
            let store = open(false)?;
            add_notes(&store.conn.lock().unwrap(), 0..900, 31)?;
            store.conn.lock().unwrap().execute_batch(
                "INSERT INTO memory_sessions(memory_id,session_id)
                 VALUES('n0000','now'),('n0031','now'),('n0062','now')",
            )?;
            // The clock never moves.
            let clock = "2100-01-01T00:00:00Z".parse::<DateTime<Utc>>()?;
            let ask = |s: &SqliteStore, session| -> Result<_> {
                let terms = ["catalog", "gardens", "harbour"].map(String::from);
                let reader = s.recall_reader(Visibility::Public, clock, Some(session));
                let found = reader.search(&terms, 8, None)?;
                let found: Vec<_> = found.into_iter().map(|h| (h.key, h.content)).collect();
                let (ranks, seen) = small_index(s, fusion)?;
                Ok((found, ranks, seen))
            };
            let steps = [
                ("a first question", "", "other"),
                (
                    "a new note",
                    "INSERT INTO memories(id,key,content,visibility)
                     VALUES('new','new','ferry gardens','public')",
                    "other",
                ),
                ("a question in a session", "", "now"),
                ("a question after it", "", "other"),
                ("a second question in the session", "", "now"),
                (
                    "a correction",
                    "UPDATE memories SET content='catalog ferry' WHERE id='n0310'",
                    "now",
                ),
                (
                    "a correction dated after the clock",
                    "UPDATE memories SET content='harbour',created_at='2200-01-01T00:00:00Z'
                     WHERE id='n0279'",
                    "now",
                ),
                (
                    "a note that ended",
                    "UPDATE memories SET valid_to='2024-01-01T00:00:00Z' WHERE id='n0248'",
                    "now",
                ),
                (
                    "a description",
                    "UPDATE memories SET description='harbour lights' WHERE id='n0341'",
                    "now",
                ),
                (
                    "a note made private",
                    "UPDATE memories SET visibility='private' WHERE id='n0372'",
                    "now",
                ),
                (
                    "a deleted note",
                    "DELETE FROM memories WHERE id='n0403'",
                    "now",
                ),
                // Both are read before the next question, the one that is
                // new to the small index last.
                (
                    "a note made private and a new one",
                    "UPDATE memories SET visibility='private' WHERE id='n0434';
                     INSERT INTO memories(id,key,content,visibility)
                     VALUES('z','z','ferry gardens','public')",
                    "now",
                ),
            ];
            for (what, change, session) in steps {
                store.conn.lock().unwrap().execute_batch(change)?;
                let (found, ranks, seen) = ask(&store, session)?;
                let fresh = ask(&open(true)?, session)?;
                if (&found, &ranks) != (&fresh.0, &fresh.1) {
                    let scores = ranks.iter().zip(&fresh.1).filter(|(a, b)| a.1 != b.1);
                    wrong.push((what, fusion, scores.count(), ranks.len(), found == fresh.0));
                }
                // Growth alone is no reason to build it again.
                if what == "a new note" {
                    assert!(seen, "{what}, fusion={fusion}");
                }
            }
        }
        let shape = "(after, fusion, other scores, of, same answer)";
        assert!(wrong.is_empty(), "{shape}: {wrong:?}");
        Ok(())
    }

    /// The small index is built for at most one note in 24 and may grow to
    /// one in 12. A view built anew at that size reads the shared lists. Both
    /// score as an index of just these notes does.
    #[test]
    fn a_small_index_that_grew_scores_as_the_shared_lists() -> Result<()> {
        for fusion in [false, true] {
            let dir = TempDir::new()?;
            let path = dir.path().join("memory.db");
            let open = |read_only| {
                let config = SqliteStoreConfig {
                    read_only,
                    fts_fusion: fusion,
                    ..Default::default()
                };
                SqliteStore::open_with_config(&path, &config)
            };
            let store = open(false)?;
            let clock = "2100-01-01T00:00:00Z".parse::<DateTime<Utc>>()?;
            let ask = |s: &SqliteStore| -> Result<Vec<_>> {
                let terms = ["catalog", "gardens", "harbour"].map(String::from);
                let reader = s.recall_reader(Visibility::Public, clock, None);
                let found = reader.search(&terms, 8, None)?;
                Ok(found.into_iter().map(|h| (h.key, h.content)).collect())
            };
            add_notes(&store.conn.lock().unwrap(), 0..900, 31)?;
            ask(&store)?;
            small_index(&store, fusion)?;
            add_notes(&store.conn.lock().unwrap(), 900..925, 1)?;
            let found = ask(&store)?;
            let (grown, seen) = small_index(&store, fusion)?;
            assert!(seen);
            let anew = {
                let view = store.recall_projection.lock().unwrap();
                let p = view.as_ref().unwrap();
                assert!(p.needs_copy(FEW / 2) && !p.needs_copy(FEW));
                build_index(&store.conn.lock().unwrap(), &p.excluded, fusion)?
            };
            assert_eq!(ranks(&anew, fusion)?, grown, "fusion={fusion}");

            let fresh = open(true)?;
            assert_eq!(ask(&fresh)?, found, "fusion={fusion}");
            let reader = fresh.recall_reader(Visibility::Public, clock, None);
            let lists = reader.view(true, |conn, p| {
                assert!(p.copy(conn, fusion)?.is_none());
                let mut find = conn.prepare("SELECT id FROM memories WHERE rowid=?1")?;
                let mut ranks = Ranks::new();
                for (channel, phrases) in questions(fusion) {
                    let question = reader.question(conn, p, channel, &phrases)?;
                    let question = question.expect("scores as bm25()");
                    let mut best = Vec::new();
                    for (row, score) in question.best(&p.hidden, None, 1000) {
                        best.push((-score, find.query_row([row], |r| r.get::<_, String>(0))?));
                    }
                    best.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                    ranks.extend(best.into_iter().map(|(score, id)| (id, score.to_bits())));
                }
                Ok(ranks)
            })?;
            assert_eq!(lists, grown, "fusion={fusion}");

            // A note that leaves it ends the small index for good.
            assert!(store.invalidate_at("n0310", "2024-01-01T00:00:00Z")?);
            assert_eq!(ask(&store)?, ask(&open(true)?)?, "fusion={fusion}");
            let view = store.recall_projection.lock().unwrap();
            assert!(view.as_ref().unwrap().copy.is_none());
        }
        Ok(())
    }

    #[test]
    fn edits_session_moves_and_backtracking_match_a_fresh_view() -> Result<()> {
        // With many private records, the few others have an index of their own.
        for (fusion, private) in [(false, 0), (true, 0), (false, 200), (true, 200)] {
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
            for n in 0..private {
                sql(&format!(
                    "INSERT INTO memories(id,key,content,visibility) VALUES('x{n}','x{n}','catalog','private')"
                ))?;
            }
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
                // A new note takes the row number of the newest one if that is
                // gone.
                "INSERT INTO memories(id,key,content,visibility) VALUES('y','y','catalog','private')",
                "DELETE FROM memories WHERE id='y'",
                "INSERT INTO memories(id,key,content,wing,visibility,created_at)
                 VALUES ('r','r','catalog','museum','public','2023-01-01T00:00:04Z')",
                "DELETE FROM memories WHERE id='r';
                 INSERT INTO memories(id,key,content,wing,visibility,created_at)
                 VALUES ('s','s','catalog','museum','public','2023-01-01T00:00:05Z')",
                // The last three come from another program, which leaves no
                // trace of what it changed.
                "INSERT INTO memories(id,key,content,visibility) VALUES('z','z','catalog','private')",
                "DELETE FROM memories WHERE id='z'",
                "INSERT INTO memories(id,key,content,wing,visibility,created_at)
                 VALUES ('t','t','catalog','museum','public','2023-01-01T00:00:06Z')",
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
                if i + 3 < edits.len() {
                    sql(edit)?;
                } else {
                    Connection::open(&path)?.execute_batch(edit)?;
                }
                let fresh = SqliteStore::open_with_config(
                    &path,
                    &SqliteStoreConfig {
                        read_only: true,
                        fts_fusion: fusion,
                        ..Default::default()
                    },
                )?;
                for wing in [None, Some("museum")] {
                    let before = words::READS.get();
                    let found = query(&store, at, wing)?;
                    // Reading every list again would go unnoticed, because
                    // the results stay correct.
                    if (1..=14).contains(&i) {
                        assert_eq!(words::READS.get(), before, "{edit}");
                    }
                    assert_eq!(
                        found,
                        query(&fresh, at, wing)?,
                        "{edit}, fusion={fusion}, private={private}"
                    );
                    let [view, anew] = [&store, &fresh].map(|s| {
                        let view = s.recall_projection.lock().unwrap();
                        let p = view.as_ref().unwrap();
                        (p.hidden.clone(), p.records, p.sum, p.copy.is_some())
                    });
                    assert_eq!(view, anew, "{edit}");
                    assert_eq!(view.3, private > 0, "{edit}");
                }
                if edit.contains("valid_to") {
                    let end = at + chrono::Duration::nanoseconds(1);
                    assert_eq!(query(&store, end, None)?, query(&fresh, end, None)?);
                    assert!(!query(&store, end, None)?.iter().any(|h| h.0 == "first"));
                    assert!(query(&store, at, None)?.iter().any(|h| h.0 == "first"));
                }
            }
            // Both have the row number of a note that is gone, and are found.
            let rows: (i64, i64) = store.conn.lock().unwrap().query_row(
                "SELECT s.rowid-c.rowid, t.rowid-c.rowid FROM memories c, memories s, memories t
                 WHERE c.id='c' AND s.id='s' AND t.id='t'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            assert_eq!(rows, (1, 2));
            let found = query(&store, at, None)?;
            assert!(["s", "t"]
                .iter()
                .all(|key| found.iter().any(|h| h.0 == *key)));
        }
        Ok(())
    }

    /// A clock that moves over the dates of some notes reads those notes
    /// again and no others, in either direction, between saves, edits and
    /// session moves. The view always equals one that was built anew.
    #[test]
    fn a_moved_clock_reads_only_the_notes_it_passed() -> Result<()> {
        use chrono::{Duration, SecondsFormat::Nanos};
        let words = [
            "catalog", "gardens", "autumn", "curators", "harbour", "ferry",
        ];
        let origin = "2023-01-01T00:00:00Z".parse::<DateTime<Utc>>()?;
        let text = |t: DateTime<Utc>| t.to_rfc3339_opts(Nanos, true);
        for (fusion, audience) in [(false, Visibility::Public), (true, Visibility::Private)] {
            let dir = TempDir::new()?;
            let path = dir.path().join("memory.db");
            let open = |read_only| {
                let config = SqliteStoreConfig {
                    read_only,
                    fts_fusion: fusion,
                    ..Default::default()
                };
                SqliteStore::open_with_config(&path, &config)
            };
            let store = open(false)?;
            let sql = |stmt: &str| store.conn.lock().unwrap().execute_batch(stmt);
            let seed = std::cell::Cell::new(0x9e37_79b9_7f4a_7c15_u64);
            let pick = |below: usize| {
                let mut x = seed.get();
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                seed.set(x);
                (x % below as u64) as usize
            };
            // When each note was observed, and when it stops being valid.
            type Dates = Vec<(DateTime<Utc>, Option<DateTime<Utc>>)>;
            let mut dates = Dates::new();
            let add = |dates: &mut Dates, minute: i64| -> Result<()> {
                let n = dates.len();
                let seen =
                    origin + Duration::minutes(minute) + Duration::nanoseconds(pick(3) as i64);
                let from = seen + Duration::minutes([0, 0, 0, 7][pick(4)]);
                let until = (pick(5) == 0).then(|| from + Duration::minutes(1 + pick(400) as i64));
                let until_text =
                    until.map_or(crate::sqlite_store::VALID_TO_SENTINEL.to_owned(), text);
                let content = format!("{} {} {}", words[pick(6)], words[pick(6)], words[n % 6]);
                let who = ["public", "public", "team", "private"][pick(4)];
                sql(&format!(
                    "INSERT INTO memories(id,key,content,wing,visibility,created_at,valid_from,valid_to)
                     VALUES('i{n}','k{n}','{content}','museum','{who}','{}','{}','{until_text}')",
                    text(seen),
                    text(from),
                ))?;
                dates.push((seen, until));
                Ok(())
            };
            for n in 0..160 {
                add(&mut dates, n * 3)?;
            }
            let ask = |s: &SqliteStore, t| -> Result<_> {
                let terms = ["catalog", "gardens", "curators", "ferry"].map(String::from);
                let found: Vec<_> = s
                    .recall_reader(audience, t, Some("now"))
                    .search(&terms, 8, None)?
                    .into_iter()
                    .map(|h| (h.key, h.content))
                    .collect();
                let view = s.recall_projection.lock().unwrap();
                let p = view.as_ref().unwrap();
                let mut hidden: Vec<_> = p.hidden.iter().copied().collect();
                hidden.sort_unstable();
                Ok((found, hidden, p.records, p.sum))
            };
            let mut clock = origin + Duration::minutes(200);
            ask(&store, clock)?;
            let passes = PASSES.with(std::cell::Cell::get);
            let (mut forward, mut back, mut answers) = (0, 0, HashSet::new());
            for round in 0..260 {
                match pick(12) {
                    0 => add(&mut dates, 100 + pick(500) as i64)?,
                    1 => sql(&format!(
                        "UPDATE memories SET content='{} gardens' WHERE id='i{}'",
                        words[pick(6)],
                        pick(dates.len())
                    ))?,
                    2 => {
                        let n = pick(dates.len());
                        let until = dates[n].0 + Duration::minutes(1 + pick(300) as i64);
                        sql(&format!(
                            "UPDATE memories SET valid_to='{}' WHERE id='i{n}'",
                            text(until)
                        ))?;
                        dates[n].1 = Some(until);
                    }
                    3 => sql(&format!(
                        "INSERT INTO memory_sessions(memory_id,session_id) VALUES('i{}','now')",
                        pick(dates.len())
                    ))?,
                    4 => sql("DELETE FROM memory_sessions WHERE memory_id IN
                              (SELECT memory_id FROM memory_sessions LIMIT 2)")?,
                    _ => {}
                }
                // Mostly a step of a few notes, often to the very instant at
                // which one begins or ends, or one nanosecond beside it.
                let (seen, until) = dates[pick(dates.len())];
                let near = [-1, 0, 1, 2][pick(4)];
                let next = match pick(6) {
                    0 => seen + Duration::nanoseconds(near),
                    1 => until.unwrap_or(seen) + Duration::nanoseconds(near),
                    2 => clock,
                    3 => clock - Duration::minutes(pick(40) as i64),
                    _ => clock + Duration::minutes(pick(40) as i64) + Duration::nanoseconds(near),
                };
                let step = (next - clock).num_minutes().abs();
                let known = {
                    let view = store.recall_projection.lock().unwrap();
                    view.as_ref().unwrap().interval.contains(next)
                };
                let before = PASSES.with(std::cell::Cell::get);
                let kept = ask(&store, next)?;
                let again = PASSES.with(std::cell::Cell::get) - before;
                // Twenty notes are a short walk, the whole store is not.
                if step <= 60 {
                    assert_eq!(
                        again, 0,
                        "round {round}: a step of {step} minutes read every note"
                    );
                }
                if !known && again == 0 {
                    *(if next > clock {
                        &mut forward
                    } else {
                        &mut back
                    }) += 1;
                }
                let fresh = open(true)?;
                assert_eq!(
                    kept,
                    ask(&fresh, next)?,
                    "round {round}, fusion={fusion}, clock {next}"
                );
                PASSES.with(|n| n.set(before + again));
                answers.insert(kept.0);
                clock = next;
            }
            // The walk above did leave the known interval, both ways, and
            // the answers were not all the same.
            assert!(forward > 40 && back > 40, "{forward} forward, {back} back");
            assert!(answers.len() > 60, "{} different answers", answers.len());
            assert!(PASSES.with(std::cell::Cell::get) - passes < 40);
            // A clock beyond every record's end passes all of them at once.
            let before = PASSES.with(std::cell::Cell::get);
            let end = open_end() + Duration::seconds(1);
            assert!(ask(&store, end)?.0.is_empty());
            assert_eq!(PASSES.with(std::cell::Cell::get), before + 1);
            let fresh = open(true)?;
            assert_eq!(ask(&store, clock)?, ask(&fresh, clock)?);
        }
        Ok(())
    }

    /// Each new date of a note leaves the old one behind for a while.
    #[test]
    fn old_dates_of_a_note_do_not_pile_up() -> Result<()> {
        let store = SqliteStore::open_in_memory()?;
        let start = "2023-01-01T00:00:00Z".parse::<DateTime<Utc>>()?;
        let sql = |stmt: &str| store.conn.lock().unwrap().execute_batch(stmt);
        sql("INSERT INTO memories(id,key,content) VALUES('a','a','The ferry left')")?;
        let mut most = 0;
        for minute in 0..2_500 {
            let seen = start + chrono::Duration::minutes(minute);
            sql(&format!(
                "UPDATE memories SET created_at='{}'",
                seen.to_rfc3339()
            ))?;
            let found = store
                .recall_reader(Visibility::Private, seen, None)
                .search(&["ferry".into()], 3, None)?;
            assert!(found.is_empty());
            let view = store.recall_projection.lock().unwrap();
            most = most.max(view.as_ref().unwrap().edges.len());
        }
        assert!((900..1_100).contains(&most), "{most} dates of one note");
        Ok(())
    }

    /// A clock that steps over some notes takes them out of the small index
    /// or adds them. The scores of the others must not show it.
    #[test]
    fn a_moved_clock_leaves_no_trace_in_the_scores() -> Result<()> {
        use chrono::Duration;
        let mut wrong = Vec::new();
        for fusion in [false, true] {
            let dir = TempDir::new()?;
            let path = dir.path().join("memory.db");
            let open = |read_only| {
                let config = SqliteStoreConfig {
                    read_only,
                    fts_fusion: fusion,
                    ..Default::default()
                };
                SqliteStore::open_with_config(&path, &config)
            };
            let store = open(false)?;
            add_notes(&store.conn.lock().unwrap(), 0..1600, 1)?;
            store.conn.lock().unwrap().execute_batch(
                "INSERT INTO memory_sessions(memory_id,session_id)
                 VALUES('n0003','now'),('n0004','now'),('n0005','now')",
            )?;
            let ask = |s: &SqliteStore, at, session| -> Result<_> {
                let terms = ["catalog", "gardens", "harbour"].map(String::from);
                let reader = s.recall_reader(Visibility::Private, at, Some(session));
                let found = reader.search(&terms, 8, None)?;
                let found: Vec<_> = found.into_iter().map(|h| (h.key, h.content)).collect();
                let (ranks, seen) = small_index(s, fusion)?;
                Ok((found, ranks, seen))
            };
            let clock = "2023-01-01T00:00:00Z".parse::<DateTime<Utc>>()?;
            let steps = [
                ("a first question", 60, 1, "other"),
                ("a step back over 40 notes", 20, 1, "other"),
                ("a question in a session", 20, 1, "now"),
                ("a nanosecond after it", 20, 2, "other"),
                ("a step forward over 30 notes", 50, 1, "other"),
                ("a step back over one note", 50, 0, "other"),
                ("a step forward in a session", 55, 0, "now"),
            ];
            for (what, minute, nanos, session) in steps {
                let at = clock + Duration::minutes(minute) + Duration::nanoseconds(nanos);
                let before = PASSES.with(std::cell::Cell::get);
                let (found, ranks, seen) = ask(&store, at, session)?;
                let again = PASSES.with(std::cell::Cell::get) - before;
                assert_eq!(again, usize::from(what == "a first question"), "{what}");
                let fresh = ask(&open(true)?, at, session)?;
                if (&found, &ranks) != (&fresh.0, &fresh.1) {
                    let scores = ranks.iter().zip(&fresh.1).filter(|(a, b)| a.1 != b.1);
                    wrong.push((what, fusion, scores.count(), ranks.len(), found == fresh.0));
                }
                // Only new notes came in, so it need not be built again.
                if what == "a step forward over 30 notes" {
                    assert!(seen, "{what}, fusion={fusion}");
                }
            }
        }
        let shape = "(after, fusion, other scores, of, same answer)";
        assert!(wrong.is_empty(), "{shape}: {wrong:?}");
        Ok(())
    }
}
