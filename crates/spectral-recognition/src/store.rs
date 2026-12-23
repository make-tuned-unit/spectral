//! Fingerprint index storage.
//!
//! `RecognitionStore` is the persistence seam: an in-memory implementation
//! for tests and embedding, and a SQLite implementation that can live in a
//! brain's `memory.db` or a sidecar file. Row growth is linear in enrolled
//! content (≈ max_peaks × fan_out pair rows + winnowed grams per memory) —
//! by design, unlike the retired quadratic constellation table.

use crate::extract::StimulusPrints;
use anyhow::Result;
use rusqlite::functions::FunctionFlags;
use std::collections::HashMap;

mod prepared;
pub use prepared::RecognitionScope;

/// A feature match returned by index lookup: (hash, memory_id, feature label,
/// document frequency of the hash across enrolled memories).
#[derive(Debug, Clone)]
pub struct FeatureMatch {
    pub hash: u64,
    pub memory_id: String,
    pub label: String,
    /// In how many enrolled memories this feature occurs (for rarity
    /// weighting at scoring time).
    pub doc_frequency: usize,
}

pub trait RecognitionStore {
    fn is_enrolled(&self, memory_id: &str) -> Result<bool>;
    fn enrolled_count(&self) -> Result<usize>;
    /// Record that a memory failed to enrol, so the failure outlives the
    /// process that observed it and can be retried later.
    fn mark_pending(&mut self, memory_id: &str) -> Result<()>;
    /// Up to `limit` memory ids awaiting a retry, oldest failure first.
    fn pending_ids(&self, limit: usize) -> Result<Vec<String>>;
    /// Drop a memory from the retry queue once it is enrolled.
    fn clear_pending(&mut self, memory_id: &str) -> Result<()>;
    /// How many memories are waiting to be retried.
    fn pending_count(&self) -> Result<usize>;
    /// Every enrolled memory id.
    ///
    /// Needed to find **orphans**: enrolled ids whose memory row no longer
    /// exists. Without enumeration an orphan is undetectable — `is_enrolled`
    /// can only answer about an id you already have, so a store can only be
    /// checked in the direction memory→index, never index→memory.
    ///
    /// Orphans matter twice over. `recognize()` can return
    /// `Recognized { memory_id }` for a memory that is gone, which the caller
    /// cannot resolve; and features derived from deleted content stay
    /// matchable, which is a right-to-be-forgotten residue rather than a
    /// cosmetic inconsistency.
    fn enrolled_ids(&self) -> Result<Vec<String>>;
    /// Index all fingerprints of a memory and mark it enrolled.
    fn index_memory(&mut self, memory_id: &str, prints: &StimulusPrints) -> Result<()>;
    /// All stored pair-feature matches for the given stimulus hashes.
    fn lookup_pairs(&self, hashes: &[(u64, String)]) -> Result<Vec<FeatureMatch>>;
    /// All stored gram-feature matches for the given stimulus hashes.
    fn lookup_grams(&self, hashes: &[(u64, String)]) -> Result<Vec<FeatureMatch>>;
    /// Remove every trace of a memory from the index (pairs, grams, MinHash,
    /// and the enrolled marker). Returns `true` if the memory was enrolled.
    /// Required for hard delete / right-to-be-forgotten: without it,
    /// `recognize()` keeps surfacing content whose source memory was deleted.
    fn forget_memory(&mut self, memory_id: &str) -> Result<bool>;

    /// Index a memory's MinHash signature and its LSH band hashes.
    fn index_minhash(&mut self, memory_id: &str, signature: &[u64], bands: &[u64]) -> Result<()>;

    /// Find candidate memories sharing at least one MinHash band with the
    /// probe, returning each candidate's stored signature so the caller can
    /// compute the estimated Jaccard. Deduplicated by memory id.
    fn lookup_minhash(&self, probe_bands: &[u64]) -> Result<Vec<(String, Vec<u64>)>>;

    /// Exact containment for a sorted, deduplicated set of probe shingles.
    fn shingle_matches(&self, probe: &[u64]) -> Result<Vec<crate::MinHashMatch>> {
        Ok(self
            .lookup_minhash(probe)?
            .into_iter()
            .map(|(memory_id, stored)| crate::MinHashMatch {
                memory_id,
                similarity: crate::minhash::containment(probe, &stored),
            })
            .collect())
    }

    /// The [`shingle_matches`](Self::shingle_matches) that the scorer counts
    /// when it ignores containment under `floor`. A store that finds the rest
    /// cheaply may return them too, as this default does.
    fn shingle_matches_from(&self, probe: &[u64], _floor: f64) -> Result<Vec<crate::MinHashMatch>> {
        self.shingle_matches(probe)
    }

    /// Score a stimulus against everything enrolled, if this store can do it
    /// for less than listing every match by name. The result is that of the
    /// general path, which `None` asks for.
    #[doc(hidden)]
    fn score_all(
        &self,
        _prints: &StimulusPrints,
        _shingles: &[u64],
        _config: &crate::RecognitionConfig,
    ) -> Result<Option<crate::RecognitionResult>> {
        Ok(None)
    }
}

// ── In-memory implementation ────────────────────────────────────────

#[derive(Default)]
pub struct InMemoryRecognitionStore {
    enrolled: std::collections::HashSet<String>,
    /// Memories whose enrolment failed and should be retried.
    pending: std::collections::HashSet<String>,
    /// hash → [(memory_id, label)]
    pairs: HashMap<u64, Vec<(String, String)>>,
    grams: HashMap<u64, Vec<(String, String)>>,
    /// memory_id → MinHash signature
    minhash_sig: HashMap<String, Vec<u64>>,
    /// band hash → [memory_id]
    minhash_bands: HashMap<u64, Vec<String>>,
}

impl InMemoryRecognitionStore {
    fn lookup(
        index: &HashMap<u64, Vec<(String, String)>>,
        hashes: &[(u64, String)],
    ) -> Vec<FeatureMatch> {
        let mut out = Vec::new();
        for (h, _query_label) in hashes {
            if let Some(entries) = index.get(h) {
                let df = entries.len();
                for (memory_id, label) in entries {
                    out.push(FeatureMatch {
                        hash: *h,
                        memory_id: memory_id.clone(),
                        label: label.clone(),
                        doc_frequency: df,
                    });
                }
            }
        }
        out
    }
}

impl RecognitionStore for InMemoryRecognitionStore {
    fn is_enrolled(&self, memory_id: &str) -> Result<bool> {
        Ok(self.enrolled.contains(memory_id))
    }

    fn enrolled_count(&self) -> Result<usize> {
        Ok(self.enrolled.len())
    }

    fn mark_pending(&mut self, memory_id: &str) -> Result<()> {
        self.pending.insert(memory_id.to_string());
        Ok(())
    }

    fn pending_ids(&self, limit: usize) -> Result<Vec<String>> {
        let mut ids: Vec<String> = self.pending.iter().cloned().collect();
        ids.sort();
        ids.truncate(limit);
        Ok(ids)
    }

    fn clear_pending(&mut self, memory_id: &str) -> Result<()> {
        self.pending.remove(memory_id);
        Ok(())
    }

    fn pending_count(&self) -> Result<usize> {
        Ok(self.pending.len())
    }

    fn enrolled_ids(&self) -> Result<Vec<String>> {
        let mut ids: Vec<String> = self.enrolled.iter().cloned().collect();
        ids.sort(); // deterministic, so callers can diff two runs
        Ok(ids)
    }

    fn index_memory(&mut self, memory_id: &str, prints: &StimulusPrints) -> Result<()> {
        self.enrolled.insert(memory_id.to_string());
        for (h, label) in &prints.pair_hashes {
            self.pairs
                .entry(*h)
                .or_default()
                .push((memory_id.to_string(), label.clone()));
        }
        for (h, label) in &prints.gram_hashes {
            self.grams
                .entry(*h)
                .or_default()
                .push((memory_id.to_string(), label.clone()));
        }
        Ok(())
    }

    fn lookup_pairs(&self, hashes: &[(u64, String)]) -> Result<Vec<FeatureMatch>> {
        Ok(Self::lookup(&self.pairs, hashes))
    }

    fn lookup_grams(&self, hashes: &[(u64, String)]) -> Result<Vec<FeatureMatch>> {
        Ok(Self::lookup(&self.grams, hashes))
    }

    fn forget_memory(&mut self, memory_id: &str) -> Result<bool> {
        let was_enrolled = self.enrolled.remove(memory_id);
        for entries in self.pairs.values_mut() {
            entries.retain(|(id, _)| id != memory_id);
        }
        for entries in self.grams.values_mut() {
            entries.retain(|(id, _)| id != memory_id);
        }
        self.pairs.retain(|_, v| !v.is_empty());
        self.grams.retain(|_, v| !v.is_empty());
        self.minhash_sig.remove(memory_id);
        for ids in self.minhash_bands.values_mut() {
            ids.retain(|id| id != memory_id);
        }
        self.minhash_bands.retain(|_, v| !v.is_empty());
        Ok(was_enrolled)
    }

    fn index_minhash(&mut self, memory_id: &str, signature: &[u64], bands: &[u64]) -> Result<()> {
        self.minhash_sig
            .insert(memory_id.to_string(), signature.to_vec());
        for &b in bands {
            let ids = self.minhash_bands.entry(b).or_default();
            if !ids.iter().any(|id| id == memory_id) {
                ids.push(memory_id.to_string());
            }
        }
        Ok(())
    }

    fn lookup_minhash(&self, probe_bands: &[u64]) -> Result<Vec<(String, Vec<u64>)>> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for b in probe_bands {
            if let Some(ids) = self.minhash_bands.get(b) {
                for id in ids {
                    if seen.insert(id.clone()) {
                        if let Some(sig) = self.minhash_sig.get(id) {
                            out.push((id.clone(), sig.clone()));
                        }
                    }
                }
            }
        }
        Ok(out)
    }
}

// ── SQLite implementation ───────────────────────────────────────────

/// SQLite-backed store. Owns its connection; point it at a brain's
/// `memory.db` or a sidecar `recognition.db`.
pub struct SqliteRecognitionStore {
    postings: std::cell::RefCell<prepared::Postings>,
    replacement: Option<Replacement>,
    layout: std::cell::Cell<Layout>,
    /// Whether enrolments are known to carry a content hash.
    versioned: std::cell::Cell<bool>,
    /// SQLite's `data_version` when `layout` was last read from the file.
    seen: std::cell::Cell<i64>,
    conn: rusqlite::Connection,
}

/// Changes when another connection commits to the file.
fn data_version(conn: &rusqlite::Connection) -> rusqlite::Result<i64> {
    conn.prepare_cached("PRAGMA data_version")?
        .query_row([], |r| r.get(0))
}

// At most one committed, versioned replacement. Any other local write
// breaks the exact interval and any external commit changes data_version.
struct Replacement {
    before: u64,
    after: u64,
    id: String,
    hash: String,
}

/// How the feature tables (pairs, grams, MinHash signatures and bands) store
/// memory IDs. Enrolment and retry rows keep text IDs in both layouts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layout {
    /// Text in a `memory_id` column: files written before keys, until a
    /// vacuum converts them.
    Text,
    /// A `memory_key` column. A 16-character lowercase hex ID is stored as
    /// an integer key ([`hex_key`]), which sorts in the same order as its
    /// text. Any other ID stays text, and SQLite sorts all integers before
    /// all text.
    Keyed,
}

impl Layout {
    fn column(self) -> &'static str {
        match self {
            Layout::Text => "memory_id",
            Layout::Keyed => "memory_key",
        }
    }

    /// Every ID bound against a feature table goes through here. A hex
    /// string bound against a key matches nothing, so a delete would leave
    /// every row in place and still succeed.
    fn key(self, id: &str) -> Key<'_> {
        match (self, hex_key(id)) {
            (Layout::Keyed, Some(key)) => Key::Int(key),
            _ => Key::Text(id),
        }
    }
}

/// A memory ID as stored in a feature table.
enum Key<'a> {
    Text(&'a str),
    Int(i64),
}

impl rusqlite::ToSql for Key<'_> {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        use rusqlite::types::{ToSqlOutput, ValueRef};
        Ok(ToSqlOutput::Borrowed(match self {
            Key::Text(id) => ValueRef::Text(id.as_bytes()),
            Key::Int(key) => ValueRef::Integer(*key),
        }))
    }
}

/// Flips the top bit, so that signed order of the key is unsigned order of
/// the hex value, which is the order of its text.
const SIGN: u64 = 1 << 63;

/// The integer key of a 16-character lowercase hex ID, or `None` for any
/// other ID. SQLite compares integer keys faster than text or bytes, which
/// matters in the MinHash signature checks.
fn hex_key(id: &str) -> Option<i64> {
    if id.len() != 16 || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let value = u64::from_str_radix(id, 16).ok()?;
    Some((value ^ SIGN) as i64)
}

/// Whether a memory's shingles were written completely. Bands without their
/// signature row do not vote.
fn signed_sql(column: &str) -> String {
    format!("SELECT EXISTS(SELECT 1 FROM recognition_minhash_sig WHERE {column}=?1)")
}

fn feature_sql(table: &str, column: &str) -> String {
    format!("SELECT {column}, label FROM {table} WHERE hash = ?1 ORDER BY {column}, label")
}

/// The hex ID that [`hex_key`] turned into this key.
fn key_text(key: i64) -> String {
    let mut buf = [0; 16];
    stored_id(rusqlite::types::ValueRef::Integer(key), &mut buf)
        .expect("an integer is a key")
        .to_owned()
}

/// Read a stored ID in either layout. `buf` receives the text of a key.
fn stored_id<'a>(
    value: rusqlite::types::ValueRef<'a>,
    buf: &'a mut [u8; 16],
) -> rusqlite::Result<&'a str> {
    use rusqlite::types::ValueRef;
    match value {
        ValueRef::Text(text) => std::str::from_utf8(text).map_err(rusqlite::Error::Utf8Error),
        ValueRef::Integer(key) => {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            let value = key as u64 ^ SIGN;
            for (i, digit) in buf.iter_mut().enumerate() {
                *digit = HEX[(value >> (60 - 4 * i) & 15) as usize];
            }
            let text: &'a [u8; 16] = buf;
            Ok(std::str::from_utf8(text).expect("hex digits are ASCII"))
        }
        other => Err(rusqlite::Error::InvalidColumnType(
            0,
            "memory key".into(),
            other.data_type(),
        )),
    }
}

// IO PRAGMAs match the memory store (sqlite_store.rs): in WAL mode
// `synchronous = NORMAL` is crash-durable (only a power/OS crash can lose
// the last commit) and drops the per-commit fsync; `temp_store = MEMORY` and
// `mmap_size` remove page-cache eviction stalls as the fingerprint tables
// grow. IO settings only — enrolled rows, hashes, and match results are
// byte-identical, so recognition output is unchanged.
const SHARED_TABLES: &str = "
    PRAGMA journal_mode = WAL;
    PRAGMA synchronous  = NORMAL;
    PRAGMA temp_store   = MEMORY;
    CREATE TABLE IF NOT EXISTS recognition_enrolled (
       memory_id TEXT PRIMARY KEY,
       enrolled_at TEXT NOT NULL DEFAULT (datetime('now'))
    );
    -- Memories whose enrolment failed, kept so the failure survives
    -- the process that saw it. Enrolment during `remember` is
    -- deliberately non-fatal, and before this table the only record of
    -- a failure was a log line and an in-memory warning: once the
    -- process exited, nothing knew the memory was missing and nothing
    -- ever retried. That is how a real brain reached 57% unenrolled.
    --
    -- Only the id is stored, never content: retry re-reads the memory
    -- from the memory store, so no new raw text lands at rest here.
    CREATE TABLE IF NOT EXISTS recognition_pending (
        memory_id TEXT PRIMARY KEY,
        failed_at TEXT NOT NULL
    );";

/// How much of the file to map: a fifth more than its size at open, as the
/// memory store does, between 256 MB and 1 GB. Lookups land all over a large
/// index, and what lies past the map is read into a small page cache.
fn map_pragma(path: &std::path::Path) -> String {
    let size = std::fs::metadata(path).map_or(0, |m| m.len());
    let map = (size + size / 5).clamp(256 << 20, 1 << 30);
    format!("PRAGMA mmap_size = {map};")
}

/// Feature tables of files written before keys.
const TEXT_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS recognition_pairs (
       hash INTEGER NOT NULL,
       memory_id TEXT NOT NULL,
       label TEXT NOT NULL,
       PRIMARY KEY (hash, memory_id, label)
    ) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS recognition_grams (
       hash INTEGER NOT NULL,
       memory_id TEXT NOT NULL,
       label TEXT NOT NULL,
       PRIMARY KEY (hash, memory_id, label)
    ) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS recognition_minhash_sig (
       memory_id TEXT PRIMARY KEY,
       sig       BLOB NOT NULL
    );
    CREATE TABLE IF NOT EXISTS recognition_minhash_bands (
       band_hash INTEGER NOT NULL,
       memory_id TEXT NOT NULL,
       PRIMARY KEY (band_hash, memory_id)
    ) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS idx_rec_pairs_id ON recognition_pairs(memory_id);
    CREATE INDEX IF NOT EXISTS idx_rec_grams_id ON recognition_grams(memory_id);
    CREATE INDEX IF NOT EXISTS idx_rec_minhash_id ON recognition_minhash_bands(memory_id);";

/// Feature tables keyed by `memory_key`. Its declared type gives it no type
/// affinity, so a key stays an integer and any other ID stays text, even one
/// made of digits. `{t}` is empty for a new file and names the tables a
/// conversion fills before renaming them.
const KEYED_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS recognition_pairs{t} (
       hash INTEGER NOT NULL,
       memory_key BLOB NOT NULL,
       label TEXT NOT NULL,
       PRIMARY KEY (hash, memory_key, label)
    ) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS recognition_grams{t} (
       hash INTEGER NOT NULL,
       memory_key BLOB NOT NULL,
       label TEXT NOT NULL,
       PRIMARY KEY (hash, memory_key, label)
    ) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS recognition_minhash_sig{t} (
       memory_key BLOB PRIMARY KEY,
       sig        BLOB NOT NULL
    );
    CREATE TABLE IF NOT EXISTS recognition_minhash_bands{t} (
       band_hash INTEGER NOT NULL,
       memory_key BLOB NOT NULL,
       PRIMARY KEY (band_hash, memory_key)
    ) WITHOUT ROWID;";

const KEYED_INDEXES: &str = "
    CREATE INDEX IF NOT EXISTS idx_rec_pairs_key ON recognition_pairs(memory_key);
    CREATE INDEX IF NOT EXISTS idx_rec_grams_key ON recognition_grams(memory_key);
    CREATE INDEX IF NOT EXISTS idx_rec_bands_key ON recognition_minhash_bands(memory_key);";

// In a WITHOUT ROWID table each secondary index also contains the other
// primary key columns. These hash-first indexes were complete duplicates of
// the tables. Keep the ID-first indexes for edits and deletion. Writable opens
// reclaim pages for reuse.
const DROP_HASH_INDEXES: &str = "
    DROP INDEX IF EXISTS idx_rec_pairs_hash;
    DROP INDEX IF EXISTS idx_rec_grams_hash;
    DROP INDEX IF EXISTS idx_rec_minhash_band;";

const FEATURE_TABLES: [&str; 4] = [
    "recognition_pairs",
    "recognition_grams",
    "recognition_minhash_sig",
    "recognition_minhash_bands",
];

impl SqliteRecognitionStore {
    /// Includes changes by this connection and commits by other connections.
    pub fn revision(&self) -> Result<(u64, i64)> {
        Ok((self.conn.total_changes(), data_version(&self.conn)?))
    }

    pub fn open(path: &std::path::Path) -> Result<Self> {
        let conn = rusqlite::Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(&map_pragma(path))?;
        conn.execute_batch(SHARED_TABLES)?;
        // Read the layout before creating anything, so a file written
        // before keys never gains a keyed table.
        let layout = Self::stored_layout(&conn)?.unwrap_or(Layout::Keyed);
        conn.execute_batch(&match layout {
            Layout::Text => TEXT_TABLES.to_owned(),
            Layout::Keyed => KEYED_TABLES.replace("{t}", "") + KEYED_INDEXES,
        })?;
        conn.execute_batch(DROP_HASH_INDEXES)?;
        if !Self::has_versions(&conn)? {
            conn.execute_batch("ALTER TABLE recognition_enrolled ADD COLUMN content_hash TEXT")?;
        }
        Ok(Self {
            seen: std::cell::Cell::new(data_version(&conn)?),
            conn,
            postings: Default::default(),
            replacement: None,
            layout: std::cell::Cell::new(layout),
            versioned: Default::default(),
        })
    }

    /// Open an existing recognition database strictly read-only: no DDL
    /// runs, and any later write (enroll) fails at the driver level. Fails
    /// if the file does not exist. Reads either layout and never converts.
    pub fn open_read_only(path: &std::path::Path) -> Result<Self> {
        use rusqlite::OpenFlags;
        if !path.exists() {
            anyhow::bail!(
                "read-only open requires an existing recognition database: {} not found",
                path.display()
            );
        }
        let conn = rusqlite::Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.execute_batch(&map_pragma(path))?;
        conn.execute_batch("PRAGMA query_only = ON;")?;
        let layout = Self::stored_layout(&conn)?.unwrap_or(Layout::Text);
        Ok(Self {
            seen: std::cell::Cell::new(data_version(&conn)?),
            conn,
            postings: Default::default(),
            replacement: None,
            layout: std::cell::Cell::new(layout),
            versioned: Default::default(),
        })
    }

    /// The layout of the feature tables already in the file, or `None` if it
    /// has none. A file whose tables disagree is refused.
    fn stored_layout(conn: &rusqlite::Connection) -> Result<Option<Layout>> {
        let (text, keyed): (i64, i64) = conn.query_row(
            "SELECT COUNT(*) FILTER (WHERE c.name = 'memory_id'),
                    COUNT(*) FILTER (WHERE c.name = 'memory_key')
             FROM sqlite_schema AS t, pragma_table_info(t.name) AS c
             WHERE t.type = 'table' AND t.name IN ('recognition_pairs', 'recognition_grams',
                   'recognition_minhash_sig', 'recognition_minhash_bands')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        match (text, keyed) {
            (0, 0) => Ok(None),
            (_, 0) => Ok(Some(Layout::Text)),
            (0, _) => Ok(Some(Layout::Keyed)),
            _ => anyhow::bail!("recognition feature tables mix text IDs and keys"),
        }
    }

    /// Whether the feature tables store hex IDs as integer keys, as of this
    /// handle's last operation. Files written before keys use text until
    /// [`vacuum`](Self::vacuum) converts them.
    pub fn keyed(&self) -> bool {
        self.layout.get() == Layout::Keyed
    }

    /// The feature tables' layout, read again after another connection
    /// commits, since its vacuum may have converted the file. Without this,
    /// SQLite would reject this handle's queries until it was reopened.
    fn current_layout(&self) -> Result<Layout> {
        let version = data_version(&self.conn)?;
        if version != self.seen.get() {
            if let Some(layout) = Self::stored_layout(&self.conn)? {
                if layout != self.layout.get() {
                    self.layout.set(layout);
                    self.conn.flush_prepared_statement_cache();
                    *self.postings.borrow_mut() = Default::default();
                }
            }
            self.seen.set(version);
        }
        Ok(self.layout.get())
    }

    /// Give a new file the feature tables of a file written before keys, so
    /// tests can cover both layouts. Open it afterwards as usual.
    #[doc(hidden)]
    pub fn create_text_layout(path: &std::path::Path) -> Result<()> {
        rusqlite::Connection::open(path)?.execute_batch(TEXT_TABLES)?;
        Ok(())
    }

    /// Physically erase logically-deleted rows from the sidecar file — the
    /// physical half of forgetting (deletion-guarantees claim D4). The pair /
    /// gram tables store human-readable feature *labels* that quote verbatim
    /// fragments of enrolled content, so `forget_memory` alone leaves those
    /// bytes in free pages and the WAL until this runs. Truncating checkpoint
    /// first (drops stale WAL frames), then `VACUUM` (drops free pages).
    ///
    /// A file written before keys is first rewritten with integer keys, in
    /// one transaction that also needs room for a second copy of the feature
    /// tables and briefly uses up to 128 MiB of page cache. If that fails
    /// (the disk is full, for example), it rolls back, the file keeps text
    /// IDs until a later vacuum, and the erase still runs.
    ///
    /// Returns SQLite's busy error if another connection keeps the WAL in use
    /// past the busy timeout. Deleted labels may then still be on disk.
    pub fn vacuum(&self) -> Result<()> {
        if self.current_layout()? == Layout::Text {
            let _ = self.convert_to_keys();
        }
        self.truncate_wal()?;
        self.conn.execute_batch("VACUUM")?;
        // VACUUM in WAL mode writes the rebuilt image through the WAL; a
        // final checkpoint moves it into the main file so pre-vacuum bytes
        // do not survive there (deletion-guarantees D4 byte-scan).
        self.truncate_wal()?;
        Ok(())
    }

    /// Copy every feature row into a keyed table, drop the text table and
    /// take its name. Only live rows are copied; the vacuum that follows
    /// erases the pages of the dropped tables.
    fn convert_to_keys(&self) -> Result<()> {
        let key = "spectral_memory_key(memory_id)";
        let mut sql = KEYED_TABLES
            .replace("{t}", "_keyed")
            .replace("IF NOT EXISTS ", "");
        for (table, columns) in [
            ("recognition_pairs", format!("hash, {key}, label")),
            ("recognition_grams", format!("hash, {key}, label")),
            ("recognition_minhash_sig", format!("{key}, sig")),
            ("recognition_minhash_bands", format!("band_hash, {key}")),
        ] {
            sql += &format!(
                "INSERT INTO {table}_keyed SELECT {columns} FROM {table};
                 DROP TABLE {table};
                 ALTER TABLE {table}_keyed RENAME TO {table};"
            );
        }
        sql += KEYED_INDEXES;
        // Every page the copy writes stays dirty until it commits. In the
        // default 2 MB cache SQLite keeps spilling them to the WAL, which
        // doubled the conversion's CPU time on a 57,000-memory brain. A
        // 128 MiB cache for this one transaction avoids most of that.
        let cache: i64 = self.conn.query_row("PRAGMA cache_size", [], |r| r.get(0))?;
        let converted = self
            .conn
            .execute_batch("PRAGMA cache_size = -131072")
            .and_then(|()| {
                // The copy encodes IDs with the same function as every write.
                self.conn.create_scalar_function(
                    "spectral_memory_key",
                    1,
                    FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
                    |ctx| {
                        let id = ctx.get_raw(0).as_str()?;
                        Ok(match hex_key(id) {
                            Some(key) => rusqlite::types::Value::Integer(key),
                            None => rusqlite::types::Value::Text(id.to_owned()),
                        })
                    },
                )
            })
            .and_then(|()| {
                let tx = rusqlite::Transaction::new_unchecked(
                    &self.conn,
                    rusqlite::TransactionBehavior::Immediate,
                )?;
                tx.execute_batch(&sql)?;
                tx.commit()
            });
        if converted.is_ok() {
            self.layout.set(Layout::Keyed);
            // Cached statements name the old column, and cached postings
            // belong to the tables just dropped.
            self.conn.flush_prepared_statement_cache();
            *self.postings.borrow_mut() = Default::default();
        }
        let removed = self.conn.remove_function("spectral_memory_key", 1);
        let restored = self
            .conn
            .execute_batch(&format!("PRAGMA cache_size = {cache}"));
        converted?;
        removed?;
        restored?;
        Ok(())
    }

    /// SQLite reports a blocked checkpoint in the first column of its result
    /// row and still returns success, so the row has to be read.
    fn truncate_wal(&self) -> rusqlite::Result<()> {
        let blocked: bool = self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
        if blocked {
            return Err(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                Some("another connection is using the write-ahead log".into()),
            ));
        }
        Ok(())
    }

    fn index_memory_tx(
        tx: &rusqlite::Transaction<'_>,
        layout: Layout,
        memory_id: &str,
        prints: &StimulusPrints,
    ) -> Result<()> {
        tx.execute(
            "INSERT OR IGNORE INTO recognition_enrolled (memory_id) VALUES (?1)",
            [memory_id],
        )?;
        let key = layout.key(memory_id);
        let column = layout.column();
        {
            let mut ins_pair = tx.prepare_cached(&format!(
                "INSERT OR IGNORE INTO recognition_pairs (hash, {column}, label) VALUES (?1, ?2, ?3)"
            ))?;
            for (h, label) in &prints.pair_hashes {
                ins_pair.execute(rusqlite::params![*h as i64, key, label])?;
            }
            let mut ins_gram = tx.prepare_cached(&format!(
                "INSERT OR IGNORE INTO recognition_grams (hash, {column}, label) VALUES (?1, ?2, ?3)"
            ))?;
            for (h, label) in &prints.gram_hashes {
                ins_gram.execute(rusqlite::params![*h as i64, key, label])?;
            }
        }
        Ok(())
    }

    /// In the keyed layout a delete also matches the text form of a hex ID,
    /// so a stray text row cannot outlive a forget.
    fn forget_memory_tx(
        tx: &rusqlite::Transaction<'_>,
        layout: Layout,
        memory_id: &str,
    ) -> Result<bool> {
        let removed = tx.execute(
            "DELETE FROM recognition_enrolled WHERE memory_id = ?1",
            [memory_id],
        )?;
        let column = layout.column();
        for table in FEATURE_TABLES {
            tx.execute(
                &format!("DELETE FROM {table} WHERE {column} IN (?1, ?2)"),
                rusqlite::params![layout.key(memory_id), memory_id],
            )?;
        }
        tx.execute(
            "DELETE FROM recognition_pending WHERE memory_id = ?1",
            [memory_id],
        )?;
        Ok(removed > 0)
    }

    /// Remove all channels and pending retries for a retention batch in a
    /// single sidecar commit. Already absent ids are harmless.
    pub fn forget_batch(&mut self, ids: &[&str]) -> Result<()> {
        let layout = self.current_layout()?;
        let tx = self.conn.transaction()?;
        for id in ids {
            Self::forget_memory_tx(&tx, layout, id)?;
        }
        tx.commit()?;
        Ok(())
    }

    fn index_minhash_tx(
        tx: &rusqlite::Transaction<'_>,
        layout: Layout,
        memory_id: &str,
        signature: &[u64],
        bands: &[u64],
    ) -> Result<()> {
        let sig_bytes = crate::minhash::signature_to_bytes(signature);
        let key = layout.key(memory_id);
        let column = layout.column();
        tx.execute(
            &format!(
                "INSERT OR REPLACE INTO recognition_minhash_sig ({column}, sig) VALUES (?1, ?2)"
            ),
            rusqlite::params![key, sig_bytes],
        )?;
        {
            let mut ins = tx.prepare_cached(&format!(
                "INSERT OR IGNORE INTO recognition_minhash_bands (band_hash, {column}) VALUES (?1, ?2)"
            ))?;
            for &b in bands {
                ins.execute(rusqlite::params![b as i64, key])?;
            }
        }
        Ok(())
    }

    pub(crate) fn replace(
        &mut self,
        id: &str,
        version: &str,
        prints: &StimulusPrints,
        shingles: Option<&[u64]>,
    ) -> Result<()> {
        let layout = self.current_layout()?;
        let before = self.conn.total_changes();
        let tx = self.conn.transaction()?;
        Self::forget_memory_tx(&tx, layout, id)?;
        Self::index_memory_tx(&tx, layout, id, prints)?;
        if let Some(set) = shingles {
            Self::index_minhash_tx(&tx, layout, id, set, set)?;
        }
        tx.execute(
            "UPDATE recognition_enrolled SET content_hash = ?2 WHERE memory_id = ?1",
            [id, version],
        )?;
        tx.commit()?;
        self.postings
            .get_mut()
            .stage(before, prints, shingles.unwrap_or_default());
        self.replacement = Some(Replacement {
            before,
            after: self.conn.total_changes(),
            id: id.to_owned(),
            hash: version.to_owned(),
        });
        Ok(())
    }

    /// Return the ID and content hash if the entire interval covered one
    /// successful local replacement and no external commits.
    pub fn single_replacement(
        &self,
        before: (u64, i64),
        after: (u64, i64),
    ) -> Option<(&str, &str)> {
        let change = self.replacement.as_ref()?;
        (before.1 == after.1 && change.before == before.0 && change.after == after.0)
            .then_some((&change.id, &change.hash))
    }

    /// Another connection can add the column to an older file while this one
    /// is open. Nothing removes it, so only a yes is remembered.
    fn versioned(&self) -> Result<bool> {
        if !self.versioned.get() {
            self.versioned.set(Self::has_versions(&self.conn)?);
        }
        Ok(self.versioned.get())
    }

    fn has_versions(conn: &rusqlite::Connection) -> Result<bool> {
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('recognition_enrolled')
                           WHERE name = 'content_hash')",
            [],
            |r| r.get(0),
        )?)
    }

    /// The primary store supplies a content revision. Older databases have
    /// no revision until the next write or repair. Read-only opens never migrate.
    pub fn enrolled_versions(&self) -> Result<HashMap<String, Option<String>>> {
        let mut versions = HashMap::new();
        self.visit_enrolled_versions(|id, hash| {
            versions.insert(id.to_owned(), hash.map(str::to_owned));
        })?;
        Ok(versions)
    }

    /// Stream borrowed revisions to intersect with a primary projection
    /// without first allocating another full map of IDs and hashes.
    pub fn visit_enrolled_versions(&self, mut visit: impl FnMut(&str, Option<&str>)) -> Result<()> {
        let sql = if self.versioned()? {
            "SELECT memory_id, content_hash FROM recognition_enrolled"
        } else {
            "SELECT memory_id, NULL FROM recognition_enrolled"
        };
        let mut stmt = self.conn.prepare_cached(sql)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            visit(row.get_ref(0)?.as_str()?, row.get_ref(1)?.as_str_or_null()?);
        }
        Ok(())
    }

    /// For the original unscoped API, keep legacy enrollments usable until
    /// they can be upgraded. A known revision must match the primary row.
    pub fn matches_version(&self, id: &str, hash: Option<&str>) -> Result<bool> {
        if !self.versioned()? {
            return self.is_enrolled(id);
        }
        Ok(self
            .conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM recognition_enrolled WHERE memory_id = ?1
             AND (content_hash IS NULL OR content_hash = ?2))",
            )?
            .query_row(rusqlite::params![id, hash], |r| r.get(0))?)
    }

    pub(crate) fn current(&self, id: &str, version: &str) -> Result<bool> {
        Ok(self.conn.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM recognition_enrolled WHERE memory_id = ?1 AND content_hash = ?2)"
        )?.query_row([id, version], |r| r.get(0))?)
    }

    /// Inspect every table, even if a partial delete removed the marker. In
    /// the keyed layout a hex ID is looked up as a key and as text.
    pub fn has_residue(&self, id: &str) -> Result<bool> {
        let layout = self.current_layout()?;
        let mut sql = "SELECT EXISTS(SELECT 1 FROM recognition_enrolled WHERE memory_id = ?1
             UNION ALL SELECT 1 FROM recognition_pending WHERE memory_id = ?1"
            .to_owned();
        for table in FEATURE_TABLES {
            sql += &format!(
                " UNION ALL SELECT 1 FROM {table} WHERE {} IN (?2, ?1)",
                layout.column()
            );
        }
        sql.push(')');
        Ok(self
            .conn
            .query_row(&sql, rusqlite::params![id, layout.key(id)], |r| r.get(0))?)
    }

    /// Bytes of the file SQLite may map into memory. Chosen from the file
    /// size at open.
    pub fn memory_map(&self) -> Result<u64> {
        use rusqlite::OptionalExtension;
        let bytes: i64 = self
            .conn
            .query_row("PRAGMA mmap_size", [], |r| r.get(0))
            .optional()?
            .unwrap_or(0);
        Ok(bytes as u64)
    }

    /// Map exactly this much instead. Zero turns the map off. Speed and
    /// memory only: no answer depends on it.
    pub fn set_memory_map(&self, bytes: u64) -> Result<()> {
        self.conn
            .execute_batch(&format!("PRAGMA mmap_size = {bytes};"))?;
        Ok(())
    }

    /// One state of the file, and one lock on it, for several reads. `None`
    /// if the caller already holds one.
    fn snapshot(&self) -> Result<Option<rusqlite::Transaction<'_>>> {
        Ok(match self.conn.is_autocommit() {
            true => Some(self.conn.unchecked_transaction()?),
            false => None,
        })
    }

    /// The memories that share enough of a probe's shingles for the scorer to
    /// count, with how many they share: integer keys, then text IDs.
    #[allow(clippy::type_complexity)]
    fn shared_shingles(
        &self,
        probe: &[u64],
        floor: f64,
    ) -> Result<(Vec<(i64, usize)>, Vec<(String, usize)>)> {
        let Some(fewest) = crate::minhash::fewest_shared(probe.len(), floor) else {
            return Ok(Default::default());
        };
        let _snapshot = self.snapshot()?;
        let column = self.current_layout()?.column();
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {column} FROM recognition_minhash_bands WHERE band_hash=?1"
        ))?;
        let mut keys = Vec::new();
        let mut texts: HashMap<String, usize> = HashMap::new();
        for &hash in probe {
            let mut rows = stmt.query([hash as i64])?;
            while let Some(row) = rows.next()? {
                match row.get_ref(0)? {
                    rusqlite::types::ValueRef::Integer(key) => keys.push(key),
                    value => {
                        let id = value.as_str()?;
                        match texts.get_mut(id) {
                            Some(shared) => *shared += 1,
                            None => {
                                texts.insert(id.to_owned(), 1);
                            }
                        }
                    }
                }
            }
        }
        keys.sort_unstable();
        // Require the signature row so an incomplete channel cannot vote.
        let mut signed = self.conn.prepare_cached(&signed_sql(column))?;
        let mut counted = Vec::new();
        for same in keys.chunk_by(|a, b| a == b) {
            let key = Key::Int(same[0]);
            if same.len() >= fewest && signed.query_row([key], |r| r.get::<_, bool>(0))? {
                counted.push((same[0], same.len()));
            }
        }
        let mut named = Vec::new();
        for (id, shared) in texts {
            if shared >= fewest && signed.query_row([&id], |r| r.get::<_, bool>(0))? {
                named.push((id, shared));
            }
        }
        named.sort_unstable();
        Ok((counted, named))
    }

    fn lookup_table(&self, table: &str, hashes: &[(u64, String)]) -> Result<Vec<FeatureMatch>> {
        let mut out = Vec::new();
        let _snapshot = self.snapshot()?;
        // Count distinct ids once per hash. A correlated COUNT for every
        // matching row made a feature shared by n memories cost O(n²).
        let column = self.current_layout()?.column();
        let mut stmt = self.conn.prepare_cached(&feature_sql(table, column))?;
        let mut buf = [0; 16];
        for (h, _) in hashes {
            let start = out.len();
            let mut rows = stmt.query([*h as i64])?;
            let mut df = 0;
            let (mut keys, mut mixed) = (false, false);
            while let Some(row) = rows.next()? {
                let value = row.get_ref(0)?;
                // SQLite sorts every key before every text ID.
                match value {
                    rusqlite::types::ValueRef::Integer(_) => keys = true,
                    _ => mixed |= keys,
                }
                let memory_id = stored_id(value, &mut buf)?;
                if out.len() == start
                    || out
                        .last()
                        .is_some_and(|m: &FeatureMatch| m.memory_id != memory_id)
                {
                    df += 1;
                }
                out.push(FeatureMatch {
                    hash: *h,
                    memory_id: memory_id.to_owned(),
                    label: row.get(1)?,
                    doc_frequency: 0,
                });
            }
            if mixed {
                out[start..].sort_unstable_by(|a, b| {
                    (&a.memory_id, &a.label).cmp(&(&b.memory_id, &b.label))
                });
            }
            for m in &mut out[start..] {
                m.doc_frequency = df;
            }
        }
        Ok(out)
    }
}

impl RecognitionStore for SqliteRecognitionStore {
    fn is_enrolled(&self, memory_id: &str) -> Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM recognition_enrolled WHERE memory_id = ?1",
            [memory_id],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    fn enrolled_count(&self) -> Result<usize> {
        let n: i64 = self
            .conn
            .prepare_cached("SELECT COUNT(*) FROM recognition_enrolled")?
            .query_row([], |r| r.get(0))?;
        Ok(n as usize)
    }

    fn mark_pending(&mut self, memory_id: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO recognition_pending (memory_id, failed_at)
             VALUES (?1, datetime('now'))",
            [memory_id],
        )?;
        Ok(())
    }

    fn pending_ids(&self, limit: usize) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT memory_id FROM recognition_pending
             ORDER BY failed_at, memory_id LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit as i64], |r| r.get::<_, String>(0))?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(row?);
        }
        Ok(ids)
    }

    fn clear_pending(&mut self, memory_id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM recognition_pending WHERE memory_id = ?1",
            [memory_id],
        )?;
        Ok(())
    }

    fn pending_count(&self) -> Result<usize> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM recognition_pending", [], |r| r.get(0))?;
        Ok(n as usize)
    }

    fn enrolled_ids(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT memory_id FROM recognition_enrolled ORDER BY memory_id")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(row?);
        }
        Ok(ids)
    }

    fn index_memory(&mut self, memory_id: &str, prints: &StimulusPrints) -> Result<()> {
        let layout = self.current_layout()?;
        let tx = self.conn.transaction()?;
        Self::index_memory_tx(&tx, layout, memory_id, prints)?;
        tx.commit()?;
        Ok(())
    }

    fn lookup_pairs(&self, hashes: &[(u64, String)]) -> Result<Vec<FeatureMatch>> {
        self.lookup_table("recognition_pairs", hashes)
    }

    fn lookup_grams(&self, hashes: &[(u64, String)]) -> Result<Vec<FeatureMatch>> {
        self.lookup_table("recognition_grams", hashes)
    }

    fn forget_memory(&mut self, memory_id: &str) -> Result<bool> {
        let layout = self.current_layout()?;
        let tx = self.conn.transaction()?;
        let removed = Self::forget_memory_tx(&tx, layout, memory_id)?;
        tx.commit()?;
        self.replacement = None;
        Ok(removed)
    }

    fn index_minhash(&mut self, memory_id: &str, signature: &[u64], bands: &[u64]) -> Result<()> {
        let layout = self.current_layout()?;
        let tx = self.conn.transaction()?;
        Self::index_minhash_tx(&tx, layout, memory_id, signature, bands)?;
        tx.commit()?;
        Ok(())
    }

    fn shingle_matches(&self, probe: &[u64]) -> Result<Vec<crate::MinHashMatch>> {
        if probe.is_empty() {
            return Ok(Vec::new());
        }
        // The inverted table has exactly one row per (shingle, id). Count
        // intersections there instead of copying each entire stored set.
        // Require the signature row so an incomplete channel cannot vote.
        let column = self.current_layout()?.column();
        let sql = format!(
            "SELECT b.{column}, COUNT(*) FROM recognition_minhash_bands b
             WHERE b.band_hash IN ({}) GROUP BY b.{column}
             HAVING EXISTS (SELECT 1 FROM recognition_minhash_sig s WHERE s.{column}=b.{column})",
            vec!["?"; probe.len()].join(",")
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let mut buf = [0; 16];
        let rows = stmt.query_map(
            rusqlite::params_from_iter(probe.iter().map(|&h| h as i64)),
            |r| {
                Ok(crate::MinHashMatch {
                    memory_id: stored_id(r.get_ref(0)?, &mut buf)?.to_owned(),
                    similarity: r.get::<_, i64>(1)? as f64 / probe.len() as f64,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // Common shingles reach thousands of memories that share too little to
    // count. Tally their rows here and look up signatures only for the rest.
    fn shingle_matches_from(&self, probe: &[u64], floor: f64) -> Result<Vec<crate::MinHashMatch>> {
        let (keys, texts) = self.shared_shingles(probe, floor)?;
        let named = keys
            .into_iter()
            .map(|(key, shared)| (key_text(key), shared));
        Ok(named
            .chain(texts)
            .map(|(memory_id, shared)| crate::MinHashMatch {
                memory_id,
                similarity: shared as f64 / probe.len() as f64,
            })
            .collect())
    }

    fn score_all(
        &self,
        prints: &StimulusPrints,
        shingles: &[u64],
        config: &crate::RecognitionConfig,
    ) -> Result<Option<crate::RecognitionResult>> {
        let _snapshot = self.snapshot()?;
        if self.current_layout()? != Layout::Keyed {
            return Ok(None);
        }
        // The keys of all matching rows, and where each feature's end.
        let mut keys = Vec::new();
        let mut ends = Vec::with_capacity(prints.pair_hashes.len() + prints.gram_hashes.len());
        for (table, features) in [
            ("recognition_pairs", &prints.pair_hashes),
            ("recognition_grams", &prints.gram_hashes),
        ] {
            let mut stmt = self
                .conn
                .prepare_cached(&feature_sql(table, Layout::Keyed.column()))?;
            for (hash, label) in features {
                let mut rows = stmt.query([*hash as i64])?;
                while let Some(row) = rows.next()? {
                    // A text ID sorts by its text, and another label under
                    // this hash is evidence of its own.
                    match row.get_ref(0)? {
                        rusqlite::types::ValueRef::Integer(key)
                            if row.get_ref(1)?.as_str()? == label =>
                        {
                            keys.push(key)
                        }
                        _ => return Ok(None),
                    }
                }
                ends.push(keys.len());
            }
        }
        // The general path decides what a failure of this channel means.
        let floor = config.minhash.min_similarity;
        let Ok((shared, texts)) = self.shared_shingles(shingles, floor) else {
            return Ok(None);
        };
        if !texts.is_empty() {
            return Ok(None);
        }
        let enrolled = self.enrolled_count()?;
        let pairs = prints.pair_hashes.len();
        let features = prints.pair_hashes.iter().chain(&prints.gram_hashes);
        let hits = features.enumerate().flat_map(|(i, (hash, label))| {
            // With one label, each row is another memory.
            let found = &keys[i.checked_sub(1).map_or(0, |i| ends[i])..ends[i]];
            let gram = i >= pairs;
            let weight = crate::score::weight(enrolled, found.len(), gram, &config.score);
            found.iter().map(move |&id| crate::score::FeatureHit {
                id,
                hash: *hash,
                gram,
                label,
                weight,
            })
        });
        let similarities = shared
            .iter()
            .map(|&(key, shared)| (key, shared as f64 / shingles.len() as f64));
        Ok(Some(crate::score::score_hits(
            prints,
            hits,
            similarities,
            key_text,
            enrolled,
            &config.score,
            config.minhash.weight,
            config.minhash.min_similarity,
        )))
    }

    fn lookup_minhash(&self, probe_bands: &[u64]) -> Result<Vec<(String, Vec<u64>)>> {
        if probe_bands.is_empty() {
            return Ok(Vec::new());
        }
        // Distinct candidate memory ids sharing any band, joined to signatures.
        let placeholders = probe_bands
            .iter()
            .enumerate()
            .map(|(i, _)| format!("?{}", i + 1))
            .collect::<Vec<_>>()
            .join(",");
        let column = self.current_layout()?.column();
        let sql = format!(
            "SELECT DISTINCT b.{column}, s.sig
             FROM recognition_minhash_bands b
             JOIN recognition_minhash_sig s ON s.{column} = b.{column}
             WHERE b.band_hash IN ({placeholders})"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let params: Vec<i64> = probe_bands.iter().map(|&b| b as i64).collect();
        let mut buf = [0; 16];
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |r| {
            let id = stored_id(r.get_ref(0)?, &mut buf)?.to_owned();
            let sig: Vec<u8> = r.get(1)?;
            Ok((id, crate::minhash::signature_from_bytes(&sig)))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fingerprint_stimulus, RecognitionConfig};

    #[test]
    fn the_memory_map_follows_the_file_on_both_kinds_of_handle() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("r.db");
        drop(SqliteRecognitionStore::open(&path).unwrap());
        // Growing the file leaves a hole that takes no room on disk. SQLite
        // reads the page count from the header and ignores the rest.
        for (size, expected) in [
            (None, 256 << 20),
            (Some(300 << 20), 360 << 20),
            (Some(2 << 30), 1 << 30),
        ] {
            if let Some(size) = size {
                let file = std::fs::OpenOptions::new().write(true).open(&path);
                file.unwrap().set_len(size).unwrap();
            }
            let read_only = SqliteRecognitionStore::open_read_only(&path).unwrap();
            assert_eq!(read_only.memory_map().unwrap(), expected);
            drop(read_only);
            let writable = SqliteRecognitionStore::open(&path).unwrap();
            assert_eq!(writable.memory_map().unwrap(), expected);
            writable.set_memory_map(0).unwrap();
            assert_eq!(writable.memory_map().unwrap(), 0);
        }
    }

    /// A reader opened before the upgrade must see content hashes after it.
    #[test]
    fn a_reader_notices_when_another_handle_adds_content_hashes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("r.db");
        drop(SqliteRecognitionStore::open(&path).unwrap());
        let raw = rusqlite::Connection::open(&path).unwrap();
        raw.execute_batch(
            "ALTER TABLE recognition_enrolled DROP COLUMN content_hash;
             INSERT INTO recognition_enrolled (memory_id) VALUES ('m');",
        )
        .unwrap();
        let reader = SqliteRecognitionStore::open_read_only(&path).unwrap();
        for _ in 0..2 {
            assert!(reader.matches_version("m", Some("new")).unwrap());
            assert_eq!(reader.enrolled_versions().unwrap()["m"], None);
        }
        drop(SqliteRecognitionStore::open(&path).unwrap());
        raw.execute("UPDATE recognition_enrolled SET content_hash = 'old'", [])
            .unwrap();
        for _ in 0..2 {
            assert!(!reader.matches_version("m", Some("new")).unwrap());
            assert!(reader.matches_version("m", Some("old")).unwrap());
            assert_eq!(
                reader.enrolled_versions().unwrap()["m"].as_deref(),
                Some("old")
            );
        }
    }

    #[test]
    fn the_pending_retry_queue_records_lists_and_clears() {
        // The queue is what makes a failed enrolment survive the process that
        // saw it. If any of these degenerated to a no-op the retry mechanism
        // would be inert while every higher-level test stayed green — mutation
        // found exactly that, because the tests exercising the queue live in
        // `spectral-graph` and only ever touch the SQLite store.
        for (label, mut store) in [
            (
                "in-memory",
                Box::new(InMemoryRecognitionStore::default()) as Box<dyn RecognitionStore>,
            ),
            ("sqlite", {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("r.db");
                std::mem::forget(dir);
                Box::new(SqliteRecognitionStore::open(&path).unwrap()) as Box<dyn RecognitionStore>
            }),
        ] {
            assert_eq!(store.pending_count().unwrap(), 0, "{label}: fresh queue");
            assert!(store.pending_ids(10).unwrap().is_empty(), "{label}");

            store.mark_pending("m-alpha").unwrap();
            store.mark_pending("m-beta").unwrap();
            assert_eq!(store.pending_count().unwrap(), 2, "{label}: after marking");

            let ids = store.pending_ids(10).unwrap();
            assert_eq!(ids.len(), 2, "{label}: {ids:?}");
            assert!(ids.contains(&"m-alpha".to_string()), "{label}: {ids:?}");

            // Marking twice must not duplicate — a memory failing repeatedly
            // should occupy one slot, not grow the queue without bound.
            store.mark_pending("m-alpha").unwrap();
            assert_eq!(store.pending_count().unwrap(), 2, "{label}: re-marked");

            // The limit is honoured, or a huge backlog would be drained in one
            // burst and stall a write.
            assert_eq!(store.pending_ids(1).unwrap().len(), 1, "{label}: limit");

            store.clear_pending("m-alpha").unwrap();
            assert_eq!(store.pending_count().unwrap(), 1, "{label}: after clear");
            assert_eq!(
                store.pending_ids(10).unwrap(),
                vec!["m-beta".to_string()],
                "{label}: wrong id cleared"
            );
        }
    }

    #[test]
    fn enrolled_ids_lists_exactly_what_was_enrolled() {
        // `enrolled_ids` is the only way to check the index in the
        // index -> memory direction, which is what makes orphan detection
        // possible at all. Returning an empty vec would make every orphan
        // invisible and report a clean brain — the silent pass this method
        // exists to prevent. Mutation found both impls unprotected: the tests
        // that exercise it live in `spectral-graph`, so this crate's own suite
        // never touched it.
        for (label, mut store) in [
            (
                "in-memory",
                Box::new(InMemoryRecognitionStore::default()) as Box<dyn RecognitionStore>,
            ),
            ("sqlite", {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("r.db");
                // Leak the tempdir for the lifetime of the test so the file
                // outlives this tuple.
                std::mem::forget(dir);
                Box::new(SqliteRecognitionStore::open(&path).unwrap()) as Box<dyn RecognitionStore>
            }),
        ] {
            assert!(
                store.enrolled_ids().unwrap().is_empty(),
                "{label}: a fresh store should list nothing"
            );

            let prints = crate::extract::fingerprint_stimulus(
                "the deploy failed with exit 137 during the rollout",
                &RecognitionConfig::default(),
            );
            store.index_memory("m-alpha", &prints).unwrap();
            store.index_memory("m-beta", &prints).unwrap();

            let ids = store.enrolled_ids().unwrap();
            assert_eq!(ids.len(), 2, "{label}: expected two ids, got {ids:?}");
            assert!(ids.contains(&"m-alpha".to_string()), "{label}: {ids:?}");
            assert!(ids.contains(&"m-beta".to_string()), "{label}: {ids:?}");
            assert_eq!(
                ids.len(),
                store.enrolled_count().unwrap(),
                "{label}: enrolled_ids disagrees with enrolled_count"
            );

            // Sorted, so two runs can be diffed.
            let mut sorted = ids.clone();
            sorted.sort();
            assert_eq!(ids, sorted, "{label}: ids are not sorted");

            store.forget_memory("m-alpha").unwrap();
            let after = store.enrolled_ids().unwrap();
            assert_eq!(after, vec!["m-beta".to_string()], "{label}: {after:?}");
        }
    }

    #[test]
    fn sqlite_store_roundtrip_matches_inmemory() {
        let cfg = RecognitionConfig::default();
        let dir = tempfile::tempdir().unwrap();
        let mut sq = SqliteRecognitionStore::open(&dir.path().join("rec.db")).unwrap();
        let mut mem = InMemoryRecognitionStore::default();

        let content = "The staging deploy failed with exit code 137 because the pod was OOMKilled";
        let prints = fingerprint_stimulus(content, &cfg);
        sq.index_memory("m1", &prints).unwrap();
        mem.index_memory("m1", &prints).unwrap();

        let query = fingerprint_stimulus("deploy failed exit code 137 OOMKilled", &cfg);
        let a = sq.lookup_pairs(&query.pair_hashes).unwrap();
        let b = mem.lookup_pairs(&query.pair_hashes).unwrap();
        assert_eq!(
            a.len(),
            b.len(),
            "both stores must return identical matches"
        );
        assert!(sq.is_enrolled("m1").unwrap());
        assert_eq!(sq.enrolled_count().unwrap(), 1);
    }

    #[test]
    fn sqlite_index_is_idempotent() {
        let cfg = RecognitionConfig::default();
        let prints = fingerprint_stimulus("hello unique world of testing", &cfg);
        for text_layout in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("rec.db");
            if text_layout {
                SqliteRecognitionStore::create_text_layout(&path).unwrap();
            }
            let mut sq = SqliteRecognitionStore::open(&path).unwrap();
            assert_eq!(sq.keyed(), !text_layout);
            for id in ["m1", "00ff00ff00ff00ff"] {
                sq.index_memory(id, &prints).unwrap();
                sq.index_memory(id, &prints).unwrap();
            }
            let n: i64 = sq
                .conn
                .query_row("SELECT COUNT(*) FROM recognition_pairs", [], |r| r.get(0))
                .unwrap();
            let unique: i64 = sq
                .conn
                .query_row(
                    &format!(
                        "SELECT COUNT(*) FROM (SELECT DISTINCT hash, {}, label FROM recognition_pairs)",
                        sq.layout.get().column()
                    ),
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, unique, "re-indexing must not duplicate rows");
        }
    }
}

#[cfg(test)]
mod containment_tests {
    use super::*;
    use crate::{minhash, RecognitionConfig, RecognitionEngine};

    #[test]
    fn indexed_counts_equal_exact_set_intersections() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = RecognitionEngine::new(
            SqliteRecognitionStore::open(&dir.path().join("index.db")).unwrap(),
            RecognitionConfig::default(),
        );
        for (key, text) in [
            ("first", "apple pear apple pear mango"),
            ("second", "pear apple pear plum"),
            ("third", "apricot banana"),
        ] {
            engine.enroll(key, text).unwrap();
        }
        for probe in [
            "apple pear mango",
            "pear apple pear apple",
            "a",
            "",
            "apricot banana",
        ] {
            let set = minhash::shingle_set(probe, 2);
            let expected: HashMap<_, _> = engine
                .store()
                .lookup_minhash(&set)
                .unwrap()
                .into_iter()
                .map(|(id, stored)| (id, minhash::containment(&set, &stored)))
                .collect();
            let actual: HashMap<_, _> = engine
                .store()
                .shingle_matches(&set)
                .unwrap()
                .into_iter()
                .map(|m| (m.memory_id, m.similarity))
                .collect();
            assert_eq!(actual, expected, "{probe}");
        }
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;
    use crate::{RecognitionConfig, RecognitionEngine};

    type Engine = RecognitionEngine<SqliteRecognitionStore>;

    const NOTES: [(&str, &str); 7] = [
        (
            "0123456789abcdef",
            "the quokka photo from rottnest island reached the archive",
        ),
        (
            "fedcba9876543210",
            "the ferry to rottnest island leaves fremantle at nine",
        ),
        (
            "m1",
            "packing list for the island ferry and the archive visit",
        ),
        (
            "zz-last",
            "archive visit moved to thursday after the ferry delay",
        ),
        (
            "12345",
            "the ferry delay pushed the archive visit to thursday",
        ),
        (
            "0000000000000000",
            "first key: the harbour cafe opens at nine",
        ),
        (
            "ffffffffffffffff",
            "last key: the lighthouse tour closes at five",
        ),
    ];
    const CUES: [&str; 4] = [
        "the quokka photo from rottnest island",
        "ferry to rottnest island",
        "archive visit",
        "",
    ];

    fn engine(path: &std::path::Path) -> Engine {
        RecognitionEngine::new(
            SqliteRecognitionStore::open(path).unwrap(),
            RecognitionConfig::default(),
        )
    }

    /// Every feature row with its ID decoded, sorted.
    fn rows(store: &SqliteRecognitionStore) -> Vec<String> {
        let column = store.layout.get().column();
        let mut out = Vec::new();
        for (table, rest) in [
            ("recognition_pairs", "hash, label"),
            ("recognition_grams", "hash, label"),
            ("recognition_minhash_sig", "hex(sig), NULL"),
            ("recognition_minhash_bands", "band_hash, NULL"),
        ] {
            let mut stmt = store
                .conn
                .prepare(&format!("SELECT {column}, {rest} FROM {table}"))
                .unwrap();
            let mut found = stmt.query([]).unwrap();
            let mut buf = [0; 16];
            while let Some(row) = found.next().unwrap() {
                let id = stored_id(row.get_ref(0).unwrap(), &mut buf)
                    .unwrap()
                    .to_owned();
                let a: rusqlite::types::Value = row.get(1).unwrap();
                let b: rusqlite::types::Value = row.get(2).unwrap();
                out.push(format!("{table} {id} {a:?} {b:?}"));
            }
        }
        out.sort();
        out
    }

    fn verdicts(e: &Engine) -> Vec<Vec<u8>> {
        CUES.iter()
            .map(|cue| serde_json::to_vec(&e.recognize(cue).unwrap()).unwrap())
            .collect()
    }

    fn cache_size(store: &SqliteRecognitionStore) -> i64 {
        store
            .conn
            .query_row("PRAGMA cache_size", [], |r| r.get(0))
            .unwrap()
    }

    fn on_disk(path: &std::path::Path, needle: &str) -> bool {
        let mut bytes = std::fs::read(path).unwrap();
        bytes.extend(std::fs::read(path.with_extension("db-wal")).unwrap_or_default());
        bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
    }

    #[test]
    fn keys_round_trip_and_sort_like_their_text() {
        for (id, key) in [
            ("0000000000000000", i64::MIN),
            ("7fffffffffffffff", -1),
            ("8000000000000000", 0),
            ("ffffffffffffffff", i64::MAX),
        ] {
            assert_eq!(hex_key(id), Some(key), "{id}");
        }
        let ids = [
            "0000000000000000",
            "00000000000000ff",
            "0123456789abcdef",
            "7fffffffffffffff",
            "8000000000000000",
            "a0b1c2d3e4f50617",
            "ffffffffffffffff",
        ];
        let mut buf = [0; 16];
        for id in ids {
            let key = hex_key(id).unwrap();
            let value = rusqlite::types::ValueRef::Integer(key);
            assert_eq!(stored_id(value, &mut buf).unwrap(), id);
            assert!(matches!(Layout::Keyed.key(id), Key::Int(_)));
            assert!(matches!(Layout::Text.key(id), Key::Text(_)));
        }
        let mut by_key = ids;
        by_key.sort_by_key(|id| hex_key(id));
        assert!(by_key.windows(2).all(|w| w[0] < w[1]));
        for other in [
            "",
            "m1",
            "12345",
            "1234567890123456789",
            "+123456789abcdef",
            "0123456789ABCDEF",
            "0123456789abcde",
            "0123456789abcdef0",
            "0123456789abcdeg",
            "ann-0123456789ab",
            "é123456789abcde",
        ] {
            assert_eq!(hex_key(other), None, "{other}");
            assert!(matches!(Layout::Keyed.key(other), Key::Text(_)));
        }
        let blob = rusqlite::types::ValueRef::Blob(&[0; 8]);
        assert!(stored_id(blob, &mut buf).is_err());
    }

    #[test]
    fn a_vacuum_converts_an_old_file_without_changing_a_result() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recognition.db");
        SqliteRecognitionStore::create_text_layout(&path).unwrap();
        let mut e = engine(&path);
        assert!(!e.store().keyed());
        for (id, text) in NOTES {
            e.enroll(id, text).unwrap();
        }
        let (before_rows, before) = (rows(e.store()), verdicts(&e));
        let read_only = SqliteRecognitionStore::open_read_only(&path).unwrap();
        assert!(!read_only.keyed());
        drop(read_only);

        e.store().vacuum().unwrap();
        assert!(e.store().keyed());
        assert_eq!(rows(e.store()), before_rows);
        assert_eq!(verdicts(&e), before);
        let kinds: Vec<(String, i64)> = e
            .store()
            .conn
            .prepare("SELECT typeof(memory_key), COUNT(*) FROM recognition_pairs GROUP BY 1")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            kinds
                .iter()
                .map(|(kind, _)| kind.as_str())
                .collect::<Vec<_>>(),
            ["integer", "text"]
        );
        let text_ids: Vec<String> = e
            .store()
            .conn
            .prepare(
                "SELECT memory_key FROM recognition_minhash_sig
                 WHERE typeof(memory_key) = 'text'",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(text_ids, ["12345", "m1", "zz-last"]);
        assert!(
            e.store()
                .conn
                .execute_batch("SELECT spectral_memory_key('m1')")
                .is_err(),
            "the conversion's function outlived it"
        );
        let old_indexes: i64 = e
            .store()
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_schema WHERE name LIKE '%\\_id' ESCAPE '\\'
                 OR sql LIKE '%memory_id%' AND name NOT IN ('recognition_enrolled',
                 'recognition_pending', 'sqlite_autoindex_recognition_enrolled_1',
                 'sqlite_autoindex_recognition_pending_1')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(old_indexes, 0, "a text-layout table or index survived");

        // A forget after conversion matches keys and text alike.
        assert!(e.forget("0123456789abcdef").unwrap());
        assert!(e.forget("m1").unwrap());
        assert!(!e.store().has_residue("0123456789abcdef").unwrap());
        assert!(!e.store().has_residue("m1").unwrap());
        drop(e);
        let e = engine(&path);
        assert!(e.store().keyed());
        assert!(SqliteRecognitionStore::open_read_only(&path)
            .unwrap()
            .keyed());
        assert!(rows(e.store())
            .iter()
            .all(|r| !r.contains(" 0123456789abcdef ") && !r.contains(" m1 ")));
    }

    #[test]
    fn a_failed_conversion_rolls_back_and_the_vacuum_still_erases() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recognition.db");
        SqliteRecognitionStore::create_text_layout(&path).unwrap();
        let mut e = engine(&path);
        for (id, text) in NOTES {
            e.enroll(id, text).unwrap();
        }
        // A table with the conversion's temporary name makes it fail.
        e.store()
            .conn
            .execute_batch("CREATE TABLE recognition_pairs_keyed (x)")
            .unwrap();
        e.store().truncate_wal().unwrap();
        assert!(on_disk(&path, "quokka"));
        assert!(e.forget("0123456789abcdef").unwrap());
        let (remaining, results) = (rows(e.store()), verdicts(&e));
        let cache = cache_size(e.store());

        e.store().vacuum().unwrap();
        assert!(!e.store().keyed());
        assert_eq!(cache_size(e.store()), cache);
        assert!(e
            .store()
            .conn
            .execute_batch("SELECT spectral_memory_key('m1')")
            .is_err());
        assert_eq!(rows(e.store()), remaining);
        assert_eq!(verdicts(&e), results);
        assert!(
            !on_disk(&path, "quokka"),
            "the erase must run after a failed conversion"
        );

        e.store()
            .conn
            .execute_batch("DROP TABLE recognition_pairs_keyed")
            .unwrap();
        e.store().vacuum().unwrap();
        assert!(e.store().keyed());
        assert_eq!(cache_size(e.store()), cache);
        assert_eq!(rows(e.store()), remaining);
        assert_eq!(verdicts(&e), results);
    }

    /// Other handles, read-only ones included, read the new layout after a
    /// conversion through one of them, instead of failing until reopened.
    #[test]
    fn other_handles_follow_a_conversion() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recognition.db");
        SqliteRecognitionStore::create_text_layout(&path).unwrap();
        let mut a = engine(&path);
        for (id, text) in NOTES {
            a.enroll(id, text).unwrap();
        }
        let mut b = engine(&path);
        let read_only = RecognitionEngine::new(
            SqliteRecognitionStore::open_read_only(&path).unwrap(),
            RecognitionConfig::default(),
        );
        let before = verdicts(&b);
        assert_eq!(verdicts(&read_only), before);

        a.store().vacuum().unwrap();
        assert!(a.store().keyed());
        assert_eq!(verdicts(&b), before);
        assert!(b.store().keyed());
        assert_eq!(verdicts(&read_only), before);
        assert!(read_only.store().keyed());
        assert!(b.forget("0123456789abcdef").unwrap());
        assert!(b.forget("12345").unwrap());
        for handle in [a.store(), read_only.store()] {
            assert!(!handle.has_residue("0123456789abcdef").unwrap());
            assert!(!handle.has_residue("12345").unwrap());
        }
        assert_eq!(rows(a.store()), rows(read_only.store()));
    }

    /// A key bound against a column with TEXT affinity would be compared as
    /// its decimal text, so 8000000000000001, whose key is 1, could match the
    /// text ID "1". Forgetting either must leave the other whole, in a text
    /// file, a new keyed file and a converted one.
    #[test]
    fn a_key_never_matches_the_text_of_its_number() {
        assert_eq!(hex_key("8000000000000001"), Some(1));
        let note = "the ferry to rottnest island leaves fremantle at nine";
        for (text_layout, convert) in [(true, false), (false, false), (true, true)] {
            for (gone, kept) in [("8000000000000001", "1"), ("1", "8000000000000001")] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("recognition.db");
                if text_layout {
                    SqliteRecognitionStore::create_text_layout(&path).unwrap();
                }
                let mut e = engine(&path);
                e.enroll("8000000000000001", note).unwrap();
                e.enroll("1", note).unwrap();
                if convert {
                    e.store().vacuum().unwrap();
                }
                assert_eq!(e.store().keyed(), !text_layout || convert);
                let of = |e: &Engine, id: &str| {
                    let rows = rows(e.store());
                    rows.iter()
                        .filter(|r| r.split(' ').nth(1) == Some(id))
                        .count()
                };
                let before = of(&e, kept);
                assert!(before > 0 && of(&e, gone) == before);
                assert!(e.forget(gone).unwrap());
                let case = format!("{gone} forgotten, text {text_layout}, converted {convert}");
                assert!(!e.store().has_residue(gone).unwrap(), "{case}");
                assert!(e.store().has_residue(kept).unwrap(), "{case}");
                assert!(e.store().is_enrolled(kept).unwrap(), "{case}");
                assert_eq!(of(&e, kept), before, "{case}");
                assert_eq!(of(&e, gone), 0, "{case}");
            }
        }
    }

    #[test]
    fn a_file_whose_tables_disagree_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recognition.db");
        drop(SqliteRecognitionStore::open(&path).unwrap());
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(
                "DROP TABLE recognition_grams;
                 CREATE TABLE recognition_grams (hash INTEGER, memory_id TEXT, label TEXT);",
            )
            .unwrap();
        assert!(SqliteRecognitionStore::open(&path).is_err());
        assert!(SqliteRecognitionStore::open_read_only(&path).is_err());
    }
}
