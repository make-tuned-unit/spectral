//! Concrete `MemoryStore` implementation using rusqlite with FTS5.
//!
//! # Memory mapping (mmap)
//!
//! By default, `SqliteStore` memory-maps the database file via SQLite's
//! `mmap_size` PRAGMA. This eliminates page cache eviction stalls that
//! otherwise produce 5–100 ms p99 latency outliers on multi-MB databases.
//!
//! The default mmap size adapts to the database file size at open time:
//!
//! - **Minimum:** 50 MB (covers small/empty brains)
//! - **Adaptive:** `file_size × 1.2` (20% headroom for growth)
//! - **Maximum:** 1 GB (cap for very large brains)
//!
//! Trade-offs:
//!
//! - **Memory pressure:** mmap'd pages count against process memory in
//!   utilities like `top`. On a 16 GB machine, mapping 1 GB is fine. On
//!   embedded systems with <512 MB RAM, consider disabling.
//! - **macOS:** mmap performance is excellent. **Linux:** also excellent.
//!   **Windows:** less consistent; consider testing if Windows is a target.
//! - **Brain growth past max:** if the database exceeds 1 GB, the portion
//!   beyond falls back to page cache behavior. Override `mmap_size`
//!   explicitly for very large brains.
//!
//! Override via [`SqliteStoreConfig::mmap_size`]:
//! - `None` (default): adaptive (50 MB – 1 GB)
//! - `Some(0)`: disable mmap entirely
//! - `Some(n)`: use exactly *n* bytes

use crate::{
    CompactionTier, ConsolidateOpts, ConsolidationEdge, ConsolidationResult, EntityField, Episode,
    EpisodeJoin, FieldSource, Fingerprint, FingerprintNeighbor, FingerprintPeer, ForgetReceipt,
    InvalidSourcePolicy, Memory, MemoryAnnotation, MemoryHit, MemoryStore, RelatedMemory,
    RetrievalEvent, SkipReason, SpectrogramRow, VocabularyFilterFuture, VocabularyTerm,
    WriteOutcome,
};
use rusqlite::{params, Connection, OptionalExtension};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use crate::TimeBucket;

mod activity;
mod delivery;
pub mod encounter;

/// Default number of read-only connections opened alongside the write
/// connection for file-backed databases.
///
/// Reads previously serialised behind the single write connection, capping
/// recall throughput at ~564/sec regardless of caller concurrency. Four covers
/// the measured plateau without holding many file descriptors open per brain;
/// tune via [`SqliteStoreConfig::read_pool_size`].
pub const DEFAULT_READ_POOL_SIZE: usize = 4;

/// Default FTS5 tokenizer for the memories index. Porter stemming bridges
/// plural/inflected queries to singular content deterministically and at
/// zero runtime cost — the recall-path complement to Spectral's no-LLM,
/// no-embedding retrieval commitment. Override via
/// `SqliteStoreConfig::fts_tokenizer` (set to `"unicode61"` or an empty
/// string to disable stemming).
pub const DEFAULT_FTS_TOKENIZER: &str = "porter unicode61";

/// FTS5 MATCH is superlinear in term count and runs under the connection lock,
/// so an unbounded term list stalls the whole store. WordQuery enforces
/// this limit even when a caller has not already bounded tokenization.
pub const MAX_FTS_TERMS: usize = 64;

/// One query word as a MATCH expression against the **stemmed** index
/// (`memories_fts`). Phrase-quoted so FTS5 operators inside a user query are
/// data, not syntax.
fn stemmed_match_term(word: &str) -> String {
    format!("\"{}\"", word.replace('"', ""))
}

/// One query word as phrases for the **unstemmed** fusion index
/// (`memories_fts_raw`), with a CONSERVATIVE regular-plural singular added
/// (`engineers` → `"engineers"`, `"engineer"`). This makes the exact channel
/// S-stemmer-like: it bridges regular plural↔singular (which pure-unstemmed
/// misses) WITHOUT porter's aggressive over-stemming that floods on shared
/// stems (`engineers`/`engineering` → `engin`). Only a single trailing `s` is
/// stripped, and only for len>3 words not ending in `ss`/`us`/`is` — so
/// `university`, `policy`, `class`, `status` are untouched and the collision
/// fixes are preserved.
fn raw_match_terms(word: &str) -> Vec<String> {
    let cleaned = word.replace('"', "");
    let lower = cleaned.to_lowercase();
    if lower.len() > 3
        && lower.ends_with('s')
        && !lower.ends_with("ss")
        && !lower.ends_with("us")
        && !lower.ends_with("is")
    {
        let singular = format!("\"{}\"", &cleaned[..cleaned.len() - 1]);
        vec![format!("\"{cleaned}\""), singular]
    } else {
        vec![format!("\"{cleaned}\"")]
    }
}

/// Stored timestamps can be UTC SQLite datetimes or RFC 3339 with an offset.
fn parse_store_time(s: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.to_utc())
        .or_else(|_| {
            chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f").map(|dt| dt.and_utc())
        })
        .ok()
}

fn parse_ts(s: &str) -> Option<f64> {
    parse_store_time(s).map(|dt| dt.timestamp() as f64)
}

/// Configuration for [`SqliteStore`].
#[derive(Debug, Clone, Default)]
pub struct SqliteStoreConfig {
    /// Maximum memory-map size for SQLite, in bytes.
    ///
    /// - `None` (default) — compute adaptively based on file size (50 MB – 1 GB).
    /// - `Some(0)` — disable mmap entirely (page cache only).
    /// - `Some(n)` — use exactly *n* bytes.
    pub mmap_size: Option<u64>,
    /// FTS5 tokenizer spec for the memories index (e.g. `"porter unicode61"`).
    ///
    /// - `None` (default) — fall back to [`DEFAULT_FTS_TOKENIZER`]
    ///   (`"porter unicode61"`). Formerly the `SPECTRAL_FTS_TOKENIZER` env
    ///   var; env overrides now live only in the bench harness. Porter
    ///   stemming bridges plural/inflected queries to singular content
    ///   ("doctors" → "doctor") at zero runtime cost; validated Tier-0/Tier-1
    ///   (see docs/internal/ORACLE_TIER0.md, docs/internal/TIER1_RESULTS.md).
    /// - `Some("unicode61")` — explicit no-stemming tokenizer (SQLite default
    ///   behavior). An empty string also disables the tokenize clause.
    /// - An existing database built with a different tokenizer is rebuilt
    ///   once on open (drop + recreate + repopulate of the FTS index; the
    ///   memories table itself is untouched). Not applied in read-only mode.
    pub fts_tokenizer: Option<String>,
    /// Open the database read-only. Default false.
    ///
    /// In read-only mode the connection is opened with
    /// `SQLITE_OPEN_READ_ONLY`, and **no** schema creation, migration, FTS
    /// rebuild, or backfill runs — opening never mutates the database. Any
    /// write attempted through the store fails at the driver level. This is
    /// the mode for federated read-time fan-out over a brain you don't own.
    /// Fails if the database file does not exist.
    pub read_only: bool,
    /// Number of extra read-only connections for concurrent recall.
    ///
    /// - `None` (default) — [`DEFAULT_READ_POOL_SIZE`] for file-backed
    ///   read-write opens; no pool otherwise.
    /// - `Some(0)` or `Some(1)` — disable pooling; all reads share the write
    ///   connection, the pre-pool behaviour.
    /// - `Some(n)` — open exactly *n* reader connections.
    ///
    /// Reads are correct either way; this only affects how many can run at
    /// once. WAL readers observe the latest committed snapshot, so a read
    /// issued after a committed write still sees it. Never applied to
    /// in-memory databases, where a second connection would be a different
    /// database entirely.
    pub read_pool_size: Option<usize>,
    /// Enable stemmed + unstemmed **RRF fusion** for FTS recall. Default false.
    ///
    /// Porter stemming (the default tokenizer) is a recall device that trades
    /// away precision: it bridges `doctors`→`doctor` but also conflates
    /// `university`→`univers`←`universe`, so a short colliding distractor can
    /// outrank the answer at a tight `k`. With fusion on, the store maintains a
    /// second, content-only, **unstemmed** (`unicode61`) FTS index and, at
    /// query time, fuses the porter-ranked and unstemmed-ranked lists by
    /// Reciprocal Rank Fusion (Cormack 2009, k=60). Different *representations*
    /// (the Beitzel precondition) — the fused list recovers both porter's
    /// over-stemming precision losses and the unstemmed channel's inflection
    /// misses; measured recall@1 0.57→1.00 on the fusion micro-bench. Rank-based,
    /// so no score normalization across the two BM25 scales.
    ///
    /// Costs a second FTS index (content only, kept in sync by triggers, purged
    /// on delete like the primary), so it is opt-in per the measure-before-
    /// defaulting discipline. Formerly the `SPECTRAL_FTS_FUSION` env var;
    /// env overrides now live only in the bench harness. On a
    /// read-only open the fused path is used only if the raw index already
    /// exists in the file (it is never created read-only).
    pub fts_fusion: bool,
}

/// SQLite-backed memory store with FTS5 search.
pub struct SqliteStore {
    conn: Arc<Mutex<Connection>>,
    /// Read-only connections used by hot read paths.
    ///
    /// Every operation used to serialise through `conn`, including reads, which
    /// capped recall throughput at ~564/sec no matter how many threads asked
    /// (measured: 1.54x at 2 threads, then flat at 4 and 8). WAL permits
    /// concurrent readers, so reads are spread across this pool while writes
    /// keep the single `conn` — preserving the existing write serialisation and
    /// last-write-wins semantics exactly.
    ///
    /// Empty when pooling does not apply: in-memory databases (a second
    /// connection would be a *different* database), already-read-only opens,
    /// or an explicit size of 0/1. `read_conn()` then falls back to `conn`.
    readers: Vec<Arc<Mutex<Connection>>>,
    /// Round-robin cursor into `readers`. Relaxed ordering: this only needs to
    /// spread load, not to be exact.
    next_reader: Arc<std::sync::atomic::AtomicUsize>,
    /// Whether `fts_search` should RRF-fuse the porter index with the unstemmed
    /// `memories_fts_raw` index. True only when fusion was requested AND the raw
    /// index is present in the file.
    fusion: bool,
    // Read-only handles may predate per-version observation timestamps.
    has_observed_at: bool,
    // Lazy, per-handle structural cue index. Always lock conn first.
    pattern_postings: Mutex<Option<encounter::PatternPostings>>,
    // Protected during installation by the primary connection lock.
    evidence_tracking: std::sync::OnceLock<()>,
    // The notes a restricted TACT or turn search leaves out.
    recall_projection: Mutex<Option<encounter::recall::RecallProjection>>,
    // Which notes hold a word, for words already searched. Lock conn first.
    kept_words: Mutex<Option<encounter::recall::KeptWords>>,
    // The last search that waited for the primary connection did so in vain.
    writer_is_slow: std::sync::atomic::AtomicBool,
    // Installed with the first of the two, under the primary connection lock.
    location_tracking: std::sync::OnceLock<()>,
    /// Session pairs are worked out from `memory_sessions` when read. False
    /// only on a read-only handle to a file that still stores them as rows.
    session_pairs_derived: bool,
    has_use_clock: bool,
}

impl std::fmt::Debug for SqliteStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteStore").finish_non_exhaustive()
    }
}

/// SQL rank for a stored visibility label, mirroring `str_to_vis` exactly:
/// anything unrecognised is Private (rank 0), matching the `_ => Private` arm.
/// Ordering is Private(0) < Team(1) < Org(2) < Public(3), so
/// `VIS_RANK_SQL >= n` is precisely `content_visibility.allows(context)`.
pub(crate) const VIS_RANK_SQL: &str =
    "(CASE m.visibility WHEN 'team' THEN 1 WHEN 'org' THEN 2 WHEN 'public' THEN 3 ELSE 0 END)";

/// Changes to memory rows each connection remembers by key.
pub(crate) const CHANGE_LOG: u64 = 4096;

/// Rank of the *context* a caller is reading in. `Private` is 0, which admits
/// every label — so a Private-context query needs no predicate at all.
pub(crate) fn visibility_rank(v: spectral_core::visibility::Visibility) -> i64 {
    use spectral_core::visibility::Visibility as V;
    match v {
        V::Private => 0,
        V::Team => 1,
        V::Org => 2,
        V::Public => 3,
    }
}

/// How long a connection waits for a competing writer before returning
/// SQLITE_BUSY. SQLite's default is 0 — the first contention fails outright.
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

// Unary + keeps SQLite on the occurrence key. An old file opened read-only
// still holds an outcome index, which would visit every 'used' member in
// the entire feedback history.
const RECORD_TURN_USAGE: &str = "INSERT INTO retrieval_events
        (query_hash, timestamp, memory_ids_json, method, wing, session_id, scope_rank)
     SELECT COALESCE(query_hash, ''), ?2,
        (SELECT json_group_array(memory_id) FROM (
            SELECT memory_id FROM turn_members
            WHERE occurrence_id = ?1 AND +outcome = 'used' ORDER BY rank, memory_id
        )),
        ?3 || policy,
        (SELECT m.wing FROM turn_members t JOIN memories m ON m.id = t.memory_id
         WHERE t.occurrence_id = ?1 AND t.rank = 0),
        session_id,
        (SELECT scope_rank FROM turn_members WHERE occurrence_id=?1 LIMIT 1)
     FROM turn_events WHERE occurrence_id = ?1";

// These are external-content FTS tables. Changes to density, signatures,
// episodes and other metadata leave the indexed document untouched. Include
// every SQLite spelling of rowid so a moved document still gets reindexed.
const FTS_UPDATE: &str = "CREATE TRIGGER IF NOT EXISTS memories_au
    AFTER UPDATE OF key, content, description, rowid, _rowid_, oid ON memories BEGIN
        INSERT INTO memories_fts(memories_fts, rowid, key, content, description)
        VALUES ('delete', old.rowid, old.key, old.content, COALESCE(old.description, ''));
        INSERT INTO memories_fts(rowid, key, content, description)
        VALUES (new.rowid, new.key, new.content, COALESCE(new.description, ''));
    END;";
const RAW_FTS_UPDATE: &str = "CREATE TRIGGER IF NOT EXISTS memories_au_raw
    AFTER UPDATE OF content, rowid, _rowid_, oid ON memories BEGIN
        INSERT INTO memories_fts_raw(memories_fts_raw, rowid, content)
        VALUES ('delete', old.rowid, old.content);
        INSERT INTO memories_fts_raw(rowid, content) VALUES (new.rowid, new.content);
    END;";

// Keep historical deliveries auditable, but sever their current-version join
// on the first content change. A digest alone cannot distinguish A -> B -> A,
// especially when callers import backdated observations. Late feedback,
// citations, co-use, reviews, and the scoped ledger all use the same join.
fn install_delivery_version_guard(conn: &Connection) -> anyhow::Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    if tx
        .prepare("SELECT retired_hash FROM turn_members LIMIT 0")
        .is_err()
    {
        tx.execute_batch("ALTER TABLE turn_members ADD COLUMN retired_hash TEXT")?;
    }
    // Existing rows may share the initial NULL instance. New rows get
    // their own value even on an upgraded database, where SQLite cannot
    // add a column with a non-constant default. Never rewrite old records.
    if tx
        .prepare("SELECT record_instance FROM memories LIMIT 0")
        .is_err()
    {
        tx.execute_batch("ALTER TABLE memories ADD COLUMN record_instance BLOB")?;
    }
    if tx
        .prepare("SELECT content_edit FROM memories LIMIT 0")
        .is_err()
    {
        tx.execute_batch(
            "ALTER TABLE memories ADD COLUMN content_edit INTEGER NOT NULL DEFAULT 0",
        )?;
    }
    tx.execute_batch(
        "CREATE TRIGGER IF NOT EXISTS assign_record_instance
         AFTER INSERT ON memories WHEN NEW.record_instance IS NULL
         BEGIN
             UPDATE memories SET record_instance=randomblob(16) WHERE rowid=NEW.rowid;
         END;
         CREATE TRIGGER IF NOT EXISTS count_content_edits
         AFTER UPDATE OF content ON memories WHEN OLD.content IS NOT NEW.content
         BEGIN
             UPDATE memories SET content_edit=OLD.content_edit+1 WHERE rowid=NEW.rowid;
         END;
         CREATE TRIGGER IF NOT EXISTS retire_turn_delivery
         AFTER UPDATE OF content ON memories WHEN OLD.content IS NOT NEW.content
         BEGIN
             UPDATE turn_members SET retired_hash=delivered_hash, delivered_hash=NULL
             WHERE memory_id=OLD.id AND delivered_hash IS NOT NULL;
         END;",
    )?;
    tx.commit()?;
    Ok(())
}

impl SqliteStore {
    /// Compute an adaptive mmap size based on database file size.
    fn compute_mmap_size(db_path: &Path) -> u64 {
        const MIN_MMAP: u64 = 52_428_800; // 50 MB
        const MAX_MMAP: u64 = 1_073_741_824; // 1 GB
        const HEADROOM: f64 = 1.2; // 20% above current size

        match std::fs::metadata(db_path) {
            Ok(m) => {
                let target = (m.len() as f64 * HEADROOM) as u64;
                target.clamp(MIN_MMAP, MAX_MMAP)
            }
            Err(_) => MIN_MMAP, // fallback for new databases
        }
    }

    /// Open `size` read-only connections against an existing database file.
    ///
    /// Called only after all schema creation and migration has finished on the
    /// write connection, so readers never observe a half-migrated file. Each
    /// gets the same per-connection pragmas as the writer plus
    /// `query_only = ON`, which turns any accidental write on a read path into
    /// a driver error rather than silent divergence.
    ///
    /// Best-effort: if a reader fails to open, the pool is simply smaller (or
    /// empty), and `read_conn()` falls back to the write connection. A brain
    /// that opens must not fail because an optional reader could not.
    fn open_reader_pool(path: &Path, mmap_size: u64, size: usize) -> Vec<Arc<Mutex<Connection>>> {
        use rusqlite::OpenFlags;
        let mut readers = Vec::with_capacity(size);
        for _ in 0..size {
            let opened = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .and_then(|c| {
                c.execute_batch(&format!(
                    "PRAGMA temp_store = MEMORY;
                     PRAGMA mmap_size  = {mmap_size};
                     PRAGMA query_only = ON;"
                ))
                .and_then(|_| c.busy_timeout(BUSY_TIMEOUT))
                .and_then(|_| encounter::set_up_connection(&c))
                .map(|_| c)
            });
            match opened {
                Ok(c) => readers.push(Arc::new(Mutex::new(c))),
                Err(e) => {
                    tracing::warn!("read-pool connection failed to open (non-fatal): {e}");
                    break;
                }
            }
        }
        readers
    }

    /// Resolve the configured read-pool size for a file-backed open.
    fn resolve_read_pool_size(config: &SqliteStoreConfig) -> usize {
        match config.read_pool_size {
            // 0 and 1 both mean "no separate readers" — with one reader there
            // is nothing to interleave with, so skip the extra file handle.
            Some(0) | Some(1) => 0,
            Some(n) => n,
            None => DEFAULT_READ_POOL_SIZE,
        }
    }

    /// A connection for a read-only query: round-robin over the pool, or the
    /// write connection when no pool exists.
    fn read_conn(&self) -> Arc<Mutex<Connection>> {
        if self.readers.is_empty() {
            return self.conn.clone();
        }
        let i = self
            .next_reader
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.readers[i % self.readers.len()].clone()
    }

    /// Open or create a memory database at the given path.
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        Self::open_with_config(path, &SqliteStoreConfig::default())
    }

    /// Open or create a memory database with explicit configuration.
    pub fn open_with_config(path: &Path, config: &SqliteStoreConfig) -> anyhow::Result<Self> {
        if config.read_only {
            return Self::open_read_only(path, config);
        }
        let conn = Connection::open(path)?;
        encounter::set_up_connection(&conn)?;

        let mmap_size = match config.mmap_size {
            Some(explicit) => explicit,
            None => Self::compute_mmap_size(path),
        };

        // Only the writer gets a 4 MiB SQLite cache target. Keep the
        // reader pool and the normal WAL checkpoint interval unchanged.
        conn.execute_batch(&format!(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous  = NORMAL;
             PRAGMA cache_size = -4096;
             PRAGMA temp_store   = MEMORY;
             PRAGMA mmap_size    = {mmap_size};"
        ))?;
        // SQLite defaults busy_timeout to 0: without this a second writer —
        // another Brain handle, or the archivist binary opening memory.db
        // directly — fails on first contention instead of waiting.
        conn.busy_timeout(BUSY_TIMEOUT)?;
        let fts_tokenizer = Self::resolve_fts_tokenizer(config);
        Self::init_schema(&conn, fts_tokenizer.as_deref())?;
        Self::migrate_provenance_columns(&conn, fts_tokenizer.as_deref())?;
        Self::migrate_fts_tokenizer(&conn, fts_tokenizer.as_deref())?;
        Self::migrate_fk_cascade(&conn)?;
        Self::optimize_writes(&conn)?;
        // Enable FK enforcement AFTER all migrations complete (migrate_fk_cascade
        // turns FK OFF for table rebuilds). This is per-connection in SQLite and
        // must be set on every connection before any DML runs.
        // Migration: drop the two redundant indexes on pre-existing brains.
        // `idx_memories_key` duplicates the UNIQUE constraint's implicit index;
        // `idx_memories_wing` is a prefix of `idx_memories_wing_recency`.
        // Both are write-path cost with no read-path benefit.
        conn.execute_batch(
            "DROP INDEX IF EXISTS idx_memories_key;
             DROP INDEX IF EXISTS idx_memories_wing;",
        )?;
        conn.execute_batch("PRAGMA foreign_keys = ON")?;
        // Stemmed + unstemmed RRF fusion: build/refresh the content-only
        // unstemmed index when requested (idempotent). Write-mode only.
        let fusion = if Self::fusion_enabled(config) {
            Self::ensure_fusion_index(&conn)?;
            true
        } else {
            false
        };
        // Readers open only after every migration above has completed, so they
        // can never observe a half-migrated file.
        let readers = Self::open_reader_pool(path, mmap_size, Self::resolve_read_pool_size(config));
        let has_observed_at = conn
            .prepare("SELECT content_observed_at FROM memories LIMIT 0")
            .is_ok();
        Ok(Self {
            has_observed_at,
            pattern_postings: Mutex::default(),
            evidence_tracking: Default::default(),
            recall_projection: Mutex::default(),
            kept_words: Mutex::default(),
            writer_is_slow: Default::default(),
            location_tracking: Default::default(),
            has_use_clock: true,
            session_pairs_derived: true,
            conn: Arc::new(Mutex::new(conn)),
            readers,
            next_reader: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            fusion,
        })
    }

    /// Open an existing memory database strictly read-only: the connection
    /// carries `SQLITE_OPEN_READ_ONLY`, and no schema creation, migration,
    /// FTS rebuild, or backfill runs. Opening never mutates the file; any
    /// write attempted later fails at the driver level. Fails if the file
    /// does not exist.
    fn open_read_only(path: &Path, config: &SqliteStoreConfig) -> anyhow::Result<Self> {
        use rusqlite::OpenFlags;
        if !path.exists() {
            anyhow::bail!(
                "read-only open requires an existing database: {} not found",
                path.display()
            );
        }
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        encounter::set_up_connection(&conn)?;
        let mmap_size = match config.mmap_size {
            Some(explicit) => explicit,
            None => Self::compute_mmap_size(path),
        };
        // Per-connection, non-persistent pragmas only.
        conn.execute_batch(&format!(
            "PRAGMA temp_store = MEMORY;
             PRAGMA mmap_size  = {mmap_size};
             PRAGMA query_only = ON;"
        ))?;
        // Read-only: never create the raw index; fuse only if it already exists
        // in the file (a replica synced from a fusion-enabled brain).
        let fusion = Self::fusion_enabled(config) && Self::fusion_index_present(&conn);
        // Federated read-time fan-out is exactly the concurrent-read case, so
        // a read-only open gets a pool too. Nothing here mutates the file.
        let readers = Self::open_reader_pool(path, mmap_size, Self::resolve_read_pool_size(config));
        let has_observed_at = conn
            .prepare("SELECT content_observed_at FROM memories LIMIT 0")
            .is_ok();
        let has_use_clock = conn
            .prepare("SELECT used_at_utc FROM turn_members LIMIT 0")
            .is_ok();
        let session_pairs_derived = conn
            .prepare("SELECT sessions FROM co_retrieval_state LIMIT 0")
            .is_ok();
        Ok(Self {
            has_observed_at,
            pattern_postings: Mutex::default(),
            evidence_tracking: Default::default(),
            recall_projection: Mutex::default(),
            kept_words: Mutex::default(),
            writer_is_slow: Default::default(),
            location_tracking: Default::default(),
            has_use_clock,
            session_pairs_derived,
            conn: Arc::new(Mutex::new(conn)),
            readers,
            next_reader: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            fusion,
        })
    }

    /// Create an in-memory database (useful for tests).
    pub fn open_in_memory() -> anyhow::Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        encounter::set_up_connection(&conn)?;
        let fts_tokenizer = Self::resolve_fts_tokenizer(&SqliteStoreConfig::default());
        Self::init_schema(&conn, fts_tokenizer.as_deref())?;
        Self::migrate_provenance_columns(&conn, fts_tokenizer.as_deref())?;
        Self::migrate_fts_tokenizer(&conn, fts_tokenizer.as_deref())?;
        Self::migrate_fk_cascade(&conn)?;
        Self::optimize_writes(&conn)?;
        conn.execute_batch("PRAGMA foreign_keys = ON")?;
        let has_observed_at = conn
            .prepare("SELECT content_observed_at FROM memories LIMIT 0")
            .is_ok();
        Ok(Self {
            has_observed_at,
            pattern_postings: Mutex::default(),
            evidence_tracking: Default::default(),
            recall_projection: Mutex::default(),
            kept_words: Mutex::default(),
            writer_is_slow: Default::default(),
            location_tracking: Default::default(),
            has_use_clock: true,
            session_pairs_derived: true,
            conn: Arc::new(Mutex::new(conn)),
            // No pool: a second connection to ":memory:" is a *different*
            // database, not another view of this one.
            readers: Vec::new(),
            next_reader: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            fusion: false,
        })
    }

    /// Legacy resonance candidates. Both visibility and wing exclusion
    /// precede the budget, so an invisible twin cannot displace a candidate.
    pub fn cross_wing_spectrograms(
        &self,
        seed_wing: Option<&str>,
        visibility: spectral_core::visibility::Visibility,
        limit: usize,
    ) -> anyhow::Result<Vec<SpectrogramRow>> {
        let conn = self.read_conn();
        let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT s.memory_id, m.wing, s.entity_density, s.action_type,
                    s.decision_polarity, s.causal_depth, s.emotional_valence,
                    s.temporal_specificity, s.novelty, s.peak_dimensions
             FROM memory_spectrogram s JOIN memories m ON m.id = s.memory_id
             WHERE {VIS_RANK_SQL} >= ?1 AND (?2 IS NULL OR m.wing IS NOT ?2)
             ORDER BY s.memory_id LIMIT ?3"
        ))?;
        let rows = stmt.query_map(
            params![visibility_rank(visibility), seed_wing, limit],
            |row| {
                Ok(SpectrogramRow {
                    memory_id: row.get(0)?,
                    wing: row.get(1)?,
                    entity_density: row.get(2)?,
                    action_type: row.get(3)?,
                    decision_polarity: row.get(4)?,
                    causal_depth: row.get(5)?,
                    emotional_valence: row.get(6)?,
                    temporal_specificity: row.get(7)?,
                    novelty: row.get(8)?,
                    peak_dimensions: row.get(9)?,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Whether stemmed+unstemmed fusion is requested: the explicit config
    /// flag. Default false. (Formerly also the `SPECTRAL_FTS_FUSION` env var;
    /// env overrides now live only in the bench harness.)
    fn fusion_enabled(config: &SqliteStoreConfig) -> bool {
        config.fts_fusion
    }

    /// Whether the unstemmed fusion index exists in the database file.
    fn fusion_index_present(conn: &Connection) -> bool {
        conn.query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='memories_fts_raw'",
            [],
            |_| Ok(()),
        )
        .is_ok()
    }

    /// Idempotently create the content-only, **unstemmed** (`unicode61`) FTS
    /// index used as the second fusion channel, its sync triggers, and populate
    /// it from `memories`. The primary porter index is untouched. Cheap to
    /// re-run: returns early once the table exists (triggers keep it in sync,
    /// and the AFTER DELETE trigger purges it on `forget`, so no changes are
    /// needed in the delete path).
    fn ensure_fusion_index(conn: &Connection) -> anyhow::Result<()> {
        if Self::fusion_index_present(conn) {
            return Ok(());
        }
        // One transaction: the CREATE and its repopulating INSERT commit together,
        // so a crash between them can't leave `memories_fts_raw` present-but-empty
        // (which `fusion_index_present` would then treat as built, skipping the
        // repopulate forever).
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        // A competing opener may have completed the build while we waited.
        if Self::fusion_index_present(&tx) {
            return Ok(());
        }
        tx.execute_batch(&format!(
            "CREATE VIRTUAL TABLE memories_fts_raw USING fts5(
                 content,
                 content=memories, content_rowid=rowid, tokenize = 'unicode61'
             );
             CREATE TRIGGER IF NOT EXISTS memories_ai_raw AFTER INSERT ON memories BEGIN
                 INSERT INTO memories_fts_raw(rowid, content) VALUES (new.rowid, new.content);
             END;
             CREATE TRIGGER IF NOT EXISTS memories_ad_raw AFTER DELETE ON memories BEGIN
                 INSERT INTO memories_fts_raw(memories_fts_raw, rowid, content)
                 VALUES ('delete', old.rowid, old.content);
             END;
             {RAW_FTS_UPDATE}
             INSERT INTO memories_fts_raw(rowid, content) SELECT rowid, content FROM memories;",
        ))?;
        tx.commit()?;
        Ok(())
    }

    fn optimize_writes(conn: &Connection) -> anyhow::Result<()> {
        // The target index already covers links whose halls are equal.
        // Keep the anchor index only for the remaining links. IS NOT also
        // preserves legacy rows with a NULL target. The fingerprint hash
        // already incorporates the wing, which we still verify in SQL.
        let full_anchor: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_index_list('constellation_fingerprints')
             WHERE name='idx_fp_wing_anchor_hall' AND partial=0)",
            [],
            |row| row.get(0),
        )?;
        // Include the filter and projected fields so the capped peer
        // read never needs the table pages holding the memory bodies.
        let old_peer_index: bool = conn.query_row(
            "SELECT count(*) = 3 FROM pragma_index_info('idx_memories_wing_recency')",
            [],
            |row| row.get(0),
        )?;
        let tx = conn.unchecked_transaction()?;
        // Install after the FK migration, which copies the original column
        // layout. NULL denotes an older profile with unknown provenance.
        let has_input: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('memory_spectrogram')
             WHERE name='uses_description')",
            [],
            |row| row.get(0),
        )?;
        if !has_input {
            tx.execute_batch("ALTER TABLE memory_spectrogram ADD COLUMN uses_description INTEGER")?;
        }
        tx.execute_batch(
            "CREATE TRIGGER IF NOT EXISTS retire_spectrogram
             AFTER UPDATE OF content, description ON memories
             WHEN old.content IS NOT new.content OR old.description IS NOT new.description
             BEGIN
                DELETE FROM memory_spectrogram
                WHERE memory_id=old.id AND (old.content IS NOT new.content
                   OR uses_description=1 OR (uses_description IS NULL AND old.description IS NOT NULL));
             END;",
        )?;
        encounter::install_graph_sources(&tx)?;
        if old_peer_index {
            tx.execute_batch("DROP INDEX IF EXISTS idx_memories_wing_recency")?;
        }
        if full_anchor {
            tx.execute_batch("DROP INDEX IF EXISTS idx_fp_wing_anchor_hall")?;
        }
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_memories_wing_recency
                ON memories(wing, datetime(created_at) DESC, id DESC, signal_score, hall, created_at);
             DROP INDEX IF EXISTS idx_fp_wing_hash;
             CREATE INDEX IF NOT EXISTS idx_fp_hash ON constellation_fingerprints(fingerprint_hash);
             CREATE INDEX IF NOT EXISTS idx_fp_wing_anchor_hall
                ON constellation_fingerprints(wing, anchor_hall) WHERE anchor_hall IS NOT target_hall;
             CREATE INDEX IF NOT EXISTS idx_fp_wing_target_hall
                ON constellation_fingerprints(wing, target_hall);
             CREATE INDEX IF NOT EXISTS idx_fp_anchor_id ON constellation_fingerprints(anchor_memory_id);
             CREATE INDEX IF NOT EXISTS idx_fp_target_id ON constellation_fingerprints(target_memory_id);",
        )?;
        tx.commit()?;
        // Upgrade legacy triggers without rebuilding either FTS table. A raw
        // index can be present even on a handle with fusion disabled.
        for (name, ddl) in [
            ("memories_au", FTS_UPDATE),
            ("memories_au_raw", RAW_FTS_UPDATE),
        ] {
            let upgrade: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger'
                 AND name=?1 AND sql LIKE '%AFTER UPDATE ON memories%')",
                [name],
                |row| row.get(0),
            )?;
            if upgrade {
                let tx = conn.unchecked_transaction()?;
                tx.execute_batch(&format!("DROP TRIGGER IF EXISTS {name}; {ddl}"))?;
                tx.commit()?;
            }
        }
        Ok(())
    }

    /// Resolve the FTS tokenizer: explicit config, then
    /// [`DEFAULT_FTS_TOKENIZER`] (porter stemming). The spec is sanitized to
    /// bare words so it can be embedded in a `tokenize = '…'` clause. An
    /// explicit empty value resolves to `None` — no tokenize clause, i.e.
    /// SQLite's unstemmed unicode61 default. (Formerly also the
    /// `SPECTRAL_FTS_TOKENIZER` env var; env overrides now live only in the
    /// bench harness.)
    fn resolve_fts_tokenizer(config: &SqliteStoreConfig) -> Option<String> {
        let raw = config
            .fts_tokenizer
            .clone()
            .unwrap_or_else(|| DEFAULT_FTS_TOKENIZER.to_string());
        let safe: String = raw
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == ' ' || *c == '_')
            .collect();
        let safe = safe.trim().to_string();
        if safe.is_empty() {
            None
        } else {
            Some(safe)
        }
    }

    /// Render the optional `tokenize` argument for the FTS5 CREATE statement.
    fn fts_tokenize_clause(fts_tokenizer: Option<&str>) -> String {
        match fts_tokenizer {
            Some(t) => format!(", tokenize = '{t}'"),
            None => String::new(),
        }
    }

    /// SQL batch that drops and recreates the memories FTS index (table,
    /// triggers) with the given tokenizer, then repopulates it from the
    /// memories table. Used by both the description-column migration and the
    /// tokenizer-change migration. The memories table itself is untouched.
    fn fts_rebuild_batch(fts_tokenizer: Option<&str>) -> String {
        let fts_tok = Self::fts_tokenize_clause(fts_tokenizer);
        format!(
            "DROP TRIGGER IF EXISTS memories_ai;
             DROP TRIGGER IF EXISTS memories_ad;
             DROP TRIGGER IF EXISTS memories_au;
             DROP TABLE IF EXISTS memories_fts;

             CREATE VIRTUAL TABLE memories_fts USING fts5(
                 key, content, description,
                 content=memories, content_rowid=rowid{fts_tok}
             );

             CREATE TRIGGER memories_ai AFTER INSERT ON memories BEGIN
                 INSERT INTO memories_fts(rowid, key, content, description)
                 VALUES (new.rowid, new.key, new.content, COALESCE(new.description, ''));
             END;
             CREATE TRIGGER memories_ad AFTER DELETE ON memories BEGIN
                 INSERT INTO memories_fts(memories_fts, rowid, key, content, description)
                 VALUES ('delete', old.rowid, old.key, old.content, COALESCE(old.description, ''));
             END;
             {FTS_UPDATE}

             INSERT INTO memories_fts(rowid, key, content, description)
             SELECT rowid, key, content, COALESCE(description, '') FROM memories;"
        )
    }

    /// Keep the old FTS table and triggers until the replacement is populated.
    /// SQLite statement errors do not necessarily abort the open transaction.
    /// Drop rolls back DDL and data before control returns to the caller.
    fn apply_fts_rebuild(conn: &Connection, batch: &str) -> anyhow::Result<()> {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch(batch)?;
        tx.commit()?;
        Ok(())
    }

    /// Extract the tokenizer spec from an FTS5 CREATE statement as recorded
    /// in `sqlite_master`, e.g. `tokenize = 'porter unicode61'` →
    /// `Some("porter unicode61")`. Returns `None` when no tokenize clause is
    /// present (SQLite default tokenizer).
    fn parse_fts_tokenize_spec(sql: &str) -> Option<String> {
        let idx = sql.find("tokenize")?;
        let rest = &sql[idx..];
        let open = rest.find('\'')?;
        let quoted = &rest[open + 1..];
        let close = quoted.find('\'')?;
        Some(quoted[..close].trim().to_string())
    }

    /// Idempotent migration: rebuild the FTS index when the tokenizer the
    /// database was built with differs from the resolved tokenizer. FTS5 bakes
    /// the tokenizer into the index at creation time, so a tokenizer change
    /// (e.g. the porter-stemming default introduced after older databases were
    /// created) requires a one-time drop + recreate + repopulate.
    fn migrate_fts_tokenizer(conn: &Connection, fts_tokenizer: Option<&str>) -> anyhow::Result<()> {
        let fts_sql: Option<String> = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name = 'memories_fts'",
                [],
                |row| row.get(0),
            )
            .ok();
        let Some(sql) = fts_sql else {
            return Ok(()); // no FTS table yet; init_schema creates it correctly
        };
        let current = Self::parse_fts_tokenize_spec(&sql);
        let desired = fts_tokenizer.map(|t| t.trim().to_string());
        if current == desired {
            return Ok(());
        }
        tracing::info!(
            from = current.as_deref().unwrap_or("<default>"),
            to = desired.as_deref().unwrap_or("<default>"),
            "rebuilding memories_fts for tokenizer change"
        );
        Self::apply_fts_rebuild(conn, &Self::fts_rebuild_batch(fts_tokenizer))
    }

    fn init_schema(conn: &Connection, fts_tokenizer: Option<&str>) -> anyhow::Result<()> {
        let fts_tok = Self::fts_tokenize_clause(fts_tokenizer);
        conn.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS memories (
                id            TEXT PRIMARY KEY,
                key           TEXT NOT NULL UNIQUE,
                content       TEXT NOT NULL,
                category      TEXT NOT NULL DEFAULT 'core',
                wing          TEXT DEFAULT NULL,
                hall          TEXT DEFAULT NULL,
                signal_score  REAL DEFAULT 0.5,
                visibility    TEXT NOT NULL DEFAULT 'private',
                created_at    TEXT NOT NULL DEFAULT (datetime('now')),
                updated_at    TEXT NOT NULL DEFAULT (datetime('now')),
                source        TEXT DEFAULT NULL,
                device_id     BLOB DEFAULT NULL,
                confidence    REAL NOT NULL DEFAULT 1.0,
                record_instance BLOB DEFAULT (randomblob(16)),
                content_edit INTEGER NOT NULL DEFAULT 0
            );
            -- NOTE: no index on `key` — the column is `TEXT NOT NULL UNIQUE`,
            -- so SQLite already maintains an implicit unique index for it. An
            -- explicit one is a pure duplicate paid on every write.
            --
            -- NOTE: no standalone index on `wing` either — it is the leading
            -- column of `idx_memories_wing_recency`, which serves `WHERE wing =
            -- ?` equally well.
            --
            -- Measured: dropping these two takes per-row insert from ~0.19 to
            -- ~0.13 ms (28-35% faster). Index maintenance is ~50% of ingest
            -- cost; see docs/internal/ingest-gap-decomposition-2026-08-03.md.
            CREATE INDEX IF NOT EXISTS idx_memories_signal ON memories(signal_score);
            -- optimize_writes installs the peer index after migrations.
            CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(
                key, content, description,
                content=memories, content_rowid=rowid{fts_tok}
            );

            CREATE TRIGGER IF NOT EXISTS memories_ai AFTER INSERT ON memories BEGIN
                INSERT INTO memories_fts(rowid, key, content, description)
                VALUES (new.rowid, new.key, new.content, COALESCE(new.description, ''));
            END;
            CREATE TRIGGER IF NOT EXISTS memories_ad AFTER DELETE ON memories BEGIN
                INSERT INTO memories_fts(memories_fts, rowid, key, content, description)
                VALUES ('delete', old.rowid, old.key, old.content, COALESCE(old.description, ''));
            END;
            {FTS_UPDATE}

            CREATE TABLE IF NOT EXISTS constellation_fingerprints (
                id                TEXT PRIMARY KEY,
                fingerprint_hash  TEXT NOT NULL,
                anchor_memory_id  TEXT NOT NULL,
                target_memory_id  TEXT NOT NULL,
                wing              TEXT,
                anchor_hall       TEXT,
                target_hall       TEXT,
                time_delta_bucket TEXT,
                created_at        TEXT,
                FOREIGN KEY (anchor_memory_id) REFERENCES memories(id) ON DELETE CASCADE,
                FOREIGN KEY (target_memory_id) REFERENCES memories(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS memory_spectrogram (
                memory_id         TEXT PRIMARY KEY,
                entity_density    REAL,
                action_type       TEXT,
                decision_polarity REAL,
                causal_depth      REAL,
                emotional_valence REAL,
                temporal_specificity REAL,
                novelty           REAL,
                peak_dimensions   TEXT,
                created_at        TEXT DEFAULT (datetime('now')),
                FOREIGN KEY (memory_id) REFERENCES memories(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_spectrogram_action ON memory_spectrogram(action_type);

            -- Persistent, versioned, per-memory local vector cache for callers
            -- supplying a local Embedder via conversation_index_cached. Keyed
            -- by (memory_id, model_id) and bound to content_hash; FK cascade
            -- plus content-update trigger keep deletion and edit semantics exact.
            CREATE TABLE IF NOT EXISTS memory_vectors (
                memory_id    TEXT NOT NULL,
                model_id     TEXT NOT NULL,
                content_hash TEXT NOT NULL,
                dims         INTEGER NOT NULL,
                vector       BLOB NOT NULL,
                PRIMARY KEY (memory_id, model_id),
                FOREIGN KEY (memory_id) REFERENCES memories(id) ON DELETE CASCADE
            );
            CREATE TRIGGER IF NOT EXISTS memory_vectors_content_change
            AFTER UPDATE OF content ON memories
            WHEN old.content IS NOT new.content
            BEGIN
                DELETE FROM memory_vectors WHERE memory_id = new.id;
            END;

            CREATE TABLE IF NOT EXISTS episodes (
                id             TEXT PRIMARY KEY,
                started_at     TEXT NOT NULL,
                ended_at       TEXT NOT NULL,
                memory_count   INTEGER NOT NULL DEFAULT 0,
                wing           TEXT NOT NULL,
                summary_preview TEXT,
                created_at     TEXT NOT NULL DEFAULT (datetime('now')),
                updated_at     TEXT NOT NULL DEFAULT (datetime('now')),
                audience       INTEGER DEFAULT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_episodes_started_at ON episodes(started_at);
            -- Both lookup on ingest and per-wing listing use this order.
            CREATE INDEX IF NOT EXISTS idx_episodes_wing_recent ON episodes(wing, ended_at DESC, id);
            DROP INDEX IF EXISTS idx_episodes_wing;

            CREATE TABLE IF NOT EXISTS memory_annotations (
                id          TEXT PRIMARY KEY,
                memory_id   TEXT NOT NULL,
                description TEXT NOT NULL,
                who         TEXT NOT NULL,
                why         TEXT NOT NULL,
                where_      TEXT,
                when_       TEXT NOT NULL,
                how         TEXT NOT NULL,
                created_at  TEXT NOT NULL DEFAULT (datetime('now')),
                FOREIGN KEY (memory_id) REFERENCES memories(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_annotations_memory_id
                ON memory_annotations(memory_id);

            CREATE TABLE IF NOT EXISTS consolidation_edges (
                source_key      TEXT NOT NULL,
                target_key      TEXT NOT NULL,
                consolidated_at TEXT NOT NULL DEFAULT (datetime('now')),
                PRIMARY KEY (source_key, target_key),
                FOREIGN KEY (source_key) REFERENCES memories(key) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_consolidation_target
                ON consolidation_edges(target_key);

            CREATE TABLE IF NOT EXISTS entity_fields (
                entity_id   TEXT NOT NULL,
                field_name  TEXT NOT NULL,
                value       TEXT NOT NULL,
                source      TEXT NOT NULL,
                source_url  TEXT,
                updated_at  TEXT NOT NULL,
                PRIMARY KEY (entity_id, field_name)
            );
            -- The composite PK already indexes the entity_id prefix (fast
            -- per-entity load). This secondary index supports cross-entity
            -- queries by field_name.
            CREATE INDEX IF NOT EXISTS idx_entity_fields_name
                ON entity_fields(field_name);"
        ))?;
        Ok(())
    }

    /// Idempotent migration: adds source/device_id/confidence columns to
    /// existing databases that lack them.
    fn migrate_provenance_columns(
        conn: &Connection,
        fts_tokenizer: Option<&str>,
    ) -> anyhow::Result<()> {
        let mut has_source = false;
        let mut has_device_id = false;
        let mut has_confidence = false;

        let mut stmt = conn.prepare("PRAGMA table_info(memories)")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        for name in rows {
            match name?.as_str() {
                "source" => has_source = true,
                "device_id" => has_device_id = true,
                "confidence" => has_confidence = true,
                _ => {}
            }
        }

        if !has_source {
            conn.execute_batch("ALTER TABLE memories ADD COLUMN source TEXT DEFAULT NULL")?;
        }
        if !has_device_id {
            conn.execute_batch("ALTER TABLE memories ADD COLUMN device_id BLOB DEFAULT NULL")?;
        }
        if !has_confidence {
            conn.execute_batch(
                "ALTER TABLE memories ADD COLUMN confidence REAL NOT NULL DEFAULT 1.0",
            )?;
        }

        // Check for last_reinforced_at column (added for Memify feedback loop)
        let mut has_last_reinforced = false;
        let mut stmt2 = conn.prepare("PRAGMA table_info(memories)")?;
        let rows2 = stmt2.query_map([], |row| row.get::<_, String>(1))?;
        for name in rows2 {
            if name?.as_str() == "last_reinforced_at" {
                has_last_reinforced = true;
            }
        }
        if !has_last_reinforced {
            conn.execute_batch(
                "ALTER TABLE memories ADD COLUMN last_reinforced_at TEXT DEFAULT NULL",
            )?;
        }

        // episode_id column
        let mut has_episode_id = false;
        let mut stmt3 = conn.prepare("PRAGMA table_info(memories)")?;
        let rows3 = stmt3.query_map([], |row| row.get::<_, String>(1))?;
        for name in rows3 {
            if name?.as_str() == "episode_id" {
                has_episode_id = true;
            }
        }
        if !has_episode_id {
            conn.execute_batch(
                "ALTER TABLE memories ADD COLUMN episode_id TEXT DEFAULT NULL;
                 CREATE INDEX IF NOT EXISTS idx_memories_episode_id ON memories(episode_id);",
            )?;
        }
        if conn
            .prepare("SELECT audience FROM episodes LIMIT 0")
            .is_err()
        {
            conn.execute_batch("ALTER TABLE episodes ADD COLUMN audience INTEGER DEFAULT NULL")?;
        }

        // retrieval_events table (recall→recognition feedback loop)
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS retrieval_events (
                id              INTEGER PRIMARY KEY AUTOINCREMENT,
                query_hash      TEXT NOT NULL,
                timestamp       TEXT NOT NULL,
                memory_ids_json TEXT NOT NULL,
                method          TEXT NOT NULL,
                wing            TEXT,
                question_type   TEXT,
                scope_rank      INTEGER
            );
            CREATE INDEX IF NOT EXISTS idx_retrieval_events_ts
                ON retrieval_events(timestamp);
            CREATE INDEX IF NOT EXISTS idx_retrieval_events_query_hash
                ON retrieval_events(query_hash);",
        )?;

        // ── Turn-outcome ledger ──────────────────────────────────────────
        // `retrieval_events` records only a flat id list, and the turn path
        // writes only the USED subset into it. That makes "delivered
        // repeatedly and never used" unanswerable: negative and neutral
        // evidence does not survive the call. These two tables persist the
        // full delivery — every member, its rank, and its outcome — so
        // exposure, use, and rejection are all durable and attributable.
        //
        // `occurrence_id` identifies one real-world turn. It is deliberately
        // NOT the delivery digest: two identical deliveries are two distinct
        // turns, and collapsing them would undercount exposure — the exact
        // quantity this ledger exists to measure. `delivery_digest` is the
        // content-addressed shape of what was returned, kept alongside so
        // repeat deliveries remain detectable.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS turn_events (
                occurrence_id   TEXT PRIMARY KEY,
                delivery_digest TEXT NOT NULL,
                query_hash      TEXT,
                session_id      TEXT,
                policy          TEXT NOT NULL,
                delivered_at    TEXT NOT NULL,
                committed_at    TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_turn_events_digest
                ON turn_events(delivery_digest);
            CREATE INDEX IF NOT EXISTS idx_turn_events_delivered_at
                ON turn_events(delivered_at);

            CREATE TABLE IF NOT EXISTS turn_members (
                occurrence_id TEXT NOT NULL,
                rank          INTEGER NOT NULL,
                memory_id     TEXT NOT NULL,
                memory_key    TEXT NOT NULL,
                outcome       TEXT NOT NULL DEFAULT 'unreported',
                PRIMARY KEY (occurrence_id, memory_id),
                FOREIGN KEY (occurrence_id) REFERENCES turn_events(occurrence_id)
                    ON DELETE CASCADE,
                -- `forget` must erase ledger rows too: this table holds the
                -- memory's id AND key, so without this cascade a forgotten
                -- memory would leave residue and break the D1 schema-derived
                -- substrate sweep in the deletion-guarantees suite.
                FOREIGN KEY (memory_id) REFERENCES memories(id)
                    ON DELETE CASCADE
            );",
        )?;

        // Do not backfill use evidence for old deliveries. Neither the old
        // bytes nor the visibility of those conversations can be inferred.
        if conn
            .prepare("SELECT delivered_hash FROM turn_members LIMIT 0")
            .is_err()
        {
            conn.execute_batch("ALTER TABLE turn_members ADD COLUMN delivered_hash TEXT")?;
        }
        if conn
            .prepare("SELECT scope_rank FROM turn_members LIMIT 0")
            .is_err()
        {
            conn.execute_batch("ALTER TABLE turn_members ADD COLUMN scope_rank INTEGER")?;
        }

        // Opt-in only. Old turns cannot be retroactively paired with cues.
        if conn
            .prepare("SELECT situation_hash FROM turn_members LIMIT 0")
            .is_err()
        {
            conn.execute_batch("ALTER TABLE turn_members ADD COLUMN situation_hash BLOB")?;
        }
        if conn
            .prepare("SELECT template_hash FROM turn_members LIMIT 0")
            .is_err()
        {
            conn.execute_batch("ALTER TABLE turn_members ADD COLUMN template_hash BLOB")?;
        }
        // voided_at column (turn-void verb, dispatch 2026-08-06n): marks a
        // turn abandoned before adjudication. Additive; NULL for every turn
        // that predates the verb.
        let mut has_voided_at = false;
        let mut stmt_v = conn.prepare("PRAGMA table_info(turn_events)")?;
        let rows_v = stmt_v.query_map([], |row| row.get::<_, String>(1))?;
        for name in rows_v {
            if name?.as_str() == "voided_at" {
                has_voided_at = true;
            }
        }
        drop(stmt_v);
        if !has_voided_at {
            conn.execute_batch("ALTER TABLE turn_events ADD COLUMN voided_at TEXT DEFAULT NULL")?;
        }

        encounter::install_use_clock(conn)?;
        install_delivery_version_guard(conn)?;

        // A content hash alone cannot distinguish an old version from
        // a later, backdated restoration of the same bytes. Break existing
        // links at edit time, even when the caller edits through another handle.
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_turn_situation ON turn_members(situation_hash)
             WHERE situation_hash IS NOT NULL;
             CREATE TRIGGER IF NOT EXISTS situation_content_change
             AFTER UPDATE OF content ON memories WHEN OLD.content IS NOT NEW.content
             BEGIN
                 UPDATE turn_members SET situation_hash=NULL
                 WHERE memory_id=OLD.id AND situation_hash IS NOT NULL;
             END;
             CREATE TRIGGER IF NOT EXISTS situation_close
             AFTER UPDATE OF committed_at, voided_at ON turn_events
             WHEN NEW.committed_at IS NOT NULL OR NEW.voided_at IS NOT NULL
             BEGIN
                 UPDATE turn_members SET situation_hash=NULL
                 WHERE occurrence_id=NEW.occurrence_id AND situation_hash IS NOT NULL
                   AND (NEW.voided_at IS NOT NULL OR +outcome='unreported');
             END;
             CREATE INDEX IF NOT EXISTS idx_turn_situation_template ON turn_members(template_hash)
             WHERE template_hash IS NOT NULL;
             CREATE TRIGGER IF NOT EXISTS situation_template_content_change
             AFTER UPDATE OF content ON memories WHEN OLD.content IS NOT NEW.content
             BEGIN
                 UPDATE turn_members SET template_hash=NULL
                 WHERE memory_id=OLD.id AND template_hash IS NOT NULL;
             END;
             CREATE TRIGGER IF NOT EXISTS situation_template_close
             AFTER UPDATE OF committed_at, voided_at ON turn_events
             WHEN NEW.committed_at IS NOT NULL OR NEW.voided_at IS NOT NULL
             BEGIN
                 UPDATE turn_members SET template_hash=NULL
                 WHERE occurrence_id=NEW.occurrence_id AND template_hash IS NOT NULL
                   AND (NEW.voided_at IS NOT NULL OR +outcome='unreported');
             END;",
        )?;

        // declarative_density column
        let mut has_declarative_density = false;
        let mut stmt5 = conn.prepare("PRAGMA table_info(memories)")?;
        let rows5 = stmt5.query_map([], |row| row.get::<_, String>(1))?;
        for name in rows5 {
            if name?.as_str() == "declarative_density" {
                has_declarative_density = true;
            }
        }
        if !has_declarative_density {
            conn.execute_batch(
                "ALTER TABLE memories ADD COLUMN declarative_density REAL DEFAULT NULL",
            )?;
        }

        // compaction_tier column
        let mut has_compaction_tier = false;
        let mut stmt4 = conn.prepare("PRAGMA table_info(memories)")?;
        let rows4 = stmt4.query_map([], |row| row.get::<_, String>(1))?;
        for name in rows4 {
            if name?.as_str() == "compaction_tier" {
                has_compaction_tier = true;
            }
        }
        if !has_compaction_tier {
            conn.execute_batch(
                "ALTER TABLE memories ADD COLUMN compaction_tier TEXT DEFAULT NULL",
            )?;
        }

        // description + description_generated_at columns
        let mut has_description = false;
        let mut has_description_generated_at = false;
        let mut stmt6 = conn.prepare("PRAGMA table_info(memories)")?;
        let rows6 = stmt6.query_map([], |row| row.get::<_, String>(1))?;
        for name in rows6 {
            match name?.as_str() {
                "description" => has_description = true,
                "description_generated_at" => has_description_generated_at = true,
                _ => {}
            }
        }
        if !has_description {
            conn.execute_batch("ALTER TABLE memories ADD COLUMN description TEXT DEFAULT NULL")?;
        }
        if !has_description_generated_at {
            conn.execute_batch(
                "ALTER TABLE memories ADD COLUMN description_generated_at TEXT DEFAULT NULL",
            )?;
        }

        // ── G1: bi-temporal validity ────────────────────────────────────
        //
        // `created_at`/`updated_at` are SYSTEM time — when we learned it. These
        // two are VALID time — when it was true in the world. Conflating them
        // is why `render.rs` dates a memory by when it was ingested rather than
        // when the thing happened.
        //
        // `valid_to` uses a far-future SENTINEL rather than NULL so every
        // predicate stays an indexable range comparison (`valid_from <= t AND
        // t < valid_to`) instead of degrading into `IS NULL OR ...`. Half-open
        // `[from, to)` so adjacent versions of a fact never both match.
        //
        // Invalidation writes `valid_to`; it never deletes. That is what makes
        // "what would we have answered on date X" answerable at all, and it is
        // the audit property no benchmark in the field measures.
        let mut has_valid_from = false;
        let mut has_valid_to = false;
        {
            let mut stmt = conn.prepare("PRAGMA table_info(memories)")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let name: String = row.get(1)?;
                match name.as_str() {
                    "valid_from" => has_valid_from = true,
                    "valid_to" => has_valid_to = true,
                    _ => {}
                }
            }
        }
        if !has_valid_from {
            // NO backfill UPDATE here, deliberately. A bulk `UPDATE memories`
            // during migration fires the FTS sync triggers, and on a database
            // migrating up from an older schema those triggers can reference
            // FTS columns that do not exist yet — the migration would fail on
            // exactly the legacy databases it exists to upgrade.
            //
            // Instead, `valid_from IS NULL` means "unrecorded", and every
            // validity predicate reads `COALESCE(valid_from, created_at)`. Rows
            // written before this migration therefore behave as if valid from
            // ingestion, which is the only defensible reading for data recorded
            // before the distinction existed — and it is a read-time
            // approximation we can state, not a write we have to trust.
            conn.execute_batch("ALTER TABLE memories ADD COLUMN valid_from TEXT DEFAULT NULL")?;
        }
        if !has_valid_to {
            conn.execute_batch(&format!(
                "ALTER TABLE memories ADD COLUMN valid_to TEXT NOT NULL DEFAULT '{VALID_TO_SENTINEL}'"
            ))?;
        }

        // co_retrieval_pairs table
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS co_retrieval_pairs (
                memory_id_a TEXT NOT NULL,
                memory_id_b TEXT NOT NULL,
                co_count    INTEGER NOT NULL DEFAULT 0,
                last_updated TEXT NOT NULL,
                PRIMARY KEY (memory_id_a, memory_id_b)
            );
            CREATE INDEX IF NOT EXISTS idx_co_retrieval_a
                ON co_retrieval_pairs(memory_id_a);
            CREATE INDEX IF NOT EXISTS idx_co_retrieval_b
                ON co_retrieval_pairs(memory_id_b);
            CREATE TABLE IF NOT EXISTS memory_sessions (
                memory_id TEXT NOT NULL,
                session_id TEXT NOT NULL,
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                PRIMARY KEY (memory_id, session_id),
                FOREIGN KEY (memory_id) REFERENCES memories(id) ON DELETE CASCADE
            ) WITHOUT ROWID;
            CREATE INDEX IF NOT EXISTS idx_memory_sessions_session
                ON memory_sessions(session_id);",
        )?;
        // Two memories saved in the same session count as retrieved together
        // once per session. That is worked out from `memory_sessions` when
        // read, and `co_retrieval_pairs` holds only retrieval events. Earlier
        // versions also stored a row for every pair in a session, which is
        // quadratic. Remove those once, so they are not counted twice.
        let derived = conn
            .prepare("SELECT sessions FROM co_retrieval_state LIMIT 0")
            .is_ok();
        if !derived {
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(
                "UPDATE co_retrieval_pairs SET co_count = co_count - (
                     SELECT count(*) FROM memory_sessions a JOIN memory_sessions b
                       ON b.session_id = a.session_id
                      AND b.memory_id = co_retrieval_pairs.memory_id_b
                     WHERE a.memory_id = co_retrieval_pairs.memory_id_a);
                 DELETE FROM co_retrieval_pairs WHERE co_count <= 0;
                 CREATE TABLE co_retrieval_state (sessions INTEGER NOT NULL);
                 INSERT INTO co_retrieval_state VALUES (1);",
            )?;
            tx.commit()?;
        }

        if conn
            .prepare("SELECT scope_rank FROM retrieval_events LIMIT 0")
            .is_err()
        {
            conn.execute_batch("ALTER TABLE retrieval_events ADD COLUMN scope_rank INTEGER")?;
        }

        // session_id column on retrieval_events
        let mut has_session_id = false;
        let mut stmt7 = conn.prepare("PRAGMA table_info(retrieval_events)")?;
        let rows7 = stmt7.query_map([], |row| row.get::<_, String>(1))?;
        for name in rows7 {
            if name?.as_str() == "session_id" {
                has_session_id = true;
            }
        }
        if !has_session_id {
            conn.execute_batch(
                "ALTER TABLE retrieval_events ADD COLUMN session_id TEXT DEFAULT NULL;
                 CREATE INDEX IF NOT EXISTS idx_retrieval_events_session
                     ON retrieval_events(session_id);",
            )?;
        }

        // content_hash column for write dedup
        let mut has_content_hash = false;
        let mut stmt8 = conn.prepare("PRAGMA table_info(memories)")?;
        let rows8 = stmt8.query_map([], |row| row.get::<_, String>(1))?;
        for name in rows8 {
            if name?.as_str() == "content_hash" {
                has_content_hash = true;
            }
        }
        if !has_content_hash {
            conn.execute_batch("ALTER TABLE memories ADD COLUMN content_hash TEXT DEFAULT NULL")?;
        }
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_memories_content_hash ON memories(content_hash)",
        )?;

        if conn
            .prepare("SELECT content_observed_at FROM memories LIMIT 0")
            .is_err()
        {
            conn.execute_batch("ALTER TABLE memories ADD COLUMN content_observed_at TEXT")?;
        }

        // Track only local edits to the scoped recognition projection. This
        // counter participates in rollback. data_version covers other writers.
        // The last CHANGE_LOG keys changed are kept by count, so a
        // conversation index can read only those rows. An update that keeps
        // the key logs it once. A delete empties the log, so no deleted key
        // stays in memory, and the next refresh reads every row.
        conn.execute_batch(&format!(
            "CREATE TEMP TABLE IF NOT EXISTS recognition_changes(
                n INTEGER NOT NULL, last_id TEXT, layout INTEGER NOT NULL DEFAULT 0);
             INSERT INTO recognition_changes(n) SELECT 0 WHERE NOT EXISTS (SELECT 1 FROM recognition_changes);
             CREATE TEMP TABLE IF NOT EXISTS memory_changes(n INTEGER PRIMARY KEY, key TEXT NOT NULL, old_key TEXT);
             CREATE TEMP TRIGGER IF NOT EXISTS scope_insert AFTER INSERT ON main.memories
               BEGIN UPDATE recognition_changes SET n=n+1, last_id=NEW.id;
                     INSERT INTO memory_changes(n, key) SELECT n, NEW.key FROM recognition_changes;
                     DELETE FROM memory_changes WHERE n <= (SELECT n FROM recognition_changes) - {CHANGE_LOG}; END;
             CREATE TEMP TRIGGER IF NOT EXISTS scope_delete AFTER DELETE ON main.memories
               BEGIN UPDATE recognition_changes SET n=n+1, last_id=NULL;
                     DELETE FROM memory_changes; END;
             CREATE TEMP TRIGGER IF NOT EXISTS scope_update
               AFTER UPDATE OF id,key,visibility,content,content_hash,created_at,content_observed_at,valid_from,valid_to ON main.memories
               BEGIN UPDATE recognition_changes SET n=n+1, last_id=CASE WHEN OLD.id=NEW.id THEN NEW.id END;
                     INSERT INTO memory_changes(n, key, old_key)
                       SELECT n, NEW.key, NULLIF(OLD.key, NEW.key) FROM recognition_changes;
                     DELETE FROM memory_changes WHERE n <= (SELECT n FROM recognition_changes) - {CHANGE_LOG}; END;"
        ))?;

        // Signed-provenance columns (PR #1): authenticated authoring brain and
        // Ed25519 signature over the memory's signed payload. NULL on legacy /
        // unsigned rows.
        let (mut has_source_brain_id, mut has_signature) = (false, false);
        let mut stmt_sig = conn.prepare("PRAGMA table_info(memories)")?;
        let rows_sig = stmt_sig.query_map([], |row| row.get::<_, String>(1))?;
        for name in rows_sig {
            match name?.as_str() {
                "source_brain_id" => has_source_brain_id = true,
                "signature" => has_signature = true,
                _ => {}
            }
        }
        if !has_source_brain_id {
            conn.execute_batch(
                "ALTER TABLE memories ADD COLUMN source_brain_id BLOB DEFAULT NULL",
            )?;
        }
        if !has_signature {
            conn.execute_batch("ALTER TABLE memories ADD COLUMN signature BLOB DEFAULT NULL")?;
        }
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_memories_source_brain_id ON memories(source_brain_id)",
        )?;

        // FTS5 migration: add description column to FTS virtual table.
        // FTS5 does not support ALTER TABLE, so we detect and drop+recreate.
        let fts_has_description = {
            let fts_sql: Option<String> = conn
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE name = 'memories_fts'",
                    [],
                    |row| row.get(0),
                )
                .ok();
            fts_sql
                .as_deref()
                .is_some_and(|sql| sql.contains("description"))
        };
        if !fts_has_description {
            Self::apply_fts_rebuild(conn, &Self::fts_rebuild_batch(fts_tokenizer))?;
        }

        // consolidation_edges table (for existing databases that don't have it)
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS consolidation_edges (
                source_key      TEXT NOT NULL,
                target_key      TEXT NOT NULL,
                consolidated_at TEXT NOT NULL DEFAULT (datetime('now')),
                PRIMARY KEY (source_key, target_key),
                FOREIGN KEY (source_key) REFERENCES memories(key) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_consolidation_target
                ON consolidation_edges(target_key);",
        )?;

        Ok(())
    }

    /// Migrate constellation_fingerprints and memory_spectrogram FK definitions
    /// from NO ACTION to ON DELETE CASCADE, matching the memory_annotations convention.
    ///
    /// SQLite cannot ALTER a FK in place, so this uses the 12-step table-rebuild:
    /// 1. Detect whether migration is needed (check FK SQL for CASCADE)
    /// 2. Clean orphaned child rows (idempotent — safe to run on already-cleaned DBs)
    /// 3. Rebuild each table with CASCADE FK definitions
    /// 4. Run PRAGMA foreign_key_check to verify integrity
    fn migrate_fk_cascade(conn: &Connection) -> anyhow::Result<()> {
        // Check if constellation_fingerprints already has CASCADE.
        // On a fresh DB created with init_schema (which now includes CASCADE),
        // the DDL will already contain "ON DELETE CASCADE" and we skip.
        let needs_fp_migration = {
            let sql: Option<String> = conn
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE type='table' AND name='constellation_fingerprints'",
                    [],
                    |row| row.get(0),
                )
                .ok();
            match sql {
                Some(ddl) => !ddl.to_lowercase().contains("on delete cascade"),
                None => false, // table doesn't exist yet — init_schema will create it with CASCADE
            }
        };

        let needs_spec_migration = {
            let sql: Option<String> = conn
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE type='table' AND name='memory_spectrogram'",
                    [],
                    |row| row.get(0),
                )
                .ok();
            match sql {
                Some(ddl) => !ddl.to_lowercase().contains("on delete cascade"),
                None => false,
            }
        };

        if !needs_fp_migration && !needs_spec_migration {
            return Ok(());
        }

        // Disable FK enforcement during the rebuild (required for table-rename).
        // This is safe: we clean orphans first, then rebuild, then verify.
        conn.execute_batch("PRAGMA foreign_keys = OFF")?;

        conn.execute_batch("BEGIN")?;

        // Run the table-rebuild inside a closure so any error triggers ROLLBACK.
        let rebuild_result: anyhow::Result<()> = (|| {
            if needs_fp_migration {
                // Step 1: Clean orphans (idempotent — no-op on already-clean DB)
                conn.execute_batch(
                    "DELETE FROM constellation_fingerprints
                     WHERE anchor_memory_id NOT IN (SELECT id FROM memories);
                     DELETE FROM constellation_fingerprints
                     WHERE target_memory_id NOT IN (SELECT id FROM memories);",
                )?;

                // Step 2: Create new table with CASCADE FKs
                conn.execute_batch(
                    "CREATE TABLE constellation_fingerprints_new (
                        id                TEXT PRIMARY KEY,
                        fingerprint_hash  TEXT NOT NULL,
                        anchor_memory_id  TEXT NOT NULL,
                        target_memory_id  TEXT NOT NULL,
                        wing              TEXT,
                        anchor_hall       TEXT,
                        target_hall       TEXT,
                        time_delta_bucket TEXT,
                        created_at        TEXT,
                        FOREIGN KEY (anchor_memory_id) REFERENCES memories(id) ON DELETE CASCADE,
                        FOREIGN KEY (target_memory_id) REFERENCES memories(id) ON DELETE CASCADE
                    )",
                )?;

                // Step 3: Copy surviving rows
                conn.execute_batch(
                    "INSERT INTO constellation_fingerprints_new
                     SELECT * FROM constellation_fingerprints",
                )?;

                // Step 4: Drop old, rename new
                conn.execute_batch(
                    "DROP TABLE constellation_fingerprints;
                     ALTER TABLE constellation_fingerprints_new RENAME TO constellation_fingerprints",
                )?;

                // optimize_writes installs the current indexes after migration.
            }

            if needs_spec_migration {
                // Step 1: Clean orphans
                conn.execute_batch(
                    "DELETE FROM memory_spectrogram
                     WHERE memory_id NOT IN (SELECT id FROM memories)",
                )?;

                // Step 2: Create new table with CASCADE FK
                conn.execute_batch(
                    "CREATE TABLE memory_spectrogram_new (
                        memory_id         TEXT PRIMARY KEY,
                        entity_density    REAL,
                        action_type       TEXT,
                        decision_polarity REAL,
                        causal_depth      REAL,
                        emotional_valence REAL,
                        temporal_specificity REAL,
                        novelty           REAL,
                        peak_dimensions   TEXT,
                        created_at        TEXT DEFAULT (datetime('now')),
                        FOREIGN KEY (memory_id) REFERENCES memories(id) ON DELETE CASCADE
                    )",
                )?;

                // Step 3: Copy surviving rows
                conn.execute_batch(
                    "INSERT INTO memory_spectrogram_new
                     SELECT * FROM memory_spectrogram",
                )?;

                // Step 4: Drop old, rename new
                conn.execute_batch(
                    "DROP TABLE memory_spectrogram;
                     ALTER TABLE memory_spectrogram_new RENAME TO memory_spectrogram",
                )?;

                // Step 5: Recreate indexes
                conn.execute_batch(
                    "CREATE INDEX IF NOT EXISTS idx_spectrogram_action ON memory_spectrogram(action_type)",
                )?;
            }

            // Step 6: Verify integrity — foreign_key_check should return no rows
            let fk_violations: i64 =
                conn.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                    row.get(0)
                })?;
            if fk_violations > 0 {
                return Err(anyhow::anyhow!(
                    "FK cascade migration: {fk_violations} FK violations remain after orphan cleanup"
                ));
            }

            Ok(())
        })();

        match rebuild_result {
            Ok(()) => conn.execute_batch("COMMIT")?,
            Err(e) => {
                // Explicit rollback on ANY error during the rebuild.
                let _ = conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }

        Ok(())
    }

    /// Audit all FK relationships in the schema for orphaned child rows.
    /// Returns a list of (relationship_description, orphan_count) pairs.
    /// This is used as the gate check for enabling PRAGMA foreign_keys=ON (PR 2).
    pub fn audit_fk_orphans(conn: &Connection) -> anyhow::Result<Vec<(String, i64)>> {
        let mut results = Vec::new();

        // constellation_fingerprints.anchor_memory_id → memories.id
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM constellation_fingerprints
             WHERE anchor_memory_id NOT IN (SELECT id FROM memories)",
            [],
            |row| row.get(0),
        )?;
        results.push((
            "constellation_fingerprints.anchor_memory_id → memories.id".into(),
            count,
        ));

        // constellation_fingerprints.target_memory_id → memories.id
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM constellation_fingerprints
             WHERE target_memory_id NOT IN (SELECT id FROM memories)",
            [],
            |row| row.get(0),
        )?;
        results.push((
            "constellation_fingerprints.target_memory_id → memories.id".into(),
            count,
        ));

        // memory_spectrogram.memory_id → memories.id
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM memory_spectrogram
             WHERE memory_id NOT IN (SELECT id FROM memories)",
            [],
            |row| row.get(0),
        )?;
        results.push(("memory_spectrogram.memory_id → memories.id".into(), count));

        // memory_annotations.memory_id → memories.id (already CASCADE, should be 0)
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM memory_annotations
             WHERE memory_id NOT IN (SELECT id FROM memories)",
            [],
            |row| row.get(0),
        )?;
        results.push(("memory_annotations.memory_id → memories.id".into(), count));

        // consolidation_edges.source_key → memories.key (already CASCADE, should be 0)
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM consolidation_edges
             WHERE source_key NOT IN (SELECT key FROM memories)",
            [],
            |row| row.get(0),
        )?;
        results.push((
            "consolidation_edges.source_key → memories.key".into(),
            count,
        ));

        // co_retrieval_pairs: no FK constraint, but check logical orphans
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM co_retrieval_pairs
             WHERE memory_id_a NOT IN (SELECT id FROM memories)
                OR memory_id_b NOT IN (SELECT id FROM memories)",
            [],
            |row| row.get(0),
        )?;
        results.push((
            "co_retrieval_pairs.memory_id_a/b → memories.id (no FK)".into(),
            count,
        ));

        Ok(results)
    }

    /// Crate-internal raw connection access (tests + the `federation_sync`
    /// storage-layer module). Not exposed outside the crate.
    pub(crate) fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap()
    }

    // ── G1: bi-temporal validity ────────────────────────────────────────
    //
    // The audit property: recall is a function of what the brain contained at
    // a chosen instant, not of what it contains now. Without this, an eval run
    // against a store that has since changed is unreproducible in principle —
    // you cannot even state what it was measuring.

    /// Snapshot currently valid documents at one clearance. Apply the scope
    /// before computing *any* corpus statistics, including length and IDF.
    pub fn document_index(
        &self,
        visibility: spectral_core::visibility::Visibility,
    ) -> anyhow::Result<crate::document::DocumentIndex> {
        let mut index = crate::document::DocumentIndex::empty(visibility);
        self.refresh_document_index(&mut index)?;
        Ok(index)
    }

    /// Store a derived profile only while its source still has the same
    /// key, bytes, wing, visibility, and (if used) description. Check and
    /// write in the same SQLite statement, even across brain handles.
    pub fn write_analyzed_spectrogram(
        &self,
        memory: &Memory,
        profile: &SpectrogramRow,
        uses_description: bool,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(memory.id == profile.memory_id, "profile source mismatch");
        self.save_profile(profile, Some(memory), uses_description)
    }

    fn save_profile(
        &self,
        row: &SpectrogramRow,
        source: Option<&Memory>,
        uses_description: bool,
    ) -> anyhow::Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let saved = conn
            .prepare_cached(
                "INSERT INTO memory_spectrogram
                 (memory_id, entity_density, action_type, decision_polarity,
                  causal_depth, emotional_valence, temporal_specificity, novelty,
                  peak_dimensions, created_at, uses_description)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, datetime('now'), ?10
             WHERE ?11 IS NULL OR EXISTS (
                 SELECT 1 FROM memories m WHERE m.id=?1 AND m.key=?11 AND m.content=?12
                     AND m.wing IS ?13 AND m.visibility=?14
                     AND (?10=0 OR m.description IS ?15)
             )
             ON CONFLICT(memory_id) DO UPDATE SET
                entity_density = excluded.entity_density,
                action_type = excluded.action_type,
                decision_polarity = excluded.decision_polarity,
                causal_depth = excluded.causal_depth,
                emotional_valence = excluded.emotional_valence,
                temporal_specificity = excluded.temporal_specificity,
                novelty = excluded.novelty,
                peak_dimensions = excluded.peak_dimensions,
                created_at = excluded.created_at,
                uses_description = excluded.uses_description",
            )?
            .execute(params![
                row.memory_id,
                row.entity_density,
                row.action_type,
                row.decision_polarity,
                row.causal_depth,
                row.emotional_valence,
                row.temporal_specificity,
                row.novelty,
                row.peak_dimensions,
                uses_description,
                source.map(|m| m.key.as_str()),
                source.map(|m| m.content.as_str()),
                source.and_then(|m| m.wing.as_deref()),
                source.map(|m| m.visibility.as_str()),
                source.and_then(|m| m.description.as_deref()),
            ])?;
        anyhow::ensure!(saved == 1, "spectrogram source changed during analysis");
        Ok(())
    }

    /// Resolve through the unique key index. Imported rows can carry an
    /// object id instead of the native key-derived id.
    pub fn memory_by_key(&self, key: &str) -> anyhow::Result<Option<Memory>> {
        let conn = self.read_conn();
        let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let sql = format!("SELECT {MEMORY_COLUMNS} FROM memories WHERE key = ?1");
        let mut stmt = conn.prepare_cached(&sql)?;
        Ok(stmt.query_row([key], memory_from_row).optional()?)
    }

    /// Mark a memory no longer true in the world as of `valid_to`.
    ///
    /// **Never deletes.** The row stays queryable through
    /// [`as_of`](Self::as_of), which is what makes "what would we have answered
    /// then" answerable. Returns false if the key does not exist.
    ///
    /// Idempotent in effect but not in value: re-invalidating overwrites the
    /// timestamp, so the caller owns the decision of which invalidation is
    /// authoritative.
    pub fn invalidate_at(&self, key: &str, valid_to: &str) -> anyhow::Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let n = conn.execute(
            "UPDATE memories SET valid_to = ?1, updated_at = datetime('now') WHERE key = ?2",
            params![valid_to, key],
        )?;
        Ok(n > 0)
    }

    /// Keys valid at `instant`, under the half-open convention
    /// `valid_from <= instant < valid_to`.
    ///
    /// Rows written before the G1 migration have `valid_from = created_at`
    /// (system time standing in for valid time) and the sentinel `valid_to`,
    /// so they are valid from ingestion onward — the only defensible reading
    /// of data recorded before the distinction existed.
    pub fn keys_as_of(&self, instant: &str) -> anyhow::Result<Vec<String>> {
        let conn = self.read_conn();
        let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let mut stmt = conn.prepare(
            "SELECT key FROM memories
             WHERE COALESCE(valid_from, created_at) <= ?1 AND ?1 < valid_to
             ORDER BY key",
        )?;
        let rows = stmt.query_map(params![instant], |r| r.get::<_, String>(0))?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// Set when a memory became true in the world.
    ///
    /// This is the sink for G2: `spectral::resolve_relative_dates` turns "I
    /// started yesterday" plus an anchor into a date deterministically, and
    /// that date is a valid-time, not a system-time. Without somewhere to put
    /// it the resolver had no consumer, which is why it shipped wired to
    /// nothing.
    pub fn set_valid_from(&self, key: &str, valid_from: &str) -> anyhow::Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let n = conn.execute(
            "UPDATE memories SET valid_from = ?1, updated_at = datetime('now') WHERE key = ?2",
            params![valid_from, key],
        )?;
        Ok(n > 0)
    }

    /// Validity window for one key, as `(valid_from, valid_to)`.
    pub fn validity_of(&self, key: &str) -> anyhow::Result<Option<(Option<String>, String)>> {
        let conn = self.read_conn();
        let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let mut stmt = conn.prepare("SELECT valid_from, valid_to FROM memories WHERE key = ?1")?;
        let mut rows = stmt.query(params![key])?;
        match rows.next()? {
            Some(row) => Ok(Some((row.get(0)?, row.get(1)?))),
            None => Ok(None),
        }
    }

    /// Physically erase logically-deleted content from the database file — the
    /// physical half of "verified forgetting" (deletion-guarantees claim D4).
    ///
    /// A hard delete ([`MemoryStore::delete_memory_by_key`]) makes content
    /// **logically** unreachable immediately, but SQLite retains the raw bytes
    /// in three places until compaction:
    /// 1. FTS5 segment b-trees — the `'delete'` command marks entries dead;
    ///    the term bytes stay in older segments until a merge (`'optimize'`).
    /// 2. The WAL file — old frames persist until a truncating checkpoint.
    /// 3. Free pages in the main file — reclaimed only by `VACUUM`.
    ///
    /// This runs all three, in that order. After it returns `Ok`, a byte-scan
    /// of the `.db`/`-wal` files must not find deleted content (enforced by
    /// `deletion_guarantees.rs`, claim D4). Blocking and O(db size); intended
    /// for explicit right-to-be-forgotten flows, not the hot path.
    ///
    /// Returns SQLite's busy error if another connection keeps the WAL in use
    /// past the busy timeout. Deleted content may then still be on disk.
    pub fn vacuum(&self) -> anyhow::Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        // Merge FTS5 segments so logically-deleted term entries are dropped
        // from the index b-trees before the file is rewritten.
        conn.execute_batch("INSERT INTO memories_fts(memories_fts) VALUES('optimize')")?;
        if Self::fusion_index_present(&conn) {
            conn.execute_batch(
                "INSERT INTO memories_fts_raw(memories_fts_raw) VALUES('optimize')",
            )?;
        }
        // The conversation change log, kept in memory, may name notes that
        // another connection deleted. The next refresh reads every row.
        conn.execute_batch("DELETE FROM temp.memory_changes")?;
        self.clear_kept_postings();
        rebuild(&conn)?;
        Ok(())
    }
}

/// Rewrite a database file without its free pages or old WAL frames.
/// `VACUUM` must run outside a transaction.
pub fn rebuild(conn: &Connection) -> rusqlite::Result<()> {
    // Drop old frames first. This also stops before the O(db size) rewrite
    // when a reader would keep the result stuck in the WAL.
    truncate_wal(conn)?;
    conn.execute_batch("VACUUM")?;
    // In WAL mode, VACUUM writes the rebuilt image through the WAL — the
    // main file keeps its pre-vacuum pages until a checkpoint moves the
    // new image in and truncates. Without this final checkpoint the
    // deleted bytes survive in the main file (caught by the D4 byte-scan).
    truncate_wal(conn)
}

/// SQLite reports a blocked checkpoint in the first column of its result row
/// and still returns success, so the row has to be read.
fn truncate_wal(conn: &Connection) -> rusqlite::Result<()> {
    let blocked: bool = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    if blocked {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
            Some("another connection is using the write-ahead log".into()),
        ));
    }
    Ok(())
}

/// Standard column list for memory queries.
/// G1: far-future sentinel for `memories.valid_to`.
///
/// A sentinel rather than NULL so every validity predicate stays an indexable
/// range comparison. `IS NULL OR valid_to > ?` cannot use an index;
/// `? < valid_to` can, and the sentinel makes the two forms equivalent.
///
/// Sorts correctly under BINARY collation against any RFC3339 timestamp this
/// century, which is the only ordering property the predicates rely on.
pub const VALID_TO_SENTINEL: &str = "9999-12-31T23:59:59.999Z";

const MEMORY_COLUMNS: &str = "id, key, content, wing, hall, signal_score, visibility, source, device_id, confidence, created_at, last_reinforced_at, episode_id, compaction_tier, declarative_density, description, description_generated_at, content_hash, source_brain_id, signature";

/// Read an optional 32-byte id blob at `idx`, tolerating a missing column
/// (queries with a narrower projection than [`MEMORY_COLUMNS`]).
fn opt_id32(row: &rusqlite::Row, idx: usize) -> Option<[u8; 32]> {
    let blob: Option<Vec<u8>> = row.get::<_, Option<Vec<u8>>>(idx).ok().flatten();
    blob.and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok())
}

/// Read an optional signature blob at `idx`, tolerating a missing column.
fn opt_blob(row: &rusqlite::Row, idx: usize) -> Option<Vec<u8>> {
    row.get::<_, Option<Vec<u8>>>(idx).ok().flatten()
}

/// Parse a Memory from a row with the standard column order.
/// Columns: id(0), key(1), content(2), wing(3), hall(4), signal_score(5),
/// visibility(6), source(7), device_id(8), confidence(9), created_at(10),
/// last_reinforced_at(11), episode_id(12), compaction_tier(13),
/// declarative_density(14), description(15), description_generated_at(16)
fn memory_from_row(row: &rusqlite::Row) -> rusqlite::Result<Memory> {
    let device_blob: Option<Vec<u8>> = row.get(8)?;
    let device_id = device_blob.and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok());
    Ok(Memory {
        id: row.get(0)?,
        key: row.get(1)?,
        content: row.get(2)?,
        wing: row.get(3)?,
        hall: row.get(4)?,
        signal_score: row.get(5)?,
        visibility: row.get::<_, String>(6).unwrap_or_else(|_| "private".into()),
        source: row.get(7)?,
        device_id,
        confidence: row.get::<_, f64>(9).unwrap_or(1.0),
        created_at: row.get(10).ok(),
        last_reinforced_at: row.get(11).ok(),
        episode_id: row.get(12).ok(),
        compaction_tier: row
            .get::<_, String>(13)
            .ok()
            .and_then(|s| crate::CompactionTier::parse(&s)),
        declarative_density: row.get(14).ok(),
        description: row.get(15).ok(),
        description_generated_at: row.get(16).ok(),
        content_hash: row.get(17).ok(),
        source_brain_id: opt_id32(row, 18),
        signature: opt_blob(row, 19),
    })
}

fn document_row<'a>(key: &'a str, text: &'a str) -> (&'a str, &'a str, &'a str) {
    let (title, body) = text.split_once('\n').unwrap_or(("", text));
    (key, title, body)
}

fn memory_hit_from_row(row: &rusqlite::Row, hits: usize) -> rusqlite::Result<MemoryHit> {
    let device_blob: Option<Vec<u8>> = row.get(8)?;
    let device_id = device_blob.and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok());
    Ok(MemoryHit {
        id: row.get(0)?,
        key: row.get(1)?,
        content: row.get(2)?,
        wing: row.get(3)?,
        hall: row.get(4)?,
        signal_score: row.get(5)?,
        visibility: row.get::<_, String>(6).unwrap_or_else(|_| "private".into()),
        hits,
        source: row.get(7)?,
        device_id,
        confidence: row.get::<_, f64>(9).unwrap_or(1.0),
        created_at: row.get(10).ok(),
        last_reinforced_at: row.get(11).ok(),
        episode_id: row.get(12).ok(),
        declarative_density: row.get(14).ok(),
        description: row.get(15).ok(),
        source_brain_id: opt_id32(row, 18),
        signature: opt_blob(row, 19),
    })
}

/// Admit only labels this audience may see. A `Private` audience admits every
/// label, so it needs no predicate. Use this inside the query, before `LIMIT`.
/// Filtering afterwards lets rows the caller may not see use up the results.
fn visible_clause(visibility: spectral_core::visibility::Visibility) -> String {
    match visibility_rank(visibility) {
        0 => String::new(),
        rank => format!(" AND {VIS_RANK_SQL} >= {rank}"),
    }
}

/// The same words as phrases for each full-text index.
struct WordQuery {
    stemmed: Vec<String>,
    raw: Vec<String>,
}

impl WordQuery {
    /// See [`MAX_FTS_TERMS`]: this is the single chokepoint that caps them.
    fn new(words: &[String], fusion: bool) -> Self {
        let words = words.iter().take(MAX_FTS_TERMS).filter(|w| !w.is_empty());
        let mut query = Self {
            stemmed: Vec::new(),
            raw: Vec::new(),
        };
        for word in words {
            query.stemmed.push(stemmed_match_term(word));
            if fusion {
                query.raw.extend(raw_match_terms(word));
            }
        }
        query
    }
}

/// A MATCH expression for notes that hold any of the phrases.
fn any_phrase(phrases: &[String]) -> String {
    phrases.join(" OR ")
}

/// How deep to read each index when two rankings are fused. A deeper list
/// lets fusion promote a winner of one channel that sits just past
/// `max_results` in the other.
fn fusion_depth(max_results: usize) -> usize {
    max_results.saturating_mul(2).max(50)
}

/// Fuse two rankings of memory IDs by rank and keep the best `max_results`.
fn fuse_rankings(porter: &[String], raw: &[String], max_results: usize) -> Vec<String> {
    // RRF (Cormack 2009), k=60. Rank-based → no normalization across the
    // two BM25 scales. Deterministic tie-break by id.
    const RRF_K: f64 = 60.0;
    let mut score: std::collections::HashMap<&str, f64> = std::collections::HashMap::new();
    for list in [porter, raw] {
        for (rank, id) in list.iter().enumerate() {
            *score.entry(id).or_insert(0.0) += 1.0 / (RRF_K + (rank + 1) as f64);
        }
    }
    let mut fused: Vec<(&str, f64)> = score.into_iter().collect();
    fused.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.0.cmp(b.0))
    });
    fused.truncate(max_results);
    fused.into_iter().map(|(id, _)| id.to_owned()).collect()
}

/// Rank by words with BM25, over everything or within one wing. Notes already
/// merged into a summary are left out. `restricted` is an index of only the
/// notes a reader may see. [`encounter::recall`] mostly gives the same answer
/// from memory and does not ask here.
fn word_search(
    conn: &Connection,
    fusion: bool,
    words: &WordQuery,
    max_results: usize,
    visibility: spectral_core::visibility::Visibility,
    wing: Option<&str>,
    restricted: Option<&Connection>,
) -> anyhow::Result<Vec<MemoryHit>> {
    if words.stemmed.is_empty() {
        return Ok(Vec::new());
    }
    // The unary + keeps the full-text index driving the query. The wing's own
    // index would probe it once for every note in the wing.
    let mut scope = String::new();
    if restricted.is_none() {
        scope.push_str(" AND m.key NOT IN (SELECT source_key FROM consolidation_edges)");
        scope.push_str(&visible_clause(visibility));
    }
    if wing.is_some() {
        scope.push_str(" AND +m.wing=?3");
    }
    let search = |table: &str, weights: &str, columns: &str| {
        // `, m.id` is a total order on top of bm25: without it the row
        // that survives `LIMIT` among equally-scored documents is
        // whatever SQLite's plan happens to emit first. `id` is
        // `key_to_id(key)` — a fixed-width hash of the memory key, so
        // the order reproduces across independently-built brains, and
        // it is the same key the fusion path already tiebreaks on.
        format!(
            "SELECT {columns}
             FROM {table} f
             JOIN memories m ON m.rowid = f.rowid
             WHERE {table} MATCH ?1
               {scope}
             ORDER BY bm25({table}{weights}), m.id LIMIT ?2"
        )
    };
    let columns = format!("m.{}", MEMORY_COLUMNS.replace(", ", ", m."));
    const WEIGHTS: &str = ", 1.0, 1.0, 0.5";

    if !fusion && restricted.is_none() {
        let mut stmt = conn.prepare_cached(&search("memories_fts", WEIGHTS, &columns))?;
        let (text, limit) = (any_phrase(&words.stemmed), max_results as i64);
        let mut bound: Vec<&dyn rusqlite::ToSql> = vec![&text, &limit];
        bound.extend(wing.iter().map(|w| w as &dyn rusqlite::ToSql));
        let rows = stmt.query_map(bound.as_slice(), |row| memory_hit_from_row(row, 0))?;
        return Ok(rows.collect::<rusqlite::Result<_>>()?);
    }

    // ── Stemmed + unstemmed RRF fusion ──
    let depth = match fusion {
        true => fusion_depth(max_results),
        false => max_results,
    };
    let depth = i64::try_from(depth).unwrap_or(i64::MAX);
    // Each channel's RESULT POSITION is the RRF input, so an
    // untiebroken channel ORDER BY perturbs the fused score for every
    // tied document — the `.then(a.0.cmp(&b.0))` below only breaks
    // ties in the fused score, one layer too late. Same `m.id` key.
    let ranked_ids =
        |table: &str, weights: &str, phrases: &[String]| -> anyhow::Result<Vec<String>> {
            let mut stmt = restricted
                .unwrap_or(conn)
                .prepare_cached(&search(table, weights, "m.id"))?;
            let text = any_phrase(phrases);
            let mut bound: Vec<&dyn rusqlite::ToSql> = vec![&text, &depth];
            bound.extend(wing.iter().map(|w| w as &dyn rusqlite::ToSql));
            let rows = stmt.query_map(bound.as_slice(), |r| r.get::<_, String>(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        };
    let porter = ranked_ids("memories_fts", WEIGHTS, &words.stemmed)?;
    if !fusion {
        return encounter::recall::fetch_ids(conn, &porter);
    }
    let raw = ranked_ids("memories_fts_raw", "", &words.raw)?;
    encounter::recall::fetch_ids(conn, &fuse_rankings(&porter, &raw, max_results))
}

/// Memories retrieved with `?1`, one row per stored pair and one per shared
/// session, unless the last rebuild left sessions out.
fn co_retrieval_neighbors(sessions: bool) -> &'static str {
    if sessions {
        "SELECT memory_id_b AS rid, co_count AS n FROM co_retrieval_pairs WHERE memory_id_a = ?1
         UNION ALL
         SELECT memory_id_a, co_count FROM co_retrieval_pairs WHERE memory_id_b = ?1
         UNION ALL
         SELECT b.memory_id, 1 FROM memory_sessions a JOIN memory_sessions b
           ON b.session_id = a.session_id AND b.memory_id <> a.memory_id
         WHERE a.memory_id = ?1 AND (SELECT sessions FROM co_retrieval_state)"
    } else {
        "SELECT memory_id_b AS rid, co_count AS n FROM co_retrieval_pairs WHERE memory_id_a = ?1
         UNION ALL
         SELECT memory_id_a, co_count FROM co_retrieval_pairs WHERE memory_id_b = ?1"
    }
}

/// Record that a memory was saved in a session. Returns how many memories it
/// now shares the session with, or 0 if it was already recorded.
fn join_session(conn: &Connection, memory_id: &str, session_id: &str) -> anyhow::Result<usize> {
    let inserted = conn
        .prepare_cached(
            "INSERT OR IGNORE INTO memory_sessions (memory_id, session_id) VALUES (?1, ?2)",
        )?
        .execute(params![memory_id, session_id])?;
    if inserted == 0 {
        return Ok(0);
    }
    let peers: i64 = conn
        .prepare_cached("SELECT count(*) - 1 FROM memory_sessions WHERE session_id = ?1")?
        .query_row(params![session_id], |row| row.get(0))?;
    Ok(peers as usize)
}

/// The widest visibility saved into episode `e`, as a rank. Episodes from
/// before the column was added take it from their members.
const EPISODE_AUDIENCE: &str = "COALESCE(e.audience,
    (SELECT MAX(CASE visibility WHEN 'team' THEN 1 WHEN 'org' THEN 2 WHEN 'public' THEN 3 ELSE 0 END)
       FROM memories WHERE episode_id = e.id), 0)";

/// [`MemoryStore::join_episode`] in one statement, so concurrent saves into
/// one episode all count. A save that fewer readers may see than an earlier
/// one leaves the end of the episode where it is.
fn join_episode(conn: &Connection, join: &EpisodeJoin) -> anyhow::Result<()> {
    conn.prepare_cached(&format!(
        "INSERT INTO episodes AS e (id, started_at, ended_at, memory_count, wing, summary_preview,
                               created_at, updated_at, audience)
         VALUES (?1, ?2, ?2, 1, ?3, ?4, datetime('now'), datetime('now'), ?6)
         ON CONFLICT(id) DO UPDATE SET
            ended_at = CASE WHEN ?6 >= {EPISODE_AUDIENCE} THEN excluded.ended_at ELSE e.ended_at END,
            wing = CASE WHEN ?6 > {EPISODE_AUDIENCE} THEN excluded.wing ELSE e.wing END,
            audience = MAX(?6, {EPISODE_AUDIENCE}),
            memory_count = e.memory_count + 1,
            summary_preview = CASE
                WHEN ?5 > 0.5 AND e.summary_preview IS NOT NULL
                 AND (length(CAST(e.summary_preview AS BLOB)) < 10 OR ?5 > 0.8)
                THEN excluded.summary_preview ELSE e.summary_preview END,
            updated_at = datetime('now')"
    ))?
    .execute(params![
        join.id,
        join.at,
        join.wing,
        join.preview,
        join.signal_score,
        visibility_rank(join.visibility)
    ])?;
    Ok(())
}

/// What one save writes besides the memory row and its links.
#[derive(Debug, Clone, Copy)]
pub struct SaveExtras<'a> {
    pub episode: &'a EpisodeJoin,
    pub declarative_density: f64,
    pub session_id: Option<&'a str>,
}

/// The stored fields that a memory's signature covers.
#[derive(Debug, Clone, Copy)]
pub struct StoredVersion<'a> {
    pub key: &'a str,
    pub content_hash: &'a str,
    pub created_at: &'a str,
    pub visibility: &'a str,
}

impl SqliteStore {
    /// Save a memory with its links, episode, session, declarative density
    /// and signature in one transaction. Either all of it is saved or none.
    ///
    /// `sign` returns the brain ID and signature for the stored version. As
    /// before, it runs on every save of a row stored under `memory.id`. A row
    /// imported under another ID keeps its author's signature, though it
    /// takes this save's density and session. A write that would expose
    /// content or metadata beyond the supplied visibility is rejected.
    pub fn write_remembered(
        &self,
        memory: &Memory,
        fingerprints: &[Fingerprint],
        extras: SaveExtras<'_>,
        sign: impl FnOnce(StoredVersion<'_>) -> ([u8; 32], Vec<u8>),
    ) -> anyhow::Result<WriteOutcome> {
        let mut conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let outcome = write_with_episode(&tx, memory, fingerprints, Some(extras.episode))?;
        // An imported row keeps its own ID, so find the row by key.
        type Stored = (String, Option<String>, Option<String>, String);
        let (id, hash, created_at, visibility): Stored = tx
            .prepare_cached(
                "SELECT id, content_hash, created_at, visibility FROM memories WHERE key = ?1",
            )?
            .query_row(params![memory.key], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
        if let Some(session) = extras.session_id.filter(|s| !s.is_empty()) {
            join_session(&tx, &id, session)?;
        }
        tx.prepare_cached("UPDATE memories SET declarative_density = ?1 WHERE id = ?2")?
            .execute(params![extras.declarative_density, id])?;
        let own = id == memory.id;
        if let (true, Some(content_hash), Some(created_at)) = (own, hash, created_at) {
            let (brain, signature) = sign(StoredVersion {
                key: &memory.key,
                content_hash: &content_hash,
                created_at: &created_at,
                visibility: &visibility,
            });
            tx.prepare_cached(
                "UPDATE memories SET source_brain_id = ?1, signature = ?2 WHERE id = ?3",
            )?
            .execute(params![&brain[..], signature, id])?;
        }
        tx.commit()?;
        Ok(outcome)
    }
}

/// The per-memory transactional write body shared by [`MemoryStore::write`]
/// (its own transaction) and the batched override (one transaction per
/// batch).
fn write_memory_in_tx(
    tx: &rusqlite::Transaction<'_>,
    memory: &Memory,
    fingerprints: &[Fingerprint],
) -> anyhow::Result<WriteOutcome> {
    write_with_episode(tx, memory, fingerprints, None)
}

fn write_with_episode(
    tx: &rusqlite::Transaction<'_>,
    memory: &Memory,
    fingerprints: &[Fingerprint],
    episode: Option<&EpisodeJoin>,
) -> anyhow::Result<WriteOutcome> {
    // Compute content hash of incoming content.
    let incoming_hash = blake3::hash(memory.content.as_bytes()).to_hex().to_string();

    // Only read the previous document for legacy rows without a hash.
    // An imported row's ID may differ from the ID derived from its key.
    let existing = tx
        .prepare_cached(
            "SELECT id, content_hash, CASE WHEN content_hash IS NULL THEN content END, visibility
             FROM memories WHERE key = ?1",
        )?
        .query_row(params![memory.key], |row| {
            let hash = row.get::<_, Option<String>>(1)?;
            let backfill = hash.is_none();
            let revision = match hash {
                Some(h) => h,
                None => blake3::hash(row.get_ref(2)?.as_str()?.as_bytes())
                    .to_hex()
                    .to_string(),
            };
            let audience = spectral_core::visibility::Visibility::from_content_label(
                row.get_ref(3)?.as_str()?,
            );
            Ok((row.get::<_, String>(0)?, revision, backfill, audience))
        })
        .optional()?;

    // The retained audience on an edit can be narrower than the supplied
    // label. A byte-identical retry doesn't join a new episode at all.
    // Do this before the write so legacy rows still see the prior members.
    if let Some(join) = episode {
        match &existing {
            Some((_, revision, _, _)) if revision == &incoming_hash => {}
            Some((_, _, _, stored)) if *stored != join.visibility => {
                join_episode(
                    tx,
                    &EpisodeJoin {
                        visibility: *stored,
                        ..join.clone()
                    },
                )?;
            }
            _ => join_episode(tx, join)?,
        }
    }
    let outcome = match existing {
        None => {
            // Include the episode in the insert so the row and episode
            // index need no immediate update. Preserve the DB creation-time
            // default when an explicit timestamp was not supplied.
            let sql = if memory.created_at.is_some() {
                "INSERT INTO memories (id, key, content, wing, hall, signal_score, visibility,
                    source, device_id, confidence, content_hash, source_brain_id, signature,
                    episode_id, record_instance, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, randomblob(16), ?15)"
            } else {
                "INSERT INTO memories (id, key, content, wing, hall, signal_score, visibility,
                    source, device_id, confidence, content_hash, source_brain_id, signature,
                    episode_id, record_instance, content_observed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, randomblob(16), ?15)"
            };
            let observed_at = memory
                .created_at
                .is_none()
                .then(|| chrono::Utc::now().to_rfc3339());
            tx.prepare_cached(sql)?.execute(params![
                memory.id,
                memory.key,
                memory.content,
                memory.wing,
                memory.hall,
                memory.signal_score,
                memory.visibility,
                memory.source,
                memory.device_id.as_ref().map(|b| b.as_slice()),
                memory.confidence,
                incoming_hash,
                memory.source_brain_id.as_ref().map(|b| b.as_slice()),
                memory.signature.as_deref(),
                memory.episode_id,
                memory.created_at.as_ref().or(observed_at.as_ref()),
            ])?;
            // Set compaction_tier if provided
            if let Some(tier) = memory.compaction_tier {
                tx.execute(
                    "UPDATE memories SET compaction_tier = ?1 WHERE id = ?2",
                    params![tier.as_str(), memory.id],
                )?;
            }
            // Set declarative_density if provided
            if let Some(dd) = memory.declarative_density {
                tx.execute(
                    "UPDATE memories SET declarative_density = ?1 WHERE id = ?2",
                    params![dd, memory.id],
                )?;
            }

            WriteOutcome::Inserted
        }
        Some((mem_id, revision, backfill, audience)) => {
            // Existing keys keep their audience. Check inside the write
            // transaction before either a revision or a byte-identical
            // retry, which can still attach session and episode metadata.
            let incoming =
                spectral_core::visibility::Visibility::from_content_label(&memory.visibility);
            anyhow::ensure!(
                incoming.allows(audience),
                "memory key has wider visibility than this write permits"
            );
            if revision == incoming_hash {
                if backfill {
                    tx.execute(
                        "UPDATE memories SET content_hash = ?1 WHERE key = ?2 AND content_hash IS NULL",
                        params![incoming_hash, memory.key],
                    )?;
                }
                WriteOutcome::NoOp
            } else {
                // Row creation still anchors the signed identity. Encounter
                // chronology instead follows this revision's time and episode.
                tx.execute(
                    "UPDATE memories SET content = ?1, content_hash = ?2, updated_at = datetime('now'),
                         content_observed_at = ?4, episode_id = ?5, declarative_density = ?6,
                         description = NULL, description_generated_at = NULL WHERE key = ?3",
                    params![memory.content, incoming_hash, memory.key,
                        memory.created_at.clone().unwrap_or_else(|| chrono::Utc::now().to_rfc3339()),
                        memory.episode_id, memory.declarative_density],
                )?;

                tx.prepare_cached(
                    "DELETE FROM constellation_fingerprints WHERE anchor_memory_id = ?1 OR target_memory_id = ?1",
                )?.execute(params![mem_id])?;
                WriteOutcome::ContentUpdated
            }
        }
    };

    if outcome != WriteOutcome::NoOp && !fingerprints.is_empty() {
        let mut insert = tx.prepare_cached(
            "INSERT OR IGNORE INTO constellation_fingerprints
             (id, fingerprint_hash, anchor_memory_id, target_memory_id,
              wing, anchor_hall, target_hall, time_delta_bucket, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, datetime('now'))",
        )?;
        for fp in fingerprints {
            insert.execute(params![
                fp.id,
                fp.hash,
                fp.anchor_memory_id,
                fp.target_memory_id,
                fp.wing,
                fp.anchor_hall,
                fp.target_hall,
                fp.time_delta_bucket,
            ])?;
        }
    }
    Ok(outcome)
}

impl SqliteStore {
    fn write_one(
        &self,
        memory: &Memory,
        fingerprints: &[Fingerprint],
    ) -> anyhow::Result<WriteOutcome> {
        let mut conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let outcome = write_memory_in_tx(&tx, memory, fingerprints)?;
        tx.commit()?;
        Ok(outcome)
    }
}

/// Owned delivery write suitable for the synchronous or deferred ledger.
pub type DeliveryWrite = Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'static>>;

impl SqliteStore {
    /// Keep the owner's event intact. Scope applies when publishing a
    /// shared pair, as it does when reinforcing one shared note.
    pub fn log_scoped_retrieval(
        &self,
        event: &RetrievalEvent,
        reader: spectral_core::visibility::Visibility,
    ) -> DeliveryWrite {
        let query_hash = event.query_hash.clone();
        let timestamp = event.timestamp.clone();
        let memory_ids_json = event.memory_ids_json.clone();
        let method = event.method.clone();
        let wing = event.wing.clone();
        let question_type = event.question_type.clone();
        let session_id = event.session_id.clone();
        let conn = self.conn.clone();

        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            conn.execute(
                "INSERT INTO retrieval_events \
                    (query_hash, timestamp, memory_ids_json, method, wing, question_type, session_id, scope_rank) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    query_hash,
                    timestamp,
                    memory_ids_json,
                    method,
                    wing,
                    question_type,
                    session_id, visibility_rank(reader)
                ],
            )?;
            Ok(())
        })
    }

    /// Persist the optional observation fingerprint in the very same transaction
    /// as delivery. Plain turns carry no fingerprint. The current source
    /// versions are captured when this method is called, even if the
    /// returned future is polled later.
    pub fn record_linked_delivery(
        &self,
        delivery: &crate::TurnDelivery,
        situation: Option<encounter::SituationKey>,
    ) -> DeliveryWrite {
        let captured = delivery::Versions::capture(self, delivery);
        self.write_delivery(delivery, situation, delivery::Guard::Captured(captured))
    }

    /// Guard all the evidence used to select this delivery. Synchronous
    /// writes compare the revision inside BEGIN IMMEDIATE. For deferred
    /// writes, capture individual sources before checking the revision so
    /// no intervening edit can fall between the two checks.
    pub fn record_checked_delivery(
        &self,
        delivery: &crate::TurnDelivery,
        situation: Option<encounter::SituationKey>,
        revision: encounter::EvidenceRevision,
        deferred: bool,
    ) -> anyhow::Result<DeliveryWrite> {
        anyhow::ensure!(
            revision.belongs_to(self),
            "evidence belongs to a different brain"
        );
        let guard = if deferred {
            let versions = delivery::Versions::capture(self, delivery)?;
            revision.verify(self)?;
            delivery::Guard::Captured(Ok(versions))
        } else {
            delivery::Guard::Immediate(revision)
        };
        Ok(self.write_delivery(delivery, situation, guard))
    }

    fn write_delivery(
        &self,
        delivery: &crate::TurnDelivery,
        situation: Option<encounter::SituationKey>,
        guard: delivery::Guard,
    ) -> DeliveryWrite {
        let d = delivery.clone();
        let conn = self.conn.clone();
        Box::pin(async move {
            let mut conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            guard.verify(&tx)?;
            // INSERT OR IGNORE: re-recording the same occurrence is a no-op
            // rather than an error, so a retrying caller cannot duplicate a
            // delivery or reset already-committed outcomes.
            let created = tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO turn_events \
                    (occurrence_id, delivery_digest, query_hash, session_id, policy, delivered_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?
                .execute(params![
                    d.occurrence_id,
                    d.delivery_digest,
                    d.query_hash,
                    d.session_id,
                    d.policy,
                    d.delivered_at
                ])?;
            // A replay cannot attach a new situation or new members to
            // a previously recorded occurrence, even after a deletion.
            if created == 0 {
                return Ok(());
            }
            guard.insert(&tx, &d, situation.as_ref())?;
            tx.commit()?;
            Ok(())
        })
    }
}

impl MemoryStore for SqliteStore {
    fn set_wing<'a>(
        &'a self,
        key: &'a str,
        wing: &'a str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<bool>> + Send + 'a>> {
        Box::pin(async move {
            let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let n = conn.execute(
                "UPDATE memories SET wing = ?1 WHERE key = ?2",
                rusqlite::params![wing, key],
            )?;
            Ok(n > 0)
        })
    }

    fn set_hall<'a>(
        &'a self,
        id: &'a str,
        hall: &'a str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<bool>> + Send + 'a>> {
        Box::pin(async move {
            let mut conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let tx = conn.transaction()?;
            let n = tx.execute(
                "UPDATE memories SET hall = ?1 WHERE id = ?2",
                rusqlite::params![hall, id],
            )?;
            if n == 0 {
                return Ok(false);
            }
            // Re-hash every fingerprint this memory participates in. The hash
            // is `sha256(anchor_hall|target_hall|wing|bucket)`; only the halls
            // change, wing and bucket are read back from the row.
            let rows: Vec<(String, String, String, String, String)> = {
                let mut stmt = tx.prepare(
                    "SELECT id, anchor_memory_id, anchor_hall, target_hall, wing || '|' || time_delta_bucket
                     FROM constellation_fingerprints
                     WHERE anchor_memory_id = ?1 OR target_memory_id = ?1",
                )?;
                let out = stmt
                    .query_map(rusqlite::params![id], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                out
            };
            for (fp_id, anchor_id, anchor_hall, target_hall, wing_bucket) in rows {
                let (wing, bucket_s) = wing_bucket
                    .rsplit_once('|')
                    .unwrap_or((wing_bucket.as_str(), "unknown"));
                let bucket =
                    crate::TimeBucket::parse(bucket_s).unwrap_or(crate::TimeBucket::Unknown);
                let (new_anchor, new_target) = if anchor_id == id {
                    (hall.to_string(), target_hall)
                } else {
                    (anchor_hall, hall.to_string())
                };
                let new_hash = crate::fingerprint::make_fingerprint_hash(
                    &new_anchor,
                    &new_target,
                    wing,
                    bucket,
                );
                tx.execute(
                    "UPDATE constellation_fingerprints
                     SET anchor_hall = ?1, target_hall = ?2, fingerprint_hash = ?3 WHERE id = ?4",
                    rusqlite::params![new_anchor, new_target, new_hash, fp_id],
                )?;
            }
            tx.commit()?;
            Ok(true)
        })
    }

    /// Uses `idx_memories_wing_recency` where the planner picks it up; a plain
    /// `MAX` over a few hundred thousand rows is sub-millisecond regardless.
    fn latest_created_at(
        &self,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Option<String>>> + Send + '_>> {
        Box::pin(async move {
            let conn = self.conn.lock().unwrap();
            let latest: Option<String> = conn
                .query_row("SELECT MAX(created_at) FROM memories", [], |r| r.get(0))
                .optional()?
                .flatten();
            Ok(latest)
        })
    }

    fn write(
        &self,
        memory: &Memory,
        fingerprints: &[Fingerprint],
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<WriteOutcome>> + Send + '_>> {
        let memory = memory.clone();
        let fingerprints = fingerprints.to_vec();
        Box::pin(async move { self.write_one(&memory, &fingerprints) })
    }

    fn write_borrowed<'a>(
        &'a self,
        memory: &'a Memory,
        fingerprints: &'a [Fingerprint],
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<WriteOutcome>> + Send + 'a>> {
        Box::pin(async move { self.write_one(memory, fingerprints) })
    }

    fn write_batch<'a>(
        &'a self,
        items: &'a [(Memory, Vec<Fingerprint>)],
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<WriteOutcome>>> + Send + 'a>> {
        let conn = self.conn.clone();
        Box::pin(async move {
            let mut conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            // ONE transaction for the whole batch — the R7 trade, explicit at
            // the call site: a crash loses the batch, not one event. Probes
            // inside the transaction see earlier writes of the same batch, so
            // intra-batch duplicate keys behave exactly as sequential writes.
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let mut outcomes = Vec::with_capacity(items.len());
            for (memory, fingerprints) in items {
                outcomes.push(write_memory_in_tx(&tx, memory, fingerprints)?);
            }
            tx.commit()?;
            Ok(outcomes)
        })
    }

    fn list_wing_memories(
        &self,
        wing: &str,
        min_signal: f64,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<Memory>>> + Send + '_>> {
        let wing = wing.to_string();
        let conn = self.read_conn();

        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let sql = format!(
                "SELECT {MEMORY_COLUMNS} FROM memories WHERE wing = ?1 AND signal_score >= ?2
                 ORDER BY signal_score DESC, id"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![wing, min_signal], memory_from_row)?;
            let mut memories = Vec::new();
            for row in rows {
                memories.push(row?);
            }
            Ok(memories)
        })
    }

    fn list_wing_memories_capped(
        &self,
        wing: &str,
        min_signal: f64,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<Memory>>> + Send + '_>> {
        let wing = wing.to_string();
        let conn = self.read_conn();

        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            // Most-recent-first, NOT highest-signal-first. These edges encode
            // temporal locality (`time_delta_bucket` is part of the
            // fingerprint hash), and a signal-ordered cap was measured to
            // systematically retain the oldest peers, which changed what
            // `fingerprint_search` returned. `id` tiebreaks so a capped read
            // is deterministic when timestamps collide (bulk ingest writes
            // many rows within the same second).
            let sql = format!(
                "SELECT {MEMORY_COLUMNS} FROM memories WHERE wing = ?1 AND signal_score >= ?2
                 ORDER BY datetime(created_at) DESC, id DESC LIMIT ?3"
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            let rows = stmt.query_map(params![wing, min_signal, limit as i64], memory_from_row)?;
            let mut memories = Vec::new();
            for row in rows {
                memories.push(row?);
            }
            Ok(memories)
        })
    }

    fn fingerprint_peers(
        &self,
        wing: &str,
        min_signal: f64,
        limit: Option<usize>,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<FingerprintPeer>>> + Send + '_>> {
        let wing = wing.to_owned();
        let conn = self.read_conn();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            // Match list_wing_memories[_capped], including the differing
            // tiebreaks, without materializing documents or signature blobs.
            let sql = if limit.is_some() {
                "SELECT id, hall, created_at FROM memories WHERE wing=?1 AND signal_score>=?2
                 ORDER BY datetime(created_at) DESC, id DESC LIMIT ?3"
            } else {
                "SELECT id, hall, created_at FROM memories WHERE wing=?1 AND signal_score>=?2
                 ORDER BY signal_score DESC, id LIMIT ?3"
            };
            let mut stmt = conn.prepare_cached(sql)?;
            let rows = stmt.query_map(
                params![wing, min_signal, limit.map_or(-1, |n| n as i64)],
                |r| {
                    Ok(FingerprintPeer {
                        id: r.get(0)?,
                        hall: r.get(1)?,
                        created_at: r.get(2).ok(),
                    })
                },
            )?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    fn list_memories_by_signal(
        &self,
        min_signal: f64,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<Memory>>> + Send + '_>> {
        let conn = self.read_conn();

        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let sql = format!(
                "SELECT {MEMORY_COLUMNS} FROM memories WHERE signal_score >= ?1 \
                 ORDER BY signal_score DESC, id LIMIT ?2"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![min_signal, limit as i64], memory_from_row)?;
            let mut memories = Vec::new();
            for row in rows {
                memories.push(row?);
            }
            Ok(memories)
        })
    }

    fn fingerprint_search_scoped(
        &self,
        wing: &str,
        hall: &str,
        hashes: &[String],
        max_results: usize,
        visibility: spectral_core::visibility::Visibility,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<MemoryHit>>> + Send + '_>> {
        let wing = wing.to_owned();
        let hall = hall.to_owned();
        let hashes = hashes.to_vec();
        Box::pin(async move {
            self.visible_reader(visibility)
                .fingerprints(&wing, &hall, &hashes, max_results)
        })
    }

    fn wing_search_scoped(
        &self,
        wing: &str,
        query_words: &[String],
        max_results: usize,
        visibility: spectral_core::visibility::Visibility,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<MemoryHit>>> + Send + '_>> {
        let wing = wing.to_owned();
        let query = WordQuery::new(query_words, self.fusion);
        Box::pin(async move {
            self.visible_reader(visibility)
                .search_query(&query, max_results, Some(&wing))
        })
    }

    fn fts_search_scoped(
        &self,
        query_words: &[String],
        max_results: usize,
        visibility: spectral_core::visibility::Visibility,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<MemoryHit>>> + Send + '_>> {
        let query = WordQuery::new(query_words, self.fusion);
        Box::pin(async move {
            self.visible_reader(visibility)
                .search_query(&query, max_results, None)
        })
    }

    /// Keep only the terms the FTS index can actually match.
    ///
    /// Membership is answered by **probing the index with the query path's own
    /// MATCH expression** rather than by comparing strings against a dumped
    /// term list. That is not a shortcut, it is the only correct test: the
    /// porter index stores `sister`, so a list-membership check would reject
    /// the candidate `sisters` even though the real query matches it. Probing
    /// makes the filter's semantics identical to the query's by construction,
    /// so it can only ever drop a term with **zero** postings — a term that
    /// admits no row and contributes nothing to bm25.
    ///
    /// Both channels are consulted exactly as [`Self::fts_search_scoped`]
    /// issues them, so fusion-only matches survive the filter.
    fn vocabulary_filter<'a>(&'a self, terms: &'a [String]) -> VocabularyFilterFuture<'a> {
        Box::pin(async move {
            self.visible_reader(spectral_core::visibility::Visibility::Private)
                .vocabulary_filter(terms)
                .map(Some)
        })
    }

    /// Dump the stemmed index's vocabulary via a TEMP `fts5vocab` view.
    ///
    /// The view is created on the **write** connection: the read pool runs
    /// `PRAGMA query_only = ON`, which refuses even a TEMP table. A read-only
    /// brain therefore cannot dump (the error says so) — the vocabulary
    /// *constraint* above needs no such table and works on any connection.
    fn index_vocabulary(
        &self,
        max_terms: usize,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<VocabularyTerm>>> + Send + '_>> {
        let conn = self.conn.clone();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            conn.execute_batch(
                "CREATE VIRTUAL TABLE IF NOT EXISTS temp.spectral_index_vocab
                 USING fts5vocab('main', 'memories_fts', 'row');",
            )
            .map_err(|e| {
                anyhow::anyhow!(
                    "index vocabulary needs a writable connection for its TEMP \
                     fts5vocab view (a read-only brain cannot dump): {e}"
                )
            })?;
            let mut stmt = conn.prepare(
                "SELECT term, doc, cnt FROM temp.spectral_index_vocab
                 ORDER BY doc DESC, term ASC LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![max_terms as i64], |r| {
                Ok(VocabularyTerm {
                    term: r.get(0)?,
                    documents: r.get::<_, i64>(1)?.max(0) as u64,
                    occurrences: r.get::<_, i64>(2)?.max(0) as u64,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
    }

    fn fetch_by_ids(
        &self,
        ids: &[String],
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<Memory>>> + Send + '_>> {
        let ids = ids.to_vec();
        let conn = self.read_conn();

        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let mut results = Vec::new();
            if ids.is_empty() {
                return Ok(results);
            }
            // One set-based query per chunk, not a per-id N+1. Chunk under SQLite's
            // ~999 bound-variable ceiling (`ids` is caller-supplied and unbounded).
            // Callers re-match by id, so result order is irrelevant; ids not found
            // simply return no row (the old per-id `query_row` swallowed the
            // not-found error).
            for chunk in ids.chunks(900) {
                let placeholders = vec!["?"; chunk.len()].join(",");
                let sql =
                    format!("SELECT {MEMORY_COLUMNS} FROM memories WHERE id IN ({placeholders})");
                let mut stmt = conn.prepare(&sql)?;
                let params: Vec<&dyn rusqlite::ToSql> =
                    chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
                let rows = stmt.query_map(params.as_slice(), memory_from_row)?;
                for r in rows {
                    results.push(r?);
                }
            }
            Ok(results)
        })
    }

    fn reinforce_memory(
        &self,
        key: &str,
        strength: f64,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Option<String>>> + Send + '_>> {
        let key = key.to_string();
        let conn = self.conn.clone();

        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;

            let wing: Option<String> = conn
                .query_row(
                    "SELECT wing FROM memories WHERE key = ?1",
                    params![key],
                    |row| row.get(0),
                )
                .ok()
                .flatten();

            let updated = conn.execute(
                "UPDATE memories SET
                    signal_score = MIN(signal_score + ?1, 1.0),
                    last_reinforced_at = datetime('now'),
                    updated_at = datetime('now')
                 WHERE key = ?2",
                params![strength, key],
            )?;

            if updated == 0 {
                return Ok(None);
            }

            Ok(wing)
        })
    }

    fn reinforce_batch<'a>(
        &'a self,
        keys: &'a [String],
        strength: f64,
        reader: spectral_core::visibility::Visibility,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<usize>> + Send + 'a>> {
        let keys: Vec<String> = keys.to_vec();
        let reader = visibility_rank(reader);
        let conn = self.conn.clone();

        Box::pin(async move {
            if keys.is_empty() {
                return Ok(0);
            }
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;

            // SQLite caps bound parameters per statement (999 on older builds).
            // Chunk so an arbitrarily large key set can never exceed it; the
            // common recall write-back (<= k keys) is a single chunk, unchanged.
            const CHUNK: usize = 900;
            let mut total_updated = 0usize;

            for chunk in keys.chunks(CHUNK) {
                let placeholders = vec!["?"; chunk.len()].join(",");

                // One UPDATE per chunk. Same MIN(+strength, 1.0) semantics.
                let sql = format!(
                    "UPDATE memories AS m SET
                        signal_score = MIN(signal_score + ?, 1.0),
                        last_reinforced_at = datetime('now'),
                        updated_at = datetime('now')
                     WHERE {VIS_RANK_SQL} <= ? AND key IN ({placeholders})"
                );
                let mut params: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 2);
                params.push(&strength);
                params.push(&reader);
                for k in chunk {
                    params.push(k);
                }
                total_updated += conn.execute(&sql, params.as_slice())?;
            }

            Ok(total_updated)
        })
    }

    fn write_spectrogram(
        &self,
        memory_id: &str,
        entity_density: f64,
        action_type: &str,
        decision_polarity: f64,
        causal_depth: f64,
        emotional_valence: f64,
        temporal_specificity: f64,
        novelty: f64,
        peak_dimensions: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + '_>> {
        let row = SpectrogramRow {
            memory_id: memory_id.into(),
            wing: None,
            entity_density,
            action_type: action_type.into(),
            decision_polarity,
            causal_depth,
            emotional_valence,
            temporal_specificity,
            novelty,
            peak_dimensions: peak_dimensions.into(),
        };
        Box::pin(async move { self.save_profile(&row, None, false) })
    }

    fn load_spectrogram(
        &self,
        memory_id: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Option<SpectrogramRow>>> + Send + '_>> {
        let memory_id = memory_id.to_string();
        let conn = self.read_conn();

        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let result = conn.query_row(
                "SELECT s.memory_id, m.wing, s.entity_density, s.action_type,
                        s.decision_polarity, s.causal_depth, s.emotional_valence,
                        s.temporal_specificity, s.novelty, s.peak_dimensions
                 FROM memory_spectrogram s
                 JOIN memories m ON m.id = s.memory_id
                 WHERE s.memory_id = ?1",
                params![memory_id],
                |row| {
                    Ok(SpectrogramRow {
                        memory_id: row.get(0)?,
                        wing: row.get(1)?,
                        entity_density: row.get(2)?,
                        action_type: row.get(3)?,
                        decision_polarity: row.get(4)?,
                        causal_depth: row.get(5)?,
                        emotional_valence: row.get(6)?,
                        temporal_specificity: row.get(7)?,
                        novelty: row.get(8)?,
                        peak_dimensions: row.get(9)?,
                    })
                },
            );
            match result {
                Ok(row) => Ok(Some(row)),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                Err(e) => Err(e.into()),
            }
        })
    }

    fn load_spectrograms(
        &self,
        wing_filter: Option<&str>,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<SpectrogramRow>>> + Send + '_>> {
        let wing_filter = wing_filter.map(String::from);
        let conn = self.read_conn();

        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let mut results = Vec::new();

            if let Some(ref wing) = wing_filter {
                let mut stmt = conn.prepare(
                    "SELECT s.memory_id, m.wing, s.entity_density, s.action_type,
                            s.decision_polarity, s.causal_depth, s.emotional_valence,
                            s.temporal_specificity, s.novelty, s.peak_dimensions
                     FROM memory_spectrogram s
                     JOIN memories m ON m.id = s.memory_id
                     WHERE m.wing = ?1
                     LIMIT ?2",
                )?;
                let rows = stmt.query_map(params![wing, limit as i64], |row| {
                    Ok(SpectrogramRow {
                        memory_id: row.get(0)?,
                        wing: row.get(1)?,
                        entity_density: row.get(2)?,
                        action_type: row.get(3)?,
                        decision_polarity: row.get(4)?,
                        causal_depth: row.get(5)?,
                        emotional_valence: row.get(6)?,
                        temporal_specificity: row.get(7)?,
                        novelty: row.get(8)?,
                        peak_dimensions: row.get(9)?,
                    })
                })?;
                for row in rows {
                    results.push(row?);
                }
            } else {
                let mut stmt = conn.prepare(
                    "SELECT s.memory_id, m.wing, s.entity_density, s.action_type,
                            s.decision_polarity, s.causal_depth, s.emotional_valence,
                            s.temporal_specificity, s.novelty, s.peak_dimensions
                     FROM memory_spectrogram s
                     JOIN memories m ON m.id = s.memory_id
                     LIMIT ?1",
                )?;
                let rows = stmt.query_map(params![limit as i64], |row| {
                    Ok(SpectrogramRow {
                        memory_id: row.get(0)?,
                        wing: row.get(1)?,
                        entity_density: row.get(2)?,
                        action_type: row.get(3)?,
                        decision_polarity: row.get(4)?,
                        causal_depth: row.get(5)?,
                        emotional_valence: row.get(6)?,
                        temporal_specificity: row.get(7)?,
                        novelty: row.get(8)?,
                        peak_dimensions: row.get(9)?,
                    })
                })?;
                for row in rows {
                    results.push(row?);
                }
            }

            Ok(results)
        })
    }

    fn memories_without_spectrogram(
        &self,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<String>>> + Send + '_>> {
        let conn = self.read_conn();

        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let mut stmt = conn.prepare(
                "SELECT m.id FROM memories m
                 LEFT JOIN memory_spectrogram s ON m.id = s.memory_id
                 WHERE s.memory_id IS NULL
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit as i64], |row| row.get::<_, String>(0))?;
            let mut ids = Vec::new();
            for row in rows {
                ids.push(row?);
            }
            Ok(ids)
        })
    }

    fn list_wing_memories_since(
        &self,
        wing: &str,
        since: &str,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<Memory>>> + Send + '_>> {
        let wing = wing.to_string();
        let since = since.to_string();
        let conn = self.read_conn();

        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            // Normalize both sides with datetime(): `created_at` is stored in two
            // formats (SQLite space-format by default, RFC3339 for historical
            // imports), and a raw string compare misorders them within a day
            // (space 0x20 < 'T' 0x54). datetime() canonicalizes both to UTC
            // `YYYY-MM-DD HH:MM:SS` so the range and ordering are correct.
            let sql = format!(
                "SELECT {MEMORY_COLUMNS} FROM memories \
                 WHERE wing = ?1 AND datetime(created_at) > datetime(?2) \
                 ORDER BY datetime(created_at) DESC, id DESC LIMIT ?3"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![wing, since, limit as i64], memory_from_row)?;
            let mut memories = Vec::new();
            for row in rows {
                memories.push(row?);
            }
            Ok(memories)
        })
    }

    fn delete_wing_memories_before(
        &self,
        wing: &str,
        before: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<usize>> + Send + '_>> {
        let wing = wing.to_string();
        let before = before.to_string();
        Box::pin(async move { Ok(self.delete_wing_before_returning_ids(&wing, &before)?.len()) })
    }

    fn delete_memory_by_key(
        &self,
        key: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<ForgetReceipt>> + Send + '_>> {
        let key = key.to_string();
        let conn = self.conn.clone();
        Box::pin(async move {
            use rusqlite::OptionalExtension;
            let mut conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            // Resolve the memory id (FK-CASCADE substrates key on id), plus the
            // content and episode for the episode-preview scrub below.
            let row: Option<(String, String, Option<String>)> = conn
                .query_row(
                    "SELECT id, content, episode_id FROM memories WHERE key = ?1",
                    params![key],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let Some((id, content, episode_id)) = row else {
                return Ok(ForgetReceipt::default());
            };

            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let mut receipt = ForgetReceipt {
                existed: true,
                ..Default::default()
            };

            // Non-FK substrates: scrub explicitly BEFORE the row delete so we
            // can count them and so nothing dangles.
            receipt.fingerprints = tx.execute(
                "DELETE FROM constellation_fingerprints \
                 WHERE anchor_memory_id = ?1 OR target_memory_id = ?1",
                params![id],
            )?;
            receipt.spectrograms = tx.execute(
                "DELETE FROM memory_spectrogram WHERE memory_id = ?1",
                params![id],
            )?;
            let _ = tx.execute(
                "DELETE FROM memory_vectors WHERE memory_id = ?1",
                params![id],
            )?;
            receipt.annotations = tx.execute(
                "DELETE FROM memory_annotations WHERE memory_id = ?1",
                params![id],
            )?;
            // Consolidation edges reference memories(key). FK cascades the
            // source side; delete target-side edges (pointers INTO the
            // deleted memory) explicitly so no edge dangles.
            receipt.consolidation_edges = tx.execute(
                "DELETE FROM consolidation_edges WHERE source_key = ?1 OR target_key = ?1",
                params![key],
            )?;
            receipt.co_retrieval_pairs = tx.execute(
                "DELETE FROM co_retrieval_pairs WHERE memory_id_a = ?1 OR memory_id_b = ?1",
                params![id],
            )?;
            // retrieval_events store memory ids in a JSON array; scrub any
            // event that referenced this memory (right-to-be-forgotten covers
            // the access log too). The quoted-id match avoids substring
            // collisions across the 16-hex-char ids. `write()` accepts arbitrary
            // caller ids, so escape LIKE metacharacters (`%`/`_`/`\`) and declare
            // ESCAPE — otherwise an id containing `%` would over-match and scrub
            // unrelated events.
            let escaped_id = id
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            let id_needle = format!("%\"{escaped_id}\"%");
            receipt.retrieval_events = tx.execute(
                "DELETE FROM retrieval_events WHERE memory_ids_json LIKE ?1 ESCAPE '\\'",
                params![id_needle],
            )?;

            // Episode previews quote a verbatim 200-char prefix of a member
            // memory's content (`ingest`), so a preview derived from this
            // memory must not outlive it (deletion-guarantees claim D1 —
            // this was the substrate the schema sweep caught unwired). Scrub
            // ANY episode whose preview is a prefix of the deleted content;
            // the preview is best-effort UX and NULL is the fail-safe value.
            receipt.episodes = tx.execute(
                "UPDATE episodes SET summary_preview = NULL, updated_at = datetime('now')
                 WHERE summary_preview IS NOT NULL AND summary_preview <> ''
                   AND instr(?1, summary_preview) = 1",
                params![content],
            )?;

            // The row delete cascades any FK substrates created before the
            // explicit scrubs above (idempotent — already emptied) and fires
            // the FTS AFTER DELETE trigger.
            receipt.memory_rows =
                tx.execute("DELETE FROM memories WHERE key = ?1", params![key])?;
            self.clear_kept_postings();

            // Keep the deleted memory's episode row honest: drop it when this
            // was its last memory, otherwise recount. (After the row delete so
            // the remaining-member count is exact.)
            if let Some(ep) = episode_id.as_deref() {
                let dropped = tx.execute(
                    "DELETE FROM episodes WHERE id = ?1
                       AND NOT EXISTS (SELECT 1 FROM memories WHERE episode_id = ?1)",
                    params![ep],
                )?;
                receipt.episodes += dropped;
                if dropped == 0 {
                    tx.execute(
                        &format!(
                            "UPDATE episodes SET
                                (memory_count, audience) =
                                    (SELECT COUNT(*), MAX({VIS_RANK_SQL}) FROM memories m
                                      WHERE m.episode_id = ?1),
                                updated_at = datetime('now')
                             WHERE id = ?1"
                        ),
                        params![ep],
                    )?;
                }
            }
            tx.commit()?;

            // FTS is a shadow of the memories row; the trigger removed it.
            receipt.fts_rows = receipt.memory_rows;
            Ok(receipt)
        })
    }

    fn set_signature(
        &self,
        memory_id: &str,
        source_brain_id: &[u8; 32],
        signature: &[u8],
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<usize>> + Send + '_>> {
        let memory_id = memory_id.to_string();
        let sbid = source_brain_id.to_vec();
        let sig = signature.to_vec();
        let conn = self.conn.clone();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let n = conn
                .prepare_cached(
                    "UPDATE memories SET source_brain_id = ?1, signature = ?2 WHERE id = ?3",
                )?
                .execute(params![sbid, sig, memory_id])?;
            Ok(n)
        })
    }

    fn prune_wing_keeping_recent_per_source(
        &self,
        wing: &str,
        keep: usize,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<usize>> + Send + '_>> {
        let wing = wing.to_string();
        Box::pin(async move { Ok(self.prune_wing_returning_ids(&wing, keep)?.len()) })
    }

    fn write_episode(
        &self,
        episode: &Episode,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + '_>> {
        let episode = episode.clone();
        let conn = self.conn.clone();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            conn.prepare_cached(
                "INSERT INTO episodes (id, started_at, ended_at, memory_count, wing, summary_preview, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, datetime('now'), datetime('now'))
                 ON CONFLICT(id) DO UPDATE SET
                    ended_at = excluded.ended_at,
                    memory_count = excluded.memory_count,
                    summary_preview = excluded.summary_preview,
                    updated_at = datetime('now')",
            )?.execute(
                params![
                    episode.id,
                    episode.started_at,
                    episode.ended_at,
                    episode.memory_count as i64,
                    episode.wing,
                    episode.summary_preview,
                ],
            )?;
            Ok(())
        })
    }

    fn join_episode<'a>(
        &'a self,
        join: &'a EpisodeJoin,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
        Box::pin(async move {
            let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            join_episode(&conn, join)
        })
    }

    fn find_recent_episode(
        &self,
        wing: &str,
        since: &str,
        visibility: spectral_core::visibility::Visibility,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Option<Episode>>> + Send + '_>> {
        let wing = wing.to_string();
        let since = since.to_string();
        let audience = visibility_rank(visibility);
        let conn = self.read_conn();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT id, started_at, ended_at, memory_count, wing, summary_preview
                 FROM episodes e WHERE wing = ?1 AND ended_at > ?2
                   AND (?3 = 0 OR {EPISODE_AUDIENCE} >= ?3)
                 ORDER BY ended_at DESC, id LIMIT 1"
            ))?;
            let episode = stmt
                .query_row(params![wing, since, audience], |row| {
                    Ok(Episode {
                        id: row.get(0)?,
                        started_at: row.get(1)?,
                        ended_at: row.get(2)?,
                        memory_count: row.get::<_, i64>(3)? as usize,
                        wing: row.get(4)?,
                        summary_preview: row.get(5)?,
                    })
                })
                .ok();
            Ok(episode)
        })
    }

    fn list_episodes(
        &self,
        wing: Option<&str>,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<Episode>>> + Send + '_>> {
        let wing = wing.map(|s| s.to_string());
        let conn = self.read_conn();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            fn episode_from_row(row: &rusqlite::Row) -> rusqlite::Result<Episode> {
                Ok(Episode {
                    id: row.get(0)?,
                    started_at: row.get(1)?,
                    ended_at: row.get(2)?,
                    memory_count: row.get::<_, i64>(3)? as usize,
                    wing: row.get(4)?,
                    summary_preview: row.get(5)?,
                })
            }

            let episodes = if let Some(ref w) = wing {
                let mut stmt = conn.prepare(
                    "SELECT id, started_at, ended_at, memory_count, wing, summary_preview
                     FROM episodes WHERE wing = ?1 ORDER BY ended_at DESC, id LIMIT ?2",
                )?;
                let v: Vec<Episode> = stmt
                    .query_map(params![w, limit as i64], episode_from_row)?
                    .filter_map(|r| r.ok())
                    .collect();
                v
            } else {
                let mut stmt = conn.prepare(
                    "SELECT id, started_at, ended_at, memory_count, wing, summary_preview
                     FROM episodes ORDER BY ended_at DESC, id LIMIT ?1",
                )?;
                let v: Vec<Episode> = stmt
                    .query_map(params![limit as i64], episode_from_row)?
                    .filter_map(|r| r.ok())
                    .collect();
                v
            };
            Ok(episodes)
        })
    }

    fn list_memories_by_episode(
        &self,
        episode_id: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<Memory>>> + Send + '_>> {
        let episode_id = episode_id.to_string();
        let conn = self.read_conn();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let sql = format!(
                "SELECT {MEMORY_COLUMNS} FROM memories WHERE episode_id = ?1 ORDER BY created_at, id"
            );
            let mut stmt = conn.prepare(&sql)?;
            let mems = stmt
                .query_map(params![episode_id], memory_from_row)?
                .filter_map(|r| r.ok())
                .collect();
            Ok(mems)
        })
    }

    fn write_annotation(
        &self,
        annotation: &MemoryAnnotation,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + '_>> {
        let annotation = annotation.clone();
        let conn = self.conn.clone();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let when_rfc = annotation.when_.to_rfc3339();

            // Idempotent on (memory_id, description, when_): if an identical
            // annotation already exists, skip the insert.
            let existing: Option<String> = conn
                .query_row(
                    "SELECT id FROM memory_annotations
                     WHERE memory_id = ?1 AND description = ?2 AND when_ = ?3",
                    params![annotation.memory_id, annotation.description, when_rfc],
                    |row| row.get(0),
                )
                .ok();

            if existing.is_some() {
                return Ok(());
            }

            let who_json = serde_json::to_string(&annotation.who)?;
            conn.execute(
                "INSERT INTO memory_annotations
                 (id, memory_id, description, who, why, where_, when_, how, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    annotation.id,
                    annotation.memory_id,
                    annotation.description,
                    who_json,
                    annotation.why,
                    annotation.where_,
                    when_rfc,
                    annotation.how,
                    annotation.created_at.to_rfc3339(),
                ],
            )?;
            Ok(())
        })
    }

    fn list_annotations(
        &self,
        memory_id: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<MemoryAnnotation>>> + Send + '_>> {
        let memory_id = memory_id.to_string();
        let conn = self.read_conn();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let mut stmt = conn.prepare(
                "SELECT id, memory_id, description, who, why, where_, when_, how, created_at
                 FROM memory_annotations WHERE memory_id = ?1 ORDER BY created_at",
            )?;
            let annotations: Vec<MemoryAnnotation> = stmt
                .query_map(params![memory_id], |row| {
                    let who_json: String = row.get(3)?;
                    let who: Vec<crate::EntityRef> =
                        serde_json::from_str(&who_json).unwrap_or_default();
                    let when_str: String = row.get(6)?;
                    let when_ = chrono::DateTime::parse_from_rfc3339(&when_str)
                        .map(|dt| dt.with_timezone(&chrono::Utc))
                        .unwrap_or_else(|_| chrono::Utc::now());
                    let created_str: String = row.get(8)?;
                    let created_at = chrono::DateTime::parse_from_rfc3339(&created_str)
                        .map(|dt| dt.with_timezone(&chrono::Utc))
                        .unwrap_or_else(|_| chrono::Utc::now());
                    Ok(MemoryAnnotation {
                        id: row.get(0)?,
                        memory_id: row.get(1)?,
                        description: row.get(2)?,
                        who,
                        why: row.get(4)?,
                        where_: row.get(5)?,
                        when_,
                        how: row.get(7)?,
                        created_at,
                    })
                })?
                .filter_map(|r| r.ok())
                .collect();
            Ok(annotations)
        })
    }

    fn set_declarative_density(
        &self,
        memory_id: &str,
        density: f64,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + '_>> {
        let memory_id = memory_id.to_string();
        let conn = self.conn.clone();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            conn.prepare_cached("UPDATE memories SET declarative_density = ?1 WHERE id = ?2")?
                .execute(params![density, memory_id])?;
            Ok(())
        })
    }

    fn set_compaction_tier(
        &self,
        memory_id: &str,
        tier: CompactionTier,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + '_>> {
        let memory_id = memory_id.to_string();
        let tier_str = tier.as_str().to_string();
        let conn = self.conn.clone();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            conn.execute(
                "UPDATE memories SET compaction_tier = ?1 WHERE id = ?2",
                params![tier_str, memory_id],
            )?;
            Ok(())
        })
    }

    fn backfill_fingerprint_time_buckets(
        &self,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<usize>> + Send + '_>> {
        let conn = self.conn.clone();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;

            // Fetch each fingerprint with its anchor/target timestamps AND the
            // hall/wing metadata needed to recompute the hash — in one query, not
            // a per-row follow-up SELECT (was an N+1: one query_row per fingerprint
            // for the same three columns already on this table).
            // (fp_id, anchor_ts, target_ts, anchor_hall, target_hall, wing)
            type FpBackfillRow = (
                String,
                Option<String>,
                Option<String>,
                String,
                String,
                String,
            );
            let rows: Vec<FpBackfillRow> = {
                let mut stmt = conn.prepare(
                    "SELECT f.id, m_anchor.created_at, m_target.created_at,
                            f.anchor_hall, f.target_hall, f.wing
                     FROM constellation_fingerprints f
                     JOIN memories m_anchor ON m_anchor.id = f.anchor_memory_id
                     JOIN memories m_target ON m_target.id = f.target_memory_id
                     WHERE f.time_delta_bucket = 'unknown' OR f.time_delta_bucket IS NULL",
                )?;
                let rows = stmt
                    .query_map([], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, Option<String>>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, String>(4)?,
                            row.get::<_, String>(5)?,
                        ))
                    })?
                    .filter_map(|r| r.ok())
                    .collect();
                rows
            };

            if !rows.is_empty() {
                tracing::debug!(
                    count = rows.len(),
                    "found fingerprints with unknown/null time_delta_bucket, backfilling"
                );
            }

            let mut updated = 0;
            // One transaction for the whole backfill — this runs at brain open over
            // however many legacy fingerprints exist; per-row autocommit would be
            // one fsync each.
            let tx = conn.unchecked_transaction()?;
            {
                let mut update_stmt = tx.prepare(
                    "UPDATE constellation_fingerprints
                     SET time_delta_bucket = ?1,
                         fingerprint_hash = ?2
                     WHERE id = ?3",
                )?;

                for (fp_id, anchor_ts, target_ts, anchor_hall, target_hall, wing) in &rows {
                    let bucket = match (anchor_ts.as_deref(), target_ts.as_deref()) {
                        (Some(a), Some(t)) => {
                            let a_secs = parse_ts(a);
                            let t_secs = parse_ts(t);
                            match (a_secs, t_secs) {
                                (Some(a), Some(t)) => TimeBucket::from_delta_secs(a - t),
                                _ => TimeBucket::Older,
                            }
                        }
                        _ => TimeBucket::Older,
                    };

                    // Recompute the hash with the new bucket, using metadata already
                    // fetched above.
                    let new_hash = {
                        use sha2::{Digest, Sha256};
                        let raw = format!(
                            "{}|{}|{}|{}",
                            anchor_hall,
                            target_hall,
                            wing,
                            bucket.as_str()
                        );
                        let digest = Sha256::digest(raw.as_bytes());
                        format!(
                            "{:016x}",
                            u64::from_be_bytes(digest[..8].try_into().unwrap())
                        )
                    };

                    update_stmt.execute(params![bucket.as_str(), new_hash, fp_id])?;
                    tracing::trace!(fp_id = %fp_id, bucket = bucket.as_str(), "backfilled fingerprint time bucket");
                    updated += 1;
                }
            }
            tx.commit()?;

            Ok(updated)
        })
    }

    fn record_turn_delivery(
        &self,
        delivery: &crate::TurnDelivery,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + '_>> {
        self.record_linked_delivery(delivery, None)
    }

    fn commit_turn_outcomes(
        &self,
        occurrence_id: &str,
        outcomes: &[(String, crate::LedgerOutcome)],
        reinforce_strength: f64,
        committed_at: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<usize>> + Send + '_>> {
        let occurrence_id = occurrence_id.to_string();
        let outcomes: Vec<_> = outcomes
            .iter()
            .filter(|(_, outcome)| *outcome != crate::LedgerOutcome::Unreported)
            .cloned()
            .collect();
        let committed_at = committed_at.to_string();
        let conn = self.conn.clone();
        Box::pin(async move {
            let mut conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

            // Idempotence gate: if this occurrence was already committed, do
            // nothing at all. Reinforcement is additive, so a second pass would
            // silently double-count the same evidence.
            let row: Option<(Option<String>, Option<String>)> = tx
                .prepare_cached(
                    "SELECT committed_at, voided_at FROM turn_events WHERE occurrence_id = ?1",
                )?
                .query_row(params![occurrence_id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let Some((committed, voided)) = row else {
                anyhow::bail!("outcomes for unknown turn {occurrence_id}");
            };
            if voided.is_some() {
                anyhow::bail!("turn {occurrence_id} was voided (aborted before adjudication)");
            }
            let mut reported = std::collections::HashMap::new();
            for (key, outcome) in &outcomes {
                if reported.insert(key.as_str(), outcome.as_str()).is_some() {
                    anyhow::bail!("duplicate outcome for {key:?} in turn {occurrence_id}");
                }
            }
            if committed.is_some() {
                let mut stmt = tx.prepare_cached(
                    "SELECT memory_key, outcome FROM turn_members
                     WHERE occurrence_id = ?1 AND outcome <> 'unreported'",
                )?;
                let mut rows = stmt.query([&occurrence_id])?;
                while let Some(member) = rows.next()? {
                    let key: String = member.get(0)?;
                    let outcome: String = member.get(1)?;
                    if reported.remove(key.as_str()) != Some(outcome.as_str()) {
                        anyhow::bail!("conflicting outcome replay for turn {occurrence_id}");
                    }
                }
                if !reported.is_empty() {
                    anyhow::bail!("conflicting outcome replay for turn {occurrence_id}");
                }
                return Ok(0);
            }

            let mut changed = 0usize;
            {
                let mut set_outcome = tx.prepare_cached(
                    "UPDATE turn_members SET outcome = ?1 \
                     WHERE occurrence_id = ?2 AND memory_key = ?3",
                )?;
                let delivered = "SELECT 1 FROM turn_members t WHERE t.occurrence_id = ?2
                        AND t.memory_key = m.key AND t.memory_id = m.id
                        AND t.delivered_hash = m.content_hash";
                // Everyone who may read a memory shares its score. A use in
                // a narrower scope stays in the ledger, which knows the scope.
                let mut reinforce = tx.prepare_cached(&format!(
                    "UPDATE memories AS m SET \
                        signal_score = MIN(1.0, signal_score + ?3), \
                        last_reinforced_at = datetime('now'), \
                        updated_at = datetime('now') \
                     WHERE m.key = ?1 AND EXISTS (
                        {delivered} AND COALESCE(t.scope_rank, 0) >= {VIS_RANK_SQL})"
                ))?;
                let mut verified = tx.prepare_cached(&format!(
                    "SELECT EXISTS (SELECT 1 FROM memories m
                                     WHERE m.key = ?1 AND EXISTS ({delivered}))"
                ))?;
                for (memory_key, outcome) in &outcomes {
                    let n = set_outcome.execute(params![
                        outcome.as_str(),
                        occurrence_id,
                        memory_key
                    ])?;
                    if n != 1 {
                        anyhow::bail!(
                            "turn {occurrence_id} did not deliver {memory_key:?} or it was forgotten"
                        );
                    }
                    changed += n;
                    // Feedback may arrive after an edit. A key alone cannot
                    // identify the version the agent actually used. Abort the
                    // entire commit if that version is no longer verifiable.
                    if matches!(outcome, crate::LedgerOutcome::Used) {
                        let reinforced = reinforce.execute(params![
                            memory_key,
                            occurrence_id,
                            reinforce_strength
                        ])?;
                        if reinforced != 1
                            && !verified
                                .query_row(params![memory_key, occurrence_id], |r| r.get(0))?
                        {
                            anyhow::bail!(
                                "cannot verify delivered version of {memory_key:?} in turn {occurrence_id}"
                            );
                        }
                    }
                }
            }

            // Derive the event from the recorded delivery, never from the
            // caller's mutable receipt. Even an empty used set is evidence.
            // The same transaction and replay gate protect all three writes.
            tx.prepare_cached(RECORD_TURN_USAGE)?.execute(params![
                occurrence_id,
                committed_at,
                crate::TURN_EVENT_METHOD_PREFIX
            ])?;
            tx.prepare_cached("UPDATE turn_events SET committed_at = ?1 WHERE occurrence_id = ?2")?
                .execute(params![committed_at, occurrence_id])?;
            tx.commit()?;
            Ok(changed)
        })
    }

    fn void_turn(
        &self,
        occurrence_id: &str,
        voided_at: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<bool>> + Send + '_>> {
        let occurrence_id = occurrence_id.to_string();
        let voided_at = voided_at.to_string();
        let conn = self.conn.clone();
        Box::pin(async move {
            let mut conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let row: Option<(Option<String>, Option<String>)> = tx
                .query_row(
                    "SELECT committed_at, voided_at FROM turn_events WHERE occurrence_id = ?1",
                    params![occurrence_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((committed, already_voided)) = row else {
                anyhow::bail!("void for unknown turn {occurrence_id}");
            };
            if committed.is_some() {
                anyhow::bail!(
                    "turn {occurrence_id} is already committed; adjudicated \
                     evidence must not be voided"
                );
            }
            if already_voided.is_some() {
                return Ok(false);
            }
            tx.execute(
                "UPDATE turn_events SET voided_at = ?1 WHERE occurrence_id = ?2",
                params![voided_at, occurrence_id],
            )?;
            tx.commit()?;
            Ok(true)
        })
    }

    fn memory_outcome_evidence(
        &self,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<crate::MemoryOutcomeEvidence>>> + Send + '_>>
    {
        let conn = self.read_conn();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let mut stmt = conn.prepare(
                // Voided turns are excluded wholesale: an aborted turn is
                // neither exposure evidence nor non-use evidence.
                "SELECT m.memory_id, m.memory_key, COUNT(*) delivered, \
                        SUM(m.outcome='used'), SUM(m.outcome='wrong'), \
                        SUM(m.outcome='ignored'), SUM(m.outcome='unreported'), \
                        MIN(m.rank) \
                 FROM turn_members m \
                 JOIN turn_events e ON e.occurrence_id = m.occurrence_id \
                 WHERE e.voided_at IS NULL \
                 GROUP BY m.memory_id, m.memory_key \
                 ORDER BY delivered DESC, m.memory_id ASC \
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit as i64], |row| {
                Ok(crate::MemoryOutcomeEvidence {
                    memory_id: row.get(0)?,
                    memory_key: row.get(1)?,
                    delivered: row.get::<_, i64>(2)? as u64,
                    used: row.get::<_, i64>(3)? as u64,
                    wrong: row.get::<_, i64>(4)? as u64,
                    ignored: row.get::<_, i64>(5)? as u64,
                    unreported: row.get::<_, i64>(6)? as u64,
                    best_rank: row.get::<_, Option<i64>>(7)?.map(|r| r as u64),
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
    }

    fn log_retrieval_event(
        &self,
        event: &RetrievalEvent,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + '_>> {
        self.log_scoped_retrieval(event, spectral_core::visibility::Visibility::Private)
    }

    fn count_retrieval_events(
        &self,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<usize>> + Send + '_>> {
        let conn = self.read_conn();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let count: i64 =
                conn.query_row("SELECT COUNT(*) FROM retrieval_events", [], |row| {
                    row.get(0)
                })?;
            Ok(count as usize)
        })
    }

    fn count_retrieval_events_by_method(
        &self,
        method: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<usize>> + Send + '_>> {
        let method = method.to_string();
        let conn = self.read_conn();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM retrieval_events WHERE method = ?1",
                params![method],
                |row| row.get(0),
            )?;
            Ok(count as usize)
        })
    }

    fn get_memory(
        &self,
        id: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Option<Memory>>> + Send + '_>> {
        let id = id.to_string();
        let conn = self.read_conn();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let sql = format!("SELECT {MEMORY_COLUMNS} FROM memories WHERE id = ?1");
            let mut stmt = conn.prepare_cached(&sql)?;
            match stmt.query_row(params![id], memory_from_row) {
                Ok(mem) => Ok(Some(mem)),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                Err(e) => Err(e.into()),
            }
        })
    }

    fn set_description(
        &self,
        id: &str,
        description: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + '_>> {
        let id = id.to_string();
        let description = description.to_string();
        let conn = self.conn.clone();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let rows_affected = conn.execute(
                "UPDATE memories SET description = ?1, \
                     description_generated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now') \
                 WHERE id = ?2",
                params![description, id],
            )?;
            if rows_affected == 0 {
                anyhow::bail!("memory not found: {id}");
            }
            Ok(())
        })
    }

    fn set_entity_field(
        &self,
        entity_id: &str,
        field_name: &str,
        value: &str,
        source: FieldSource,
        source_url: Option<&str>,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<bool>> + Send + '_>> {
        let entity_id = entity_id.to_string();
        let field_name = field_name.to_string();
        let value = value.to_string();
        let source = source.as_str().to_string();
        let source_url = source_url.map(|s| s.to_string());
        let conn = self.conn.clone();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            // Provenance guard: an enriched write must not clobber a manual
            // field. Read the stored source under the held lock so the
            // check-then-write is atomic against other writers.
            if source == "enriched" {
                let existing: Option<String> = conn
                    .query_row(
                        "SELECT source FROM entity_fields \
                         WHERE entity_id = ?1 AND field_name = ?2",
                        params![entity_id, field_name],
                        |row| row.get(0),
                    )
                    .optional()?;
                if existing.as_deref() == Some("manual") {
                    return Ok(false);
                }
            }
            conn.execute(
                "INSERT INTO entity_fields \
                     (entity_id, field_name, value, source, source_url, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, strftime('%Y-%m-%dT%H:%M:%SZ', 'now')) \
                 ON CONFLICT(entity_id, field_name) DO UPDATE SET \
                     value = excluded.value, \
                     source = excluded.source, \
                     source_url = excluded.source_url, \
                     updated_at = excluded.updated_at",
                params![entity_id, field_name, value, source, source_url],
            )?;
            Ok(true)
        })
    }

    fn get_entity_fields(
        &self,
        entity_id: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<EntityField>>> + Send + '_>> {
        let entity_id = entity_id.to_string();
        let conn = self.read_conn();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let mut stmt = conn.prepare(
                "SELECT field_name, value, source, source_url, updated_at \
                 FROM entity_fields WHERE entity_id = ?1 ORDER BY field_name",
            )?;
            let rows: Vec<EntityField> = stmt
                .query_map(params![entity_id], |row| {
                    let source: String = row.get(2)?;
                    Ok(EntityField {
                        field_name: row.get(0)?,
                        value: row.get(1)?,
                        source: FieldSource::from_db(&source),
                        source_url: row.get(3)?,
                        updated_at: row.get(4)?,
                    })
                })?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        })
    }

    fn list_undescribed(
        &self,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<Memory>>> + Send + '_>> {
        let conn = self.read_conn();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let sql = format!(
                "SELECT {MEMORY_COLUMNS} FROM memories \
                 WHERE description IS NULL \
                 ORDER BY created_at DESC, id DESC LIMIT ?1"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows: Vec<Memory> = stmt
                .query_map(params![limit as i64], memory_from_row)?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        })
    }

    fn related_memories(
        &self,
        memory_id: &str,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<RelatedMemory>>> + Send + '_>> {
        let memory_id = memory_id.to_string();
        let conn = self.read_conn();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT rid, sum(n) AS co_count FROM ({}) \
                 GROUP BY rid ORDER BY co_count DESC, rid LIMIT ?2",
                co_retrieval_neighbors(self.session_pairs_derived)
            ))?;
            let rows: Vec<RelatedMemory> = stmt
                .query_map(params![memory_id, limit as i64], |row| {
                    Ok(RelatedMemory {
                        memory_id: row.get(0)?,
                        co_count: row.get::<_, i64>(1)? as u64,
                        lift: 0.0,
                        memory: None,
                    })
                })?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        })
    }

    fn fingerprint_neighbors(
        &self,
        memory_id: &str,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<FingerprintNeighbor>>> + Send + '_>> {
        let memory_id = memory_id.to_string();
        let conn = self.read_conn();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let mut stmt = conn.prepare(
                "SELECT other_id, COUNT(*) AS edge_count FROM (
                     SELECT target_memory_id AS other_id FROM constellation_fingerprints
                         WHERE anchor_memory_id = ?1
                     UNION ALL
                     SELECT anchor_memory_id AS other_id FROM constellation_fingerprints
                         WHERE target_memory_id = ?1
                 )
                 GROUP BY other_id
                 ORDER BY edge_count DESC, other_id ASC
                 LIMIT ?2",
            )?;
            let rows: Vec<FingerprintNeighbor> = stmt
                .query_map(params![memory_id, limit as i64], |row| {
                    Ok(FingerprintNeighbor {
                        memory_id: row.get(0)?,
                        edge_count: row.get::<_, i64>(1)? as u64,
                    })
                })?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        })
    }

    fn recommend_by_lift(
        &self,
        memory_id: &str,
        limit: usize,
        min_co_count: u64,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<RelatedMemory>>> + Send + '_>> {
        let memory_id = memory_id.to_string();
        let conn = self.read_conn();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            // lift(seed, B) = co(seed,B) * total / (occ(seed) * occ(B)), where
            // occ(X) = sum of co_count over pairs containing X, and total = sum
            // of all co_count. High occ(B) (a popular memory) drives lift DOWN,
            // suppressing the popularity bias that raw co_count ranking has.
            // Sessions add C(n, 2) pairs to the total, and n - 1 to the
            // count of each of their n members.
            let sessions = if self.session_pairs_derived {
                "SELECT session_id, count(*) AS n FROM memory_sessions
                 WHERE (SELECT sessions FROM co_retrieval_state) GROUP BY session_id"
            } else {
                "SELECT NULL AS session_id, 0 AS n WHERE FALSE"
            };
            let occ = |id: &str| {
                format!(
                    "((SELECT coalesce(sum(co_count), 0) FROM co_retrieval_pairs
                        WHERE memory_id_a = {id} OR memory_id_b = {id})
                    + (SELECT coalesce(sum(s.n - 1), 0) FROM memory_sessions m
                        JOIN sizes s USING (session_id) WHERE m.memory_id = {id}))"
                )
            };
            let mut stmt = conn.prepare_cached(&format!(
                "WITH sizes AS MATERIALIZED ({sessions}),
                 tot AS (SELECT (SELECT coalesce(sum(co_count), 0) FROM co_retrieval_pairs)
                              + (SELECT coalesce(sum(n * (n - 1) / 2), 0) FROM sizes) AS total),
                 neighbors AS (
                    SELECT rid, sum(n) AS co_count FROM ({}) GROUP BY rid
                 )
                 SELECT n.rid, n.co_count,
                        (n.co_count * (SELECT total FROM tot) * 1.0) /
                        (NULLIF({}, 0) * NULLIF({}, 0)) AS lift
                 FROM neighbors n
                 WHERE n.co_count >= ?2
                 ORDER BY lift DESC, n.co_count DESC, n.rid
                 LIMIT ?3",
                co_retrieval_neighbors(self.session_pairs_derived),
                occ("?1"),
                occ("n.rid"),
            ))?;
            let rows: Vec<RelatedMemory> = stmt
                .query_map(
                    params![memory_id, min_co_count as i64, limit as i64],
                    |row| {
                        Ok(RelatedMemory {
                            memory_id: row.get(0)?,
                            co_count: row.get::<_, i64>(1)? as u64,
                            lift: row.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                            memory: None,
                        })
                    },
                )?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        })
    }

    /// Rebuild is wrapped in a transaction so the DELETE + INSERT sequence
    /// is atomic — concurrent `related_memories` queries never see an empty table.
    fn rebuild_co_retrieval_index(
        &self,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<usize>> + Send + '_>> {
        self.rebuild_co_retrieval_index_for_methods(&[])
    }

    fn rebuild_co_retrieval_index_for_methods(
        &self,
        method_prefixes: &[String],
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<usize>> + Send + '_>> {
        let method_prefixes: Vec<String> = method_prefixes.to_vec();
        let conn = self.conn.clone();
        Box::pin(async move {
            let mut conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;

            // Read retrieval events (before the transaction — read-only),
            // optionally restricted to methods whose name starts with one of
            // the given prefixes. An empty prefix list means every method,
            // which is the historical behavior.
            //
            // The filter exists because the event log is NOT homogeneous.
            // `cascade` rows carry the full returned set (exposure — every hit
            // the caller was shown, ~k ids per row), while `turn:*` rows carry
            // only the subset the caller reported as USED (~a handful). Mixing
            // them makes the resulting pair graph a blend of two different
            // signals, so an evaluation of outcome-credited co-retrieval run
            // over the union cannot be interpreted: the far denser exposure
            // rows dominate the counts and dilute the effect being measured.
            let mut sql = String::from("SELECT memory_ids_json, scope_rank FROM retrieval_events");
            if !method_prefixes.is_empty() {
                sql.push_str(" WHERE ");
                sql.push_str(&vec!["method LIKE ?"; method_prefixes.len()].join(" OR "));
            }
            let patterns = method_prefixes.iter().map(|p| format!("{p}%"));
            let mut pair_counts = std::collections::HashMap::<(String, String), i64>::new();
            {
                // Stream the event log instead of allocating a copy of every
                // JSON array. Unlabelled reports carry no proof of permission
                // to raise a public pair's score.
                let mut events = conn.prepare(&sql)?;
                let mut rows = events.query(rusqlite::params_from_iter(patterns))?;
                let mut ranks = std::collections::HashMap::<String, i64>::new();
                let mut scanned = false;
                while let Some(row) = rows.next()? {
                    let json = row.get_ref(0)?.as_str()?;
                    let Ok(ids) = serde_json::from_str::<Vec<String>>(json) else {
                        continue;
                    };
                    if ids.len() < 2 {
                        continue;
                    }
                    let scope = row.get::<_, Option<i64>>(1)?.unwrap_or(0);
                    if !scanned && scope < 3 {
                        let mut visible = conn.prepare(&format!(
                            "SELECT id, {VIS_RANK_SQL} FROM memories m WHERE m.visibility IN ('team','org','public')"
                        ))?;
                        let mut members = visible.query([])?;
                        while let Some(member) = members.next()? {
                            ranks.insert(member.get(0)?, member.get(1)?);
                        }
                        scanned = true;
                    }
                    // Anyone who sees both endpoints can see their edge.
                    // Its audience is therefore the narrower of the two.
                    let wider: Vec<_> = ids
                        .iter()
                        .map(|id| scope < 3 && ranks.get(id).is_some_and(|r| *r > scope))
                        .collect();
                    for (i, left) in ids.iter().enumerate() {
                        for (j, right) in ids.iter().enumerate().skip(i + 1) {
                            if wider[i] && wider[j] {
                                continue;
                            }
                            let pair = if left < right {
                                (left.clone(), right.clone())
                            } else {
                                (right.clone(), left.clone())
                            };
                            *pair_counts.entry(pair).or_default() += 1;
                        }
                    }
                }
            }

            // A method-filtered rebuild describes retrieval events only.
            // Session membership is independent of delivery and reported use.
            // Otherwise each session is one more observation that its members
            // belong together, counted once per session when read rather than
            // stored. Report every pair the index now has.
            let sessions = method_prefixes.is_empty();
            let mut pairs = pair_counts.len();
            if sessions {
                let mut session_stmt = conn.prepare(
                    "SELECT DISTINCT a.memory_id, b.memory_id
                     FROM memory_sessions a
                     JOIN memory_sessions b
                       ON a.session_id = b.session_id AND a.memory_id < b.memory_id",
                )?;
                let mut rows = session_stmt.query([])?;
                while let Some(row) = rows.next()? {
                    let pair = (row.get(0)?, row.get(1)?);
                    pairs += usize::from(!pair_counts.contains_key(&pair));
                }
            }
            // Atomic truncate-and-rewrite
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

            tx.execute("DELETE FROM co_retrieval_pairs", [])?;
            tx.execute("UPDATE co_retrieval_state SET sessions = ?1", [sessions])?;

            let now = chrono::Utc::now().to_rfc3339();
            {
                let mut insert_stmt = tx.prepare(
                    "INSERT INTO co_retrieval_pairs \
                         (memory_id_a, memory_id_b, co_count, last_updated) \
                     VALUES (?1, ?2, ?3, ?4)",
                )?;

                for ((a, b), count) in &pair_counts {
                    insert_stmt.execute(params![a, b, count, now])?;
                }
            }

            tx.commit()?;

            Ok(pairs)
        })
    }

    fn associate_memory_session(
        &self,
        memory_id: &str,
        session_id: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<usize>> + Send + '_>> {
        let memory_id = memory_id.to_string();
        let session_id = session_id.to_string();
        let conn = self.conn.clone();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            join_session(&conn, &memory_id, &session_id)
        })
    }

    fn events_for_session(
        &self,
        session_id: &str,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<RetrievalEvent>>> + Send + '_>> {
        let session_id = session_id.to_string();
        let conn = self.read_conn();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let mut stmt = conn.prepare(
                "SELECT query_hash, timestamp, memory_ids_json, method, wing, question_type, session_id \
                 FROM retrieval_events WHERE session_id = ?1 \
                 ORDER BY timestamp ASC, id ASC LIMIT ?2",
            )?;
            let rows: Vec<RetrievalEvent> = stmt
                .query_map(params![session_id, limit as i64], |row| {
                    Ok(RetrievalEvent {
                        query_hash: row.get(0)?,
                        timestamp: row.get(1)?,
                        memory_ids_json: row.get(2)?,
                        method: row.get(3)?,
                        wing: row.get(4)?,
                        question_type: row.get(5)?,
                        session_id: row.get(6)?,
                    })
                })?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        })
    }

    fn memories_for_session(
        &self,
        session_id: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<String>>> + Send + '_>> {
        let session_id = session_id.to_string();
        let conn = self.read_conn();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let mut stmt = conn.prepare(
                "SELECT memory_ids_json FROM retrieval_events \
                 WHERE session_id = ?1 ORDER BY timestamp ASC",
            )?;
            let jsons: Vec<String> = stmt
                .query_map(params![session_id], |row| row.get::<_, String>(0))?
                .filter_map(|r| r.ok())
                .collect();

            let mut seen = std::collections::HashSet::new();
            let mut result = Vec::new();
            for json in &jsons {
                let ids: Vec<String> = match serde_json::from_str(json) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                for id in ids {
                    if seen.insert(id.clone()) {
                        result.push(id);
                    }
                }
            }
            Ok(result)
        })
    }

    fn backfill_content_hashes(
        &self,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<usize>> + Send + '_>> {
        let conn = self.conn.clone();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let rows: Vec<(String, String)> = {
                let mut stmt =
                    conn.prepare("SELECT id, content FROM memories WHERE content_hash IS NULL")?;
                let rows = stmt
                    .query_map([], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                    })?
                    .filter_map(|r| r.ok())
                    .collect();
                rows
            };
            let count = rows.len();
            // One transaction + one prepared UPDATE: this stamps every legacy
            // NULL-hash row at brain open, so per-row autocommit (was re-preparing
            // the UPDATE too) would be one fsync each over the whole corpus.
            let tx = conn.unchecked_transaction()?;
            {
                let mut update_stmt =
                    tx.prepare("UPDATE memories SET content_hash = ?1 WHERE id = ?2")?;
                for (id, content) in &rows {
                    let hash = blake3::hash(content.as_bytes()).to_hex().to_string();
                    update_stmt.execute(params![hash, id])?;
                }
            }
            tx.commit()?;
            Ok(count)
        })
    }

    fn consolidate_into(
        &self,
        source_keys: &[String],
        target_key: &str,
        opts: &ConsolidateOpts,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<ConsolidationResult>> + Send + '_>> {
        let source_keys = source_keys.to_vec();
        let target_key = target_key.to_string();
        let opts = opts.clone();
        let conn = self.conn.clone();

        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            // One transaction for the whole consolidation: an `AbortAll` bail after
            // an earlier source's edge was already written must roll back, or that
            // source is left consolidated (excluded from search) while the caller
            // is told the operation failed and the target never gained its signal.
            let tx = conn.unchecked_transaction()?;

            // Verify target exists
            let target_exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM memories WHERE key = ?1)",
                params![target_key],
                |row| row.get(0),
            )?;
            if !target_exists {
                if opts.on_invalid_source == InvalidSourcePolicy::AbortAll {
                    anyhow::bail!("target key '{}' does not exist", target_key);
                }
                // All sources get SkipReason — but actually target not found is fatal
                anyhow::bail!("target key '{}' does not exist", target_key);
            }

            let mut consolidated = Vec::new();
            let mut skipped = Vec::new();

            for source in &source_keys {
                // Check source == target
                if source == &target_key {
                    skipped.push((source.clone(), SkipReason::SourceEqualsTarget));
                    continue;
                }

                // Check source exists
                let source_exists: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM memories WHERE key = ?1)",
                    params![source],
                    |row| row.get(0),
                )?;
                if !source_exists {
                    if opts.on_invalid_source == InvalidSourcePolicy::AbortAll {
                        anyhow::bail!("source key '{}' does not exist", source);
                    }
                    skipped.push((source.clone(), SkipReason::SourceNotFound));
                    continue;
                }

                // Check if already consolidated elsewhere
                let existing_target: Option<String> = tx
                    .query_row(
                        "SELECT target_key FROM consolidation_edges WHERE source_key = ?1",
                        params![source],
                        |row| row.get(0),
                    )
                    .ok();

                if let Some(ref existing) = existing_target {
                    if existing == &target_key {
                        // Idempotent: same edge already exists
                        consolidated.push(source.clone());
                        continue;
                    } else {
                        skipped.push((
                            source.clone(),
                            SkipReason::AlreadyConsolidatedElsewhere(existing.clone()),
                        ));
                        continue;
                    }
                }

                // Insert edge
                tx.execute(
                    "INSERT OR IGNORE INTO consolidation_edges (source_key, target_key)
                     VALUES (?1, ?2)",
                    params![source, target_key],
                )?;
                consolidated.push(source.clone());

                // Chain flattening: if source was previously a target, add edges from its
                // inbound sources to the new target. Original edges preserved for history.
                tx.execute(
                    "INSERT OR IGNORE INTO consolidation_edges (source_key, target_key)
                     SELECT source_key, ?1
                     FROM consolidation_edges
                     WHERE target_key = ?2 AND source_key != ?1",
                    params![target_key, source],
                )?;
            }

            // Update target signal_score: sum source scores, capped at 1.0
            if !consolidated.is_empty() {
                let sum: f64 = {
                    let keys_csv: String = consolidated
                        .iter()
                        .map(|k| format!("'{}'", k.replace('\'', "''")))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let sql =
                        format!("SELECT COALESCE(SUM(signal_score), 0.0) FROM memories WHERE key IN ({keys_csv})");
                    tx.query_row(&sql, [], |row| row.get(0))?
                };

                let current_score: f64 = tx.query_row(
                    "SELECT signal_score FROM memories WHERE key = ?1",
                    params![target_key],
                    |row| row.get(0),
                )?;
                let new_score = (current_score + sum).min(1.0);
                tx.execute(
                    "UPDATE memories SET signal_score = ?1 WHERE key = ?2",
                    params![new_score, target_key],
                )?;

                tx.commit()?;
                Ok(ConsolidationResult {
                    consolidated,
                    skipped,
                    target_score_after: new_score,
                })
            } else {
                let current_score: f64 = tx.query_row(
                    "SELECT signal_score FROM memories WHERE key = ?1",
                    params![target_key],
                    |row| row.get(0),
                )?;
                tx.commit()?;
                Ok(ConsolidationResult {
                    consolidated,
                    skipped,
                    target_score_after: current_score,
                })
            }
        })
    }

    fn list_consolidated(
        &self,
        target_key: Option<&str>,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<ConsolidationEdge>>> + Send + '_>> {
        let target_key = target_key.map(|s| s.to_string());
        let conn = self.read_conn();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let mut edges = Vec::new();
            if let Some(ref target) = target_key {
                let mut stmt = conn.prepare(
                    "SELECT source_key, target_key, consolidated_at
                     FROM consolidation_edges WHERE target_key = ?1
                     ORDER BY consolidated_at DESC, source_key, target_key",
                )?;
                let rows = stmt.query_map(params![target], |row| {
                    Ok(ConsolidationEdge {
                        source_key: row.get(0)?,
                        target_key: row.get(1)?,
                        consolidated_at: row.get(2)?,
                    })
                })?;
                for row in rows {
                    edges.push(row?);
                }
            } else {
                let mut stmt = conn.prepare(
                    "SELECT source_key, target_key, consolidated_at
                     FROM consolidation_edges
                     ORDER BY consolidated_at DESC, source_key, target_key",
                )?;
                let rows = stmt.query_map([], |row| {
                    Ok(ConsolidationEdge {
                        source_key: row.get(0)?,
                        target_key: row.get(1)?,
                        consolidated_at: row.get(2)?,
                    })
                })?;
                for row in rows {
                    edges.push(row?);
                }
            };
            Ok(edges)
        })
    }

    fn list_unconsolidated(
        &self,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<String>>> + Send + '_>> {
        let conn = self.read_conn();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let mut stmt = conn.prepare(
                "SELECT m.key FROM memories m
                 WHERE NOT EXISTS (
                     SELECT 1 FROM consolidation_edges ce WHERE ce.source_key = m.key
                 )
                 ORDER BY m.created_at DESC, m.id DESC LIMIT ?1",
            )?;
            let keys: Vec<String> = stmt
                .query_map(params![limit as i64], |row| row.get(0))?
                .filter_map(|r| r.ok())
                .collect();
            Ok(keys)
        })
    }

    fn consolidated_source_keys(
        &self,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<std::collections::HashSet<String>>> + Send + '_>>
    {
        let conn = self.conn.clone();
        Box::pin(async move {
            let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let mut stmt = conn.prepare("SELECT source_key FROM consolidation_edges")?;
            let keys: std::collections::HashSet<String> = stmt
                .query_map([], |row| row.get(0))?
                .filter_map(|r| r.ok())
                .collect();
            Ok(keys)
        })
    }
}

#[cfg(test)]
mod session_pairs_tests;

#[cfg(test)]
mod tests_support {
    use super::Memory;

    pub fn memory(id: &str, wing: &str) -> Memory {
        Memory {
            id: id.into(),
            key: id.into(),
            content: format!("content for {id}"),
            wing: Some(wing.into()),
            hall: Some("fact".into()),
            signal_score: 0.8,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feedback_reads_only_members_of_the_reported_turn() -> anyhow::Result<()> {
        let store = SqliteStore::open_in_memory()?;
        let conn = store.conn.lock().unwrap();
        // An old file opened read-only still holds this index.
        conn.execute_batch("CREATE INDEX idx_turn_members_outcome ON turn_members(outcome)")?;
        let sql = format!("EXPLAIN QUERY PLAN {RECORD_TURN_USAGE}");
        let plan = conn
            .prepare(&sql)?
            .query_map(["turn", "time", "method"], |row| row.get::<_, String>(3))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .join("\n");
        assert!(
            plan.lines()
                .any(|line| line.contains("SEARCH turn_members ")
                    && line.contains("occurrence_id=?"))
                && !plan.contains("idx_turn_members_outcome"),
            "{plan}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn delete_memory_by_key_purges_substrates() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mem = Memory {
            id: "victim-id".into(),
            key: "victim".into(),
            content: "the doctor prescribed rest for the knee injury".into(),
            wing: Some("general".into()),
            hall: Some("fact".into()),
            signal_score: 0.7,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        // Give it a self-referential fingerprint so we can watch it purge.
        let fp = Fingerprint {
            id: "fp1".into(),
            hash: "h1".into(),
            anchor_memory_id: "victim-id".into(),
            target_memory_id: "victim-id".into(),
            wing: "general".into(),
            anchor_hall: "fact".into(),
            target_hall: "fact".into(),
            time_delta_bucket: "same".into(),
        };
        store.write(&mem, std::slice::from_ref(&fp)).await.unwrap();

        // Present in FTS and fingerprints before delete.
        let hits = store.fts_search(&["doctor".into()], 10).await.unwrap();
        assert_eq!(hits.len(), 1);

        let receipt = store.delete_memory_by_key("victim").await.unwrap();
        assert!(receipt.existed);
        assert_eq!(receipt.memory_rows, 1);
        assert_eq!(receipt.fts_rows, 1);
        assert_eq!(receipt.fingerprints, 1, "self-referential fp counted once");

        // Gone from FTS and the memories table.
        let after = store.fts_search(&["doctor".into()], 10).await.unwrap();
        assert!(after.is_empty(), "FTS shadow must be purged");
        // Scope the connection guard: holding it across a later store call
        // (which re-locks the same mutex) would deadlock.
        {
            let conn = store.conn();
            let remaining: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM constellation_fingerprints WHERE anchor_memory_id = 'victim-id'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(remaining, 0, "fingerprints must be purged");
        }

        // Deleting a missing key reports not-existed.
        let none = store.delete_memory_by_key("ghost").await.unwrap();
        assert!(!none.existed);
        assert_eq!(none.memory_rows, 0);
    }

    #[tokio::test]
    async fn wing_search_boosts_query_term_matches() {
        let store = SqliteStore::open_in_memory().unwrap();
        let base = Memory {
            id: String::new(),
            key: String::new(),
            content: String::new(),
            wing: Some("apollo".into()),
            hall: Some("fact".into()),
            signal_score: 0.5,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        let mems = [
            ("m1", "k1", "high signal but off-topic content", 0.9),
            ("m2", "k2", "medium signal about deployment plans", 0.5),
            ("m3", "k3", "low signal note on kubernetes deployment", 0.1),
        ];
        for (id, key, content, signal) in mems {
            let mut m = base.clone();
            m.id = id.into();
            m.key = key.into();
            m.content = content.into();
            m.signal_score = signal;
            store.write(&m, &[]).await.unwrap();
        }

        // No terms: signal order preserved (wing dump).
        let plain = store.wing_search("apollo", &[], 3).await.unwrap();
        assert_eq!(plain[0].id, "m1", "no-term search stays signal-ordered");

        // Terms: matches outrank higher-signal non-matches; two-term match
        // outranks one-term match regardless of signal.
        let terms = vec!["kubernetes".to_string(), "deployment".to_string()];
        let boosted = store.wing_search("apollo", &terms, 3).await.unwrap();
        assert_eq!(
            boosted.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec!["m3", "m2", "m1"],
            "term overlap should outrank signal, signal breaks ties"
        );

        // Another question ranks the same wing by its own words.
        let cached = store
            .wing_search("apollo", &["off-topic".to_string()], 3)
            .await
            .unwrap();
        assert_eq!(
            cached[0].id, "m1",
            "each search must rank by its own query's words"
        );
    }

    #[tokio::test]
    async fn write_and_list() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mem = Memory {
            id: "m1".into(),
            key: "test_key".into(),
            content: "Alice decided to use Clerk".into(),
            wing: Some("alice".into()),
            hall: Some("fact".into()),
            signal_score: 0.85,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        store.write(&mem, &[]).await.unwrap();

        let results = store.list_wing_memories("alice", 0.5).await.unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id, "m1");
    }

    #[tokio::test]
    async fn upsert_overwrites_content_preserves_signal() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mem1 = Memory {
            id: "m1".into(),
            key: "k".into(),
            content: "v1".into(),
            wing: Some("w".into()),
            hall: Some("fact".into()),
            signal_score: 0.6,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        let outcome1 = store.write(&mem1, &[]).await.unwrap();
        assert_eq!(outcome1, WriteOutcome::Inserted);

        // Reinforce to bump signal_score
        store.reinforce_memory("k", 0.2).await.unwrap();

        let mem2 = Memory {
            id: "m2".into(),
            key: "k".into(),
            content: "v2".into(),
            wing: Some("w".into()),
            hall: Some("discovery".into()),
            signal_score: 0.8,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        let outcome2 = store.write(&mem2, &[]).await.unwrap();
        assert_eq!(outcome2, WriteOutcome::ContentUpdated);

        let results = store.list_wing_memories("w", 0.0).await.unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].content, "v2");
        // signal_score should be preserved (0.6 + 0.2 = 0.8 from reinforce), not overwritten
        assert!(
            (results[0].signal_score - 0.8).abs() < 0.01,
            "signal_score should be preserved at 0.8, got {}",
            results[0].signal_score
        );
    }

    #[test]
    fn legacy_fts_triggers_upgrade_without_reindexing_metadata() {
        let store = SqliteStore::open_in_memory().unwrap();
        let conn = store.conn();
        SqliteStore::ensure_fusion_index(&conn).unwrap();
        conn.execute_batch(
            "INSERT INTO memories(id,key,content) VALUES('id','orchid','rainfall');
             DROP TRIGGER memories_au;
             DROP TRIGGER memories_au_raw;
             CREATE TRIGGER memories_au AFTER UPDATE ON memories BEGIN SELECT 1; END;
             CREATE TRIGGER memories_au_raw AFTER UPDATE ON memories BEGIN SELECT 1; END;
             DROP INDEX idx_fp_anchor_id;
             DROP INDEX idx_fp_target_id;
             DROP INDEX idx_fp_hash;
             CREATE INDEX idx_fp_wing_hash ON constellation_fingerprints(wing, fingerprint_hash);",
        )
        .unwrap();
        SqliteStore::optimize_writes(&conn).unwrap();
        SqliteStore::optimize_writes(&conn).unwrap();
        let count = |table: &str, word: &str| {
            conn.query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE {table} MATCH ?1"),
                [word],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
        };
        let before = conn.total_changes();
        conn.execute_batch(
            "UPDATE memories SET signal_score=0.91, signature=x'1234', episode_id='day'",
        )
        .unwrap();
        assert_eq!(conn.total_changes() - before, 1);
        for table in ["memories_fts", "memories_fts_raw"] {
            assert_eq!(count(table, "rainfall"), 1);
        }
        conn.execute_batch(
            "UPDATE memories SET key='fern', description='botany', content='sunlight', rowid=53",
        )
        .unwrap();
        assert_eq!(count("memories_fts", "orchid"), 0);
        assert_eq!(count("memories_fts", "fern"), 1);
        assert_eq!(count("memories_fts", "botany"), 1);
        for table in ["memories_fts", "memories_fts_raw"] {
            assert_eq!(count(table, "rainfall"), 0);
            assert_eq!(count(table, "sunlight"), 1);
        }
        let plan = conn.prepare("EXPLAIN QUERY PLAN DELETE FROM constellation_fingerprints WHERE anchor_memory_id=?1 OR target_memory_id=?1").unwrap()
            .query_map(["id"], |row| row.get::<_, String>(3)).unwrap()
            .collect::<rusqlite::Result<Vec<_>>>().unwrap().join(" ");
        assert!(
            plan.contains("idx_fp_anchor_id") && plan.contains("idx_fp_target_id"),
            "{plan}"
        );
    }

    #[test]
    fn change_hint_rolls_back_and_rejects_renames_and_deletes() {
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .conn()
            .execute_batch(
                "INSERT INTO memories(id,key,content,visibility,content_hash)
             VALUES('old','k','rainfall','public','h');
             BEGIN; UPDATE memories SET visibility='private'; ROLLBACK;",
            )
            .unwrap();
        let n = store.recognition_revision().unwrap().0;
        assert_eq!(n, 1);
        assert_eq!(
            store.changed_visibility(n, "old", "h").unwrap(),
            Some(spectral_core::visibility::Visibility::Public)
        );
        assert_eq!(store.changed_visibility(n, "old", "wrong").unwrap(), None);
        store
            .conn()
            .execute_batch("UPDATE memories SET id='new'")
            .unwrap();
        assert_eq!(store.changed_visibility(n + 1, "new", "h").unwrap(), None);
        store.conn().execute_batch("DELETE FROM memories").unwrap();
        assert_eq!(store.changed_visibility(n + 2, "new", "h").unwrap(), None);
    }

    #[tokio::test]
    async fn fts5_works() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mem = Memory {
            id: "m1".into(),
            key: "auth_decision".into(),
            content: "Alice decided to use Clerk for auth".into(),
            wing: Some("alice".into()),
            hall: Some("fact".into()),
            signal_score: 0.85,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        store.write(&mem, &[]).await.unwrap();

        let conn = store.conn();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM memories_fts WHERE memories_fts MATCH 'Clerk'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn fts_rebuild_is_atomic_so_a_failed_rebuild_preserves_the_index() {
        // The FTS rebuild (DROP + CREATE + repopulate) must be one transaction:
        // if it fails partway, the original populated index must survive rather
        // than be left dropped-or-empty (which would silently break all recall).
        let store = SqliteStore::open_in_memory().unwrap();
        let mem = Memory {
            id: "m1".into(),
            key: "k1".into(),
            content: "the quarterly budget review is scheduled".into(),
            wing: Some("general".into()),
            hall: Some("fact".into()),
            signal_score: 0.7,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        store.write(&mem, &[]).await.unwrap();
        assert_eq!(
            store
                .fts_search(&["budget".into()], 10)
                .await
                .unwrap()
                .len(),
            1
        );

        // Fail after the new index has been populated. Seeing the same
        // document through a still-open transaction would prove nothing.
        {
            let conn = store.conn();
            let schema = || {
                conn.query_row(
                    "SELECT sql FROM sqlite_master WHERE name='memories_fts'",
                    [],
                    |row| row.get::<_, String>(0),
                )
                .unwrap()
            };
            let initial = schema();
            let batch = SqliteStore::fts_rebuild_batch(Some("ascii"));
            let poisoned = format!("{batch} INSERT INTO no_such_table VALUES (1);");
            let err = SqliteStore::apply_fts_rebuild(&conn, &poisoned).unwrap_err();
            assert!(err.to_string().contains("no_such_table"), "{err}");
            assert!(conn.is_autocommit());
            assert_eq!(schema(), initial);
            // Also exercise the exact migration entry point on a DDL error.
            assert!(SqliteStore::migrate_fts_tokenizer(&conn, Some("no_such_tokenizer")).is_err());
            assert!(conn.is_autocommit());
            assert_eq!(schema(), initial);
        }

        // The original index must still answer — the failed rebuild rolled back.
        let hits = store.fts_search(&["budget".into()], 10).await.unwrap();
        assert_eq!(
            hits.len(),
            1,
            "a failed rebuild must leave the original FTS index intact"
        );
    }

    #[tokio::test]
    async fn porter_tokenizer_bridges_plural_queries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("porter.db");
        let store = SqliteStore::open_with_config(
            &path,
            &SqliteStoreConfig {
                fts_tokenizer: Some("porter unicode61".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let mem = Memory {
            id: "m1".into(),
            key: "session_1:turn:0:user".into(),
            content: "I met with the doctor yesterday about my knee".into(),
            wing: Some("general".into()),
            hall: Some("fact".into()),
            signal_score: 0.7,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        store.write(&mem, &[]).await.unwrap();

        // Plural query matches singular content under porter stemming.
        let hits = store.fts_search(&["doctors".into()], 10).await.unwrap();
        assert_eq!(hits.len(), 1, "porter should bridge doctors→doctor");

        // Control: an explicit unstemmed tokenizer misses the same query.
        let dir2 = tempfile::tempdir().unwrap();
        let unstemmed_store = SqliteStore::open_with_config(
            &dir2.path().join("unstemmed.db"),
            &SqliteStoreConfig {
                fts_tokenizer: Some("unicode61".into()),
                ..Default::default()
            },
        )
        .unwrap();
        unstemmed_store.write(&mem, &[]).await.unwrap();
        let hits = unstemmed_store
            .fts_search(&["doctors".into()], 10)
            .await
            .unwrap();
        assert!(hits.is_empty(), "unicode61 tokenizer has no stemming");
    }

    #[tokio::test]
    async fn default_config_uses_porter_stemming() {
        // Porter is the library default: plural queries bridge to singular
        // content with no explicit configuration.
        let store = SqliteStore::open_in_memory().unwrap();
        let mem = Memory {
            id: "m1".into(),
            key: "session_1:turn:0:user".into(),
            content: "I met with the doctor yesterday about my knee".into(),
            wing: Some("general".into()),
            hall: Some("fact".into()),
            signal_score: 0.7,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        store.write(&mem, &[]).await.unwrap();

        let hits = store.fts_search(&["doctors".into()], 10).await.unwrap();
        assert_eq!(hits.len(), 1, "default config should porter-stem");

        // The recorded schema carries the porter tokenize clause.
        let sql: String = store
            .conn()
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name = 'memories_fts'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            sql.contains("porter unicode61"),
            "FTS schema should record the porter tokenizer, got: {sql}"
        );
    }

    #[tokio::test]
    async fn tokenizer_migration_rebuilds_existing_fts() {
        // A database built with an unstemmed tokenizer is rebuilt to the
        // resolved (porter) default on reopen, and the index is repopulated —
        // existing memories become stem-matchable without re-ingest.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("migrate.db");

        let mem = Memory {
            id: "m1".into(),
            key: "session_1:turn:0:user".into(),
            content: "I met with the doctor yesterday about my knee".into(),
            wing: Some("general".into()),
            hall: Some("fact".into()),
            signal_score: 0.7,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };

        {
            let old_store = SqliteStore::open_with_config(
                &path,
                &SqliteStoreConfig {
                    fts_tokenizer: Some("unicode61".into()),
                    ..Default::default()
                },
            )
            .unwrap();
            old_store.write(&mem, &[]).await.unwrap();
            let hits = old_store.fts_search(&["doctors".into()], 10).await.unwrap();
            assert!(hits.is_empty(), "pre-migration store has no stemming");
        }

        // Reopen with the default config → porter → one-time FTS rebuild.
        let migrated = SqliteStore::open(&path).unwrap();
        let hits = migrated.fts_search(&["doctors".into()], 10).await.unwrap();
        assert_eq!(
            hits.len(),
            1,
            "migrated index should porter-stem existing content"
        );

        // Idempotent: reopening again leaves the schema stable and data intact.
        drop(migrated);
        let reopened = SqliteStore::open(&path).unwrap();
        let hits = reopened.fts_search(&["doctors".into()], 10).await.unwrap();
        assert_eq!(hits.len(), 1, "second reopen should not disturb the index");
        let sql: String = reopened
            .conn()
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name = 'memories_fts'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            sql.contains("porter unicode61"),
            "migrated schema should record the porter tokenizer, got: {sql}"
        );
    }

    #[tokio::test]
    async fn fts_matches_description_text() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mem = Memory {
            id: "m1".into(),
            key: "session_abc:turn:0:user".into(),
            content: "I saw Dr. Patel for my sinusitis follow-up".into(),
            wing: Some("general".into()),
            hall: Some("fact".into()),
            signal_score: 0.7,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        store.write(&mem, &[]).await.unwrap();

        // "doctors" should NOT match content (only "Dr." is there)
        let results = store.fts_search(&["doctors".into()], 10).await.unwrap();
        assert!(results.is_empty(), "should not match without description");

        // Add description with category-level vocabulary
        store
            .set_description(
                "m1",
                "User visits doctors including ENT specialist Dr. Patel",
            )
            .await
            .unwrap();

        // "doctors" should now match via the description column
        let results = store.fts_search(&["doctors".into()], 10).await.unwrap();
        assert_eq!(results.len(), 1, "should match via description");
        assert_eq!(results[0].id, "m1");
    }

    #[tokio::test]
    async fn fts_description_null_does_not_break_search() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mem = Memory {
            id: "m1".into(),
            key: "k1".into(),
            content: "I love hiking in the mountains".into(),
            wing: None,
            hall: None,
            signal_score: 0.5,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        store.write(&mem, &[]).await.unwrap();

        // Content match should still work when description is NULL
        let results = store.fts_search(&["hiking".into()], 10).await.unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id, "m1");
    }

    #[tokio::test]
    async fn fingerprints_stored() {
        let store = SqliteStore::open_in_memory().unwrap();
        let m0 = Memory {
            id: "m0".into(),
            key: "k0".into(),
            content: "anchor".into(),
            wing: Some("w".into()),
            hall: Some("event".into()),
            signal_score: 0.6,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        store.write(&m0, &[]).await.unwrap();
        let mem = Memory {
            id: "m1".into(),
            key: "k1".into(),
            content: "test".into(),
            wing: Some("w".into()),
            hall: Some("fact".into()),
            signal_score: 0.7,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        let fp = Fingerprint {
            id: "fp1".into(),
            hash: "abc123".into(),
            anchor_memory_id: "m0".into(),
            target_memory_id: "m1".into(),
            wing: "w".into(),
            anchor_hall: "event".into(),
            target_hall: "fact".into(),
            time_delta_bucket: "same_day".into(),
        };
        store.write(&mem, &[fp]).await.unwrap();

        let conn = store.conn();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM constellation_fingerprints WHERE wing = 'w'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn since_query_handles_mixed_timestamp_formats() {
        // Regression: created_at is stored in two formats (SQLite space-format and
        // RFC3339). A raw string compare misorders them within a day — an RFC3339
        // 01:00 (`...T01...`) string-compares GREATER than a space-format cutoff at
        // noon, so an early-morning memory wrongly passed a `> noon` filter.
        let store = SqliteStore::open_in_memory().unwrap();
        let mut a = make_mem("late", "ka", "wing");
        a.created_at = Some("2026-07-20 23:00:00".into()); // space-format, 23:00
        let mut b = make_mem("early", "kb", "wing");
        b.created_at = Some("2026-07-20T01:00:00+00:00".into()); // RFC3339, 01:00
        store.write(&a, &[]).await.unwrap();
        store.write(&b, &[]).await.unwrap();

        // "since noon" must include only the 23:00 memory, not the 01:00 one.
        let since = store
            .list_wing_memories_since("wing", "2026-07-20 12:00:00", 10)
            .await
            .unwrap();
        let keys: Vec<&str> = since.iter().map(|m| m.key.as_str()).collect();
        assert_eq!(
            keys,
            vec!["ka"],
            "only the 23:00 memory is after noon; the RFC3339 01:00 must be excluded"
        );
    }

    #[tokio::test]
    async fn fingerprint_search_populates_full_row() {
        // Regression: the projection was 14 columns parsed by the 20-column row
        // parser, so episode_id/description/source_brain_id/signature were always
        // None on this retrieval channel.
        let store = SqliteStore::open_in_memory().unwrap();
        let mk = |id: &str, key: &str, content: &str, hall: &str| Memory {
            id: id.into(),
            key: key.into(),
            content: content.into(),
            wing: Some("w".into()),
            hall: Some(hall.into()),
            signal_score: 0.7,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: Some("ep1".into()),
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        store
            .write(&mk("m0", "k0", "anchor", "event"), &[])
            .await
            .unwrap();
        let fp = Fingerprint {
            id: "fp1".into(),
            hash: "abc123".into(),
            anchor_memory_id: "m0".into(),
            target_memory_id: "m1".into(),
            wing: "w".into(),
            anchor_hall: "event".into(),
            target_hall: "fact".into(),
            time_delta_bucket: "same_day".into(),
        };
        store
            .write(&mk("m1", "k1", "findme", "fact"), &[fp])
            .await
            .unwrap();
        store
            .set_description("m1", "a helpful description")
            .await
            .unwrap();

        let hits = store
            .fingerprint_search("w", "fact", &["abc123".to_string()], 10)
            .await
            .unwrap();
        let m1 = hits
            .iter()
            .find(|h| h.id == "m1")
            .expect("m1 should be a fingerprint hit");
        assert_eq!(
            m1.episode_id.as_deref(),
            Some("ep1"),
            "episode_id must round-trip"
        );
        assert_eq!(
            m1.description.as_deref(),
            Some("a helpful description"),
            "description must round-trip"
        );
    }

    #[tokio::test]
    async fn idempotent_fingerprint_insert() {
        let store = SqliteStore::open_in_memory().unwrap();
        let m0 = Memory {
            id: "m0".into(),
            key: "k0".into(),
            content: "anchor".into(),
            wing: Some("w".into()),
            hall: Some("event".into()),
            signal_score: 0.6,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        store.write(&m0, &[]).await.unwrap();
        let mem = Memory {
            id: "m1".into(),
            key: "k1".into(),
            content: "test".into(),
            wing: Some("w".into()),
            hall: Some("fact".into()),
            signal_score: 0.7,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        let fp = Fingerprint {
            id: "fp1".into(),
            hash: "abc123".into(),
            anchor_memory_id: "m0".into(),
            target_memory_id: "m1".into(),
            wing: "w".into(),
            anchor_hall: "event".into(),
            target_hall: "fact".into(),
            time_delta_bucket: "same_day".into(),
        };
        store.write(&mem, std::slice::from_ref(&fp)).await.unwrap();
        store.write(&mem, std::slice::from_ref(&fp)).await.unwrap();

        let conn = store.conn();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM constellation_fingerprints",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    // ── Wing search tests ────────────────────────────────────────────

    /// R-06/R-13/R-16: every ORDER BY that feeds a truncation must carry a
    /// unique tiebreak, or SQLite is free to return equal-ranked rows in any
    /// order and the selected subset changes between runs/query plans. These
    /// are the sites the review found still untied after the R17/R18 sweep.
    #[tokio::test]
    async fn tied_orderings_are_deterministic() {
        // Identical signal scores in one wing, identical created_at in one
        // episode — the exact tie the tiebreaks exist for.
        let build = || async {
            let store = SqliteStore::open_in_memory().unwrap();
            let ep = Episode {
                id: "ep-tie".into(),
                started_at: "2023-06-15 10:00:00".into(),
                ended_at: "2023-06-15 10:30:00".into(),
                memory_count: 8,
                wing: "general".into(),
                summary_preview: None,
            };
            store.write_episode(&ep).await.unwrap();
            for i in 0..8 {
                let mut m = make_mem(&format!("tie{i}"), &format!("tie-key-{i}"), "general");
                m.signal_score = 0.5; // all equal
                m.created_at = Some("2023-06-15 10:00:00".into()); // all equal
                m.episode_id = Some("ep-tie".into());
                store.write(&m, &[]).await.unwrap();
            }
            store
        };

        let a = build().await;
        let b = build().await;

        let wing_a: Vec<String> = a
            .list_wing_memories("general", 0.0)
            .await
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        let wing_b: Vec<String> = b
            .list_wing_memories("general", 0.0)
            .await
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(wing_a, wing_b, "tied wing ordering is not deterministic");
        let mut sorted = wing_a.clone();
        sorted.sort();
        assert_eq!(wing_a, sorted, "tied wing ordering is not the id order");

        let ep_a: Vec<String> = a
            .list_memories_by_episode("ep-tie")
            .await
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        let mut ep_sorted = ep_a.clone();
        ep_sorted.sort();
        assert_eq!(
            ep_a, ep_sorted,
            "same-timestamp episode ordering is not tiebroken by id"
        );
    }

    fn make_mem(id: &str, key: &str, wing: &str) -> Memory {
        Memory {
            id: id.into(),
            key: key.into(),
            content: format!("content for {key}"),
            wing: Some(wing.into()),
            hall: Some("fact".into()),
            signal_score: 0.8,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        }
    }

    /// Topic search reads the database every time, so a write from this or any
    /// other process shows in the next search.
    #[tokio::test]
    async fn wing_search_follows_every_write_and_forget() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        let store = SqliteStore::open(&path).unwrap();
        let other = SqliteStore::open(&path).unwrap();
        async fn ids(store: &SqliteStore) -> Vec<String> {
            let found = store.wing_search("apollo", &[], 10).await.unwrap();
            found.into_iter().map(|hit| hit.id).collect()
        }
        store
            .write(&make_mem("m1", "k1", "apollo"), &[])
            .await
            .unwrap();
        assert_eq!(ids(&store).await, ["m1"]);
        other
            .write(&make_mem("m2", "k2", "apollo"), &[])
            .await
            .unwrap();
        assert_eq!(ids(&store).await, ["m1", "m2"]);
        assert!(other.delete_memory_by_key("k1").await.unwrap().existed);
        assert_eq!(ids(&store).await, ["m2"]);
    }

    #[tokio::test]
    async fn consolidate_abort_all_rolls_back_partial_edges() {
        // Regression: consolidate_into ran without a transaction, so an AbortAll
        // bail after an earlier source's edge was written left that source
        // consolidated (excluded from search) while the caller was told it failed.
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .write(&make_mem("t", "target", "w"), &[])
            .await
            .unwrap();
        store
            .write(&make_mem("s1", "src1", "w"), &[])
            .await
            .unwrap();
        // src2 intentionally absent → AbortAll must bail.

        let opts = ConsolidateOpts {
            on_invalid_source: InvalidSourcePolicy::AbortAll,
        };
        let res = store
            .consolidate_into(
                &["src1".to_string(), "src2_missing".to_string()],
                "target",
                &opts,
            )
            .await;
        assert!(res.is_err(), "AbortAll with a missing source must fail");

        // src1's edge must have been rolled back — nothing consolidated.
        let edges = store.list_consolidated(None).await.unwrap();
        assert!(
            edges.is_empty(),
            "a failed AbortAll must leave no consolidation edges behind"
        );
    }

    #[tokio::test]
    async fn wing_search_is_thread_safe() {
        use std::sync::Arc;

        let store = Arc::new(SqliteStore::open_in_memory().unwrap());

        // Write memories for 4 wings
        for i in 0..4 {
            let wing = format!("wing-{i}");
            store
                .write(&make_mem(&format!("m{i}"), &format!("k{i}"), &wing), &[])
                .await
                .unwrap();
        }

        // Spawn 4 threads each querying a different wing
        let mut handles = Vec::new();
        for i in 0..4 {
            let store = Arc::clone(&store);
            let wing = format!("wing-{i}");
            handles.push(std::thread::spawn(move || {
                let rt = tokio::runtime::Runtime::new().unwrap();
                for _ in 0..100 {
                    let result = rt.block_on(store.wing_search(&wing, &[], 10)).unwrap();
                    assert_eq!(result.len(), 1);
                }
            }));
        }

        for h in handles {
            h.join().expect("thread should not panic");
        }
    }

    // ── Compound index test ──────────────────────────────────────────

    #[tokio::test]
    async fn compound_hall_indexes_exist() {
        let store = SqliteStore::open_in_memory().unwrap();
        let conn = store.conn();

        let mut stmt = conn
            .prepare("PRAGMA index_list(constellation_fingerprints)")
            .unwrap();
        let indexes: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();

        assert!(
            indexes.contains(&"idx_fp_wing_anchor_hall".to_string()),
            "missing idx_fp_wing_anchor_hall; found: {indexes:?}"
        );
        assert!(
            indexes.contains(&"idx_fp_wing_target_hall".to_string()),
            "missing idx_fp_wing_target_hall; found: {indexes:?}"
        );
    }

    // ── Transaction atomicity test ───────────────────────────────────

    #[tokio::test]
    async fn remember_writes_atomically() {
        let store = SqliteStore::open_in_memory().unwrap();

        let m0 = make_mem("m0", "k0", "w");
        store.write(&m0, &[]).await.unwrap();

        let mem = make_mem("m1", "k1", "w");
        let fps: Vec<Fingerprint> = (0..5)
            .map(|i| Fingerprint {
                id: format!("fp{i}"),
                hash: format!("hash{i}"),
                anchor_memory_id: "m0".into(),
                target_memory_id: "m1".into(),
                wing: "w".into(),
                anchor_hall: "event".into(),
                target_hall: "fact".into(),
                time_delta_bucket: "same_day".into(),
            })
            .collect();
        store.write(&mem, &fps).await.unwrap();

        // Verify all fingerprints + memory committed together
        let conn = store.conn();
        let mem_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM memories", [], |row| row.get(0))
            .unwrap();
        let fp_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM constellation_fingerprints",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(mem_count, 2); // m0 + m1
        assert_eq!(fp_count, 5); // all 5 fingerprints
    }

    // ── Episode storage tests ───────────────────────────────────────

    #[tokio::test]
    async fn write_episode_persists_episode() {
        let store = SqliteStore::open_in_memory().unwrap();
        let ep = Episode {
            id: "ep-1".into(),
            started_at: "2023-06-15 10:00:00".into(),
            ended_at: "2023-06-15 10:30:00".into(),
            memory_count: 3,
            wing: "general".into(),
            summary_preview: Some("Discussed project architecture".into()),
        };
        store.write_episode(&ep).await.unwrap();

        let episodes = store.list_episodes(None, 100).await.unwrap();
        assert_eq!(episodes.len(), 1);
        assert_eq!(episodes[0].id, "ep-1");
        assert_eq!(episodes[0].memory_count, 3);
        assert_eq!(episodes[0].wing, "general");
        assert_eq!(
            episodes[0].summary_preview.as_deref(),
            Some("Discussed project architecture")
        );
    }

    #[tokio::test]
    async fn list_memories_by_episode_returns_constituents() {
        let store = SqliteStore::open_in_memory().unwrap();

        let ep = Episode {
            id: "ep-mem-test".into(),
            started_at: "2023-06-15 10:00:00".into(),
            ended_at: "2023-06-15 10:30:00".into(),
            memory_count: 3,
            wing: "general".into(),
            summary_preview: None,
        };
        store.write_episode(&ep).await.unwrap();

        for i in 0..3 {
            let mem = Memory {
                id: format!("em{i}"),
                key: format!("ep-key-{i}"),
                content: format!("Episode memory content {i}"),
                wing: Some("general".into()),
                hall: Some("fact".into()),
                signal_score: 0.7,
                visibility: "private".into(),
                source: None,
                device_id: None,
                confidence: 1.0,
                created_at: None,
                last_reinforced_at: None,
                episode_id: Some("ep-mem-test".into()),
                compaction_tier: None,
                declarative_density: None,
                description: None,
                description_generated_at: None,
                content_hash: None,
                source_brain_id: None,
                signature: None,
            };
            store.write(&mem, &[]).await.unwrap();
        }

        let mems = store.list_memories_by_episode("ep-mem-test").await.unwrap();
        assert_eq!(mems.len(), 3);
        for m in &mems {
            assert_eq!(m.episode_id.as_deref(), Some("ep-mem-test"));
        }
    }

    #[tokio::test]
    async fn find_recent_episode_finds_episode_in_window() {
        let store = SqliteStore::open_in_memory().unwrap();

        // Episode ended 10 minutes ago
        let now = chrono::Utc::now();
        let ended = (now - chrono::Duration::minutes(10))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let started = (now - chrono::Duration::minutes(40))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let since = (now - chrono::Duration::minutes(30))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();

        let ep = Episode {
            id: "ep-recent".into(),
            started_at: started,
            ended_at: ended,
            memory_count: 5,
            wing: "general".into(),
            summary_preview: None,
        };
        store.write_episode(&ep).await.unwrap();

        let found = store
            .find_recent_episode(
                "general",
                &since,
                spectral_core::visibility::Visibility::Private,
            )
            .await
            .unwrap();
        assert!(found.is_some());
        assert_eq!(found.unwrap().id, "ep-recent");
    }

    #[tokio::test]
    async fn find_recent_episode_excludes_episode_outside_window() {
        let store = SqliteStore::open_in_memory().unwrap();

        // Episode ended 60 minutes ago
        let now = chrono::Utc::now();
        let ended = (now - chrono::Duration::minutes(60))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let started = (now - chrono::Duration::minutes(90))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let since = (now - chrono::Duration::minutes(30))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();

        let ep = Episode {
            id: "ep-old".into(),
            started_at: started,
            ended_at: ended,
            memory_count: 5,
            wing: "general".into(),
            summary_preview: None,
        };
        store.write_episode(&ep).await.unwrap();

        let found = store
            .find_recent_episode(
                "general",
                &since,
                spectral_core::visibility::Visibility::Private,
            )
            .await
            .unwrap();
        assert!(found.is_none());
    }

    #[tokio::test]
    async fn episode_auto_detected_within_time_gap() {
        use crate::ingest::{IngestConfig, IngestOpts};

        let store = SqliteStore::open_in_memory().unwrap();
        let config = IngestConfig::default();

        // Ingest two memories quickly (same wing, no explicit episode_id)
        crate::ingest::ingest_with(
            "m1",
            "k1",
            "First memory about project design",
            "core",
            0.0,
            "private",
            &config,
            &store,
            IngestOpts::default(),
        )
        .await
        .unwrap();

        crate::ingest::ingest_with(
            "m2",
            "k2",
            "Second memory about project design details",
            "core",
            0.0,
            "private",
            &config,
            &store,
            IngestOpts::default(),
        )
        .await
        .unwrap();

        // Both should share the same episode
        let mems: Vec<Memory> = {
            let sql = format!("SELECT {MEMORY_COLUMNS} FROM memories ORDER BY id");
            let conn = store.conn();
            let mut stmt = conn.prepare(&sql).unwrap();
            stmt.query_map([], memory_from_row)
                .unwrap()
                .filter_map(|r| r.ok())
                .collect()
        };
        assert_eq!(mems.len(), 2);
        assert!(mems[0].episode_id.is_some());
        assert_eq!(mems[0].episode_id, mems[1].episode_id);
    }

    #[tokio::test]
    async fn episode_consumer_provided_id_used() {
        use crate::ingest::{IngestConfig, IngestOpts};

        let store = SqliteStore::open_in_memory().unwrap();
        let config = IngestConfig::default();

        crate::ingest::ingest_with(
            "m1",
            "k1",
            "Memory with explicit episode",
            "core",
            0.0,
            "private",
            &config,
            &store,
            IngestOpts {
                episode_id: Some("my-session".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        // Drop the MutexGuard before calling async store methods
        let ep_id: String = {
            let conn = store.conn();
            conn.query_row("SELECT episode_id FROM memories WHERE id = 'm1'", [], |r| {
                r.get(0)
            })
            .unwrap()
        };
        assert_eq!(ep_id, "my-session");

        let episodes = store.list_episodes(None, 100).await.unwrap();
        assert_eq!(episodes.len(), 1);
        assert_eq!(episodes[0].id, "my-session");
    }

    #[tokio::test]
    async fn episode_consumer_provided_id_joins_existing() {
        use crate::ingest::{IngestConfig, IngestOpts};

        let store = SqliteStore::open_in_memory().unwrap();
        let config = IngestConfig::default();
        let opts = || IngestOpts {
            episode_id: Some("shared-ep".into()),
            ..Default::default()
        };

        crate::ingest::ingest_with(
            "m1",
            "k1",
            "First in shared episode",
            "core",
            0.0,
            "private",
            &config,
            &store,
            opts(),
        )
        .await
        .unwrap();

        crate::ingest::ingest_with(
            "m2",
            "k2",
            "Second in shared episode",
            "core",
            0.0,
            "private",
            &config,
            &store,
            opts(),
        )
        .await
        .unwrap();

        let mems = store.list_memories_by_episode("shared-ep").await.unwrap();
        assert_eq!(mems.len(), 2);

        let episodes = store.list_episodes(None, 100).await.unwrap();
        assert_eq!(episodes.len(), 1);
        assert_eq!(episodes[0].memory_count, 2);
    }

    #[tokio::test]
    async fn memory_hit_includes_episode_id_after_recall() {
        use crate::ingest::{IngestConfig, IngestOpts};

        let store = SqliteStore::open_in_memory().unwrap();
        let config = IngestConfig::default();

        crate::ingest::ingest_with(
            "m1",
            "k1",
            "Memory with episode for recall test",
            "core",
            0.0,
            "private",
            &config,
            &store,
            IngestOpts {
                episode_id: Some("ep-recall".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let hits = store
            .fts_search(&["episode".into(), "recall".into()], 10)
            .await
            .unwrap();
        assert!(!hits.is_empty());
        assert_eq!(hits[0].episode_id.as_deref(), Some("ep-recall"));
    }

    #[tokio::test]
    async fn auto_detected_episode_uses_correct_wing() {
        use crate::ingest::{IngestConfig, IngestOpts};

        let store = SqliteStore::open_in_memory().unwrap();
        // Use wing rules that classify "work" content into "work" wing
        let config = IngestConfig {
            wing_rules: vec![(
                regex::Regex::new("work|project|deploy").unwrap(),
                "work".into(),
            )],
            ..Default::default()
        };

        crate::ingest::ingest_with(
            "m1",
            "k1",
            "Work project deploy task",
            "core",
            0.0,
            "private",
            &config,
            &store,
            IngestOpts::default(),
        )
        .await
        .unwrap();

        let episodes = store.list_episodes(Some("work"), 100).await.unwrap();
        assert_eq!(episodes.len(), 1);
        assert_eq!(episodes[0].wing, "work");
    }

    #[tokio::test]
    async fn find_recent_episode_only_searches_same_wing() {
        use crate::ingest::{IngestConfig, IngestOpts};

        let store = SqliteStore::open_in_memory().unwrap();

        // Create an episode in "work" wing
        let ep = Episode {
            id: "ep-work".into(),
            started_at: chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            ended_at: chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            memory_count: 1,
            wing: "work".into(),
            summary_preview: None,
        };
        store.write_episode(&ep).await.unwrap();

        // Ingest into "personal" wing — should NOT join "work" episode
        let config = IngestConfig {
            wing_rules: vec![(
                regex::Regex::new("personal|hobby").unwrap(),
                "personal".into(),
            )],
            ..Default::default()
        };

        crate::ingest::ingest_with(
            "m1",
            "k1",
            "Personal hobby activity",
            "core",
            0.0,
            "private",
            &config,
            &store,
            IngestOpts::default(),
        )
        .await
        .unwrap();

        // Check that the personal memory got a different episode
        let mem: Memory = {
            let sql = format!("SELECT {MEMORY_COLUMNS} FROM memories WHERE id = 'm1'");
            let conn = store.conn();
            conn.query_row(&sql, [], memory_from_row).unwrap()
        };
        assert_ne!(mem.episode_id.as_deref(), Some("ep-work"));
    }

    // ── Annotation + compaction_tier tests ───────────────────────────

    #[tokio::test]
    async fn write_and_list_annotation() {
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .write(&make_mem("m1", "k1", "test content"), &[])
            .await
            .unwrap();

        let ann = MemoryAnnotation {
            id: "ann-1".into(),
            memory_id: "m1".into(),
            description: "Team standup discussion".into(),
            who: vec![
                crate::EntityRef {
                    canonical_id: "person:jesse-sharratt".into(),
                    display_name: "Jesse Sharratt".into(),
                },
                crate::EntityRef {
                    canonical_id: "project:permagent".into(),
                    display_name: "Permagent".into(),
                },
            ],
            why: "Reviewing sprint progress".into(),
            where_: Some("office".into()),
            when_: chrono::Utc::now(),
            how: "Verbal discussion in standup".into(),
            created_at: chrono::Utc::now(),
        };
        store.write_annotation(&ann).await.unwrap();

        let annotations = store.list_annotations("m1").await.unwrap();
        assert_eq!(annotations.len(), 1);
        assert_eq!(annotations[0].id, "ann-1");
        assert_eq!(annotations[0].description, "Team standup discussion");
        assert_eq!(annotations[0].who.len(), 2);
        assert_eq!(annotations[0].who[0].canonical_id, "person:jesse-sharratt");
        assert_eq!(annotations[0].who[1].display_name, "Permagent");
    }

    #[tokio::test]
    async fn annotation_idempotent_on_same_content() {
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .write(&make_mem("m1", "k1", "test"), &[])
            .await
            .unwrap();

        let when_ = chrono::Utc::now();
        let ann = MemoryAnnotation {
            id: "ann-idem-1".into(),
            memory_id: "m1".into(),
            description: "Same description".into(),
            who: vec![],
            why: "same why".into(),
            where_: None,
            when_,
            how: "manual".into(),
            created_at: chrono::Utc::now(),
        };
        store.write_annotation(&ann).await.unwrap();

        // Second call with identical (memory_id, description, when_) but different id
        let ann2 = MemoryAnnotation {
            id: "ann-idem-2".into(), // different id
            memory_id: "m1".into(),
            description: "Same description".into(), // same
            who: vec![],
            why: "same why".into(),
            where_: None,
            when_, // same
            how: "manual".into(),
            created_at: chrono::Utc::now(),
        };
        store.write_annotation(&ann2).await.unwrap();

        // Should still be exactly one row — second was a no-op
        let annotations = store.list_annotations("m1").await.unwrap();
        assert_eq!(annotations.len(), 1);
        assert_eq!(annotations[0].id, "ann-idem-1");
    }

    #[tokio::test]
    async fn list_annotations_empty_for_no_annotations() {
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .write(&make_mem("m1", "k1", "test"), &[])
            .await
            .unwrap();
        let annotations = store.list_annotations("m1").await.unwrap();
        assert!(annotations.is_empty());
    }

    #[tokio::test]
    async fn set_compaction_tier_persists() {
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .write(&make_mem("m1", "k1", "test"), &[])
            .await
            .unwrap();

        store
            .set_compaction_tier("m1", CompactionTier::HourlyRollup)
            .await
            .unwrap();

        let sql = format!("SELECT {MEMORY_COLUMNS} FROM memories WHERE id = 'm1'");
        let conn = store.conn();
        let mem: Memory = conn.query_row(&sql, [], memory_from_row).unwrap();
        assert_eq!(mem.compaction_tier, Some(CompactionTier::HourlyRollup));
    }

    #[tokio::test]
    async fn compaction_tier_defaults_to_none() {
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .write(&make_mem("m1", "k1", "test"), &[])
            .await
            .unwrap();

        let sql = format!("SELECT {MEMORY_COLUMNS} FROM memories WHERE id = 'm1'");
        let conn = store.conn();
        let mem: Memory = conn.query_row(&sql, [], memory_from_row).unwrap();
        assert!(mem.compaction_tier.is_none());
    }

    #[tokio::test]
    async fn compaction_tier_invalid_string_produces_none() {
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .write(&make_mem("m1", "k1", "test"), &[])
            .await
            .unwrap();

        // Simulate an external write of an invalid tier string
        {
            let conn = store.conn();
            conn.execute(
                "UPDATE memories SET compaction_tier = 'bogus_tier' WHERE id = 'm1'",
                [],
            )
            .unwrap();
        }

        let sql = format!("SELECT {MEMORY_COLUMNS} FROM memories WHERE id = 'm1'");
        let conn = store.conn();
        let mem: Memory = conn.query_row(&sql, [], memory_from_row).unwrap();
        assert!(
            mem.compaction_tier.is_none(),
            "invalid tier string should parse as None"
        );
    }

    #[tokio::test]
    async fn entity_ref_serde_round_trip() {
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .write(&make_mem("m1", "k1", "test"), &[])
            .await
            .unwrap();

        let ann = MemoryAnnotation {
            id: "ann-serde".into(),
            memory_id: "m1".into(),
            description: "Test serde".into(),
            who: vec![
                crate::EntityRef {
                    canonical_id: "did:chitin:jesse-sharratt".into(),
                    display_name: "Jesse".into(),
                },
                crate::EntityRef {
                    canonical_id: "project:spectral".into(),
                    display_name: "Spectral".into(),
                },
            ],
            why: "testing".into(),
            where_: None,
            when_: chrono::Utc::now(),
            how: "automated".into(),
            created_at: chrono::Utc::now(),
        };
        store.write_annotation(&ann).await.unwrap();

        let loaded = store.list_annotations("m1").await.unwrap();
        assert_eq!(loaded[0].who.len(), 2);
        assert_eq!(loaded[0].who[0].canonical_id, "did:chitin:jesse-sharratt");
        assert_eq!(loaded[0].who[0].display_name, "Jesse");
        assert_eq!(loaded[0].who[1].canonical_id, "project:spectral");
    }

    #[tokio::test]
    async fn entity_ref_with_special_characters_in_canonical_id() {
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .write(&make_mem("m1", "k1", "test"), &[])
            .await
            .unwrap();

        let ann = MemoryAnnotation {
            id: "ann-special".into(),
            memory_id: "m1".into(),
            description: "Special chars".into(),
            who: vec![crate::EntityRef {
                canonical_id: "did:chitin:org:make-tuned-unit:agent:spectral-v2".into(),
                display_name: "Spectral v2 Agent".into(),
            }],
            why: "testing".into(),
            where_: None,
            when_: chrono::Utc::now(),
            how: "automated".into(),
            created_at: chrono::Utc::now(),
        };
        store.write_annotation(&ann).await.unwrap();

        let loaded = store.list_annotations("m1").await.unwrap();
        assert_eq!(
            loaded[0].who[0].canonical_id,
            "did:chitin:org:make-tuned-unit:agent:spectral-v2"
        );
    }

    #[tokio::test]
    async fn compaction_tier_round_trips_through_ingest_with() {
        use crate::ingest::{IngestConfig, IngestOpts};

        let store = SqliteStore::open_in_memory().unwrap();
        let config = IngestConfig::default();

        crate::ingest::ingest_with(
            "m1",
            "k1",
            "Raw ambient event from activity monitor",
            "core",
            0.0,
            "private",
            &config,
            &store,
            IngestOpts {
                compaction_tier: Some(CompactionTier::Raw),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let sql = format!("SELECT {MEMORY_COLUMNS} FROM memories WHERE id = 'm1'");
        let mem: Memory = {
            let conn = store.conn();
            conn.query_row(&sql, [], memory_from_row).unwrap()
        };
        assert_eq!(mem.compaction_tier, Some(CompactionTier::Raw));
    }

    #[tokio::test]
    async fn ingest_opts_compaction_tier_defaults_to_none() {
        use crate::ingest::{IngestConfig, IngestOpts};

        let store = SqliteStore::open_in_memory().unwrap();
        let config = IngestConfig::default();

        crate::ingest::ingest_with(
            "m1",
            "k1",
            "Default ingest without compaction tier",
            "core",
            0.0,
            "private",
            &config,
            &store,
            IngestOpts::default(),
        )
        .await
        .unwrap();

        let sql = format!("SELECT {MEMORY_COLUMNS} FROM memories WHERE id = 'm1'");
        let mem: Memory = {
            let conn = store.conn();
            conn.query_row(&sql, [], memory_from_row).unwrap()
        };
        assert!(mem.compaction_tier.is_none());
    }

    // ── Retrieval event tests ──────────────────────────────────────

    #[tokio::test]
    async fn log_retrieval_event_inserts_row() {
        let store = SqliteStore::open_in_memory().unwrap();
        let event = RetrievalEvent {
            query_hash: "abc123".into(),
            timestamp: "2023-05-30T23:40:00Z".into(),
            memory_ids_json: "[\"m1\",\"m2\"]".into(),
            method: "cascade".into(),
            wing: Some("permagent".into()),
            question_type: Some("Counting".into()),
            session_id: None,
        };
        store.log_retrieval_event(&event).await.unwrap();

        // Verify the row exists
        let conn = store.conn();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM retrieval_events WHERE query_hash = 'abc123'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);

        // Verify all fields
        let (method, wing, qtype): (String, Option<String>, Option<String>) = conn
            .query_row(
                "SELECT method, wing, question_type FROM retrieval_events WHERE query_hash = 'abc123'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(method, "cascade");
        assert_eq!(wing.as_deref(), Some("permagent"));
        assert_eq!(qtype.as_deref(), Some("Counting"));
    }

    #[tokio::test]
    async fn log_retrieval_event_duplicate_queries_create_separate_rows() {
        let store = SqliteStore::open_in_memory().unwrap();
        let event = RetrievalEvent {
            query_hash: "same_hash".into(),
            timestamp: "2023-05-30T10:00:00Z".into(),
            memory_ids_json: "[\"m1\"]".into(),
            method: "topk_fts".into(),
            wing: None,
            question_type: None,
            session_id: None,
        };
        store.log_retrieval_event(&event).await.unwrap();
        store.log_retrieval_event(&event).await.unwrap();

        let conn = store.conn();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM retrieval_events WHERE query_hash = 'same_hash'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            count, 2,
            "each retrieval should create a separate event row"
        );
    }

    #[tokio::test]
    async fn log_retrieval_event_with_null_optionals() {
        let store = SqliteStore::open_in_memory().unwrap();
        let event = RetrievalEvent {
            query_hash: "hash_no_wing".into(),
            timestamp: "2023-06-01T00:00:00Z".into(),
            memory_ids_json: "[]".into(),
            method: "probe".into(),
            wing: None,
            question_type: None,
            session_id: None,
        };
        store.log_retrieval_event(&event).await.unwrap();

        let conn = store.conn();
        let (wing, qtype): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT wing, question_type FROM retrieval_events WHERE query_hash = 'hash_no_wing'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert!(wing.is_none());
        assert!(qtype.is_none());
    }

    // ── Description tests ───────────────────────────────────────────

    #[tokio::test]
    async fn get_memory_returns_some_for_existing() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mem = make_mem("m1", "k1", "test_wing");
        store.write(&mem, &[]).await.unwrap();

        let fetched = store.get_memory("m1").await.unwrap();
        assert!(fetched.is_some());
        let fetched = fetched.unwrap();
        assert_eq!(fetched.id, "m1");
        assert_eq!(fetched.key, "k1");
        assert!(fetched.description.is_none());
        assert!(fetched.description_generated_at.is_none());
    }

    #[tokio::test]
    async fn get_memory_returns_none_for_missing() {
        let store = SqliteStore::open_in_memory().unwrap();
        let fetched = store.get_memory("nonexistent").await.unwrap();
        assert!(fetched.is_none());
    }

    #[tokio::test]
    async fn set_description_writes_field_and_timestamp() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mem = make_mem("m1", "k1", "test_wing");
        store.write(&mem, &[]).await.unwrap();

        store
            .set_description("m1", "A detailed description")
            .await
            .unwrap();

        let fetched = store.get_memory("m1").await.unwrap().unwrap();
        assert_eq!(
            fetched.description.as_deref(),
            Some("A detailed description")
        );
        let ts = fetched.description_generated_at.as_ref().unwrap();
        // Verify ISO-8601 format (ends with Z)
        assert!(ts.ends_with('Z'), "timestamp should be ISO-8601: {ts}");
        assert!(
            ts.contains('T'),
            "timestamp should contain T separator: {ts}"
        );
    }

    #[tokio::test]
    async fn set_description_returns_err_for_missing_memory() {
        let store = SqliteStore::open_in_memory().unwrap();
        let result = store.set_description("nonexistent", "desc").await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn set_description_overwrites_existing() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mem = make_mem("m1", "k1", "test_wing");
        store.write(&mem, &[]).await.unwrap();

        store.set_description("m1", "first").await.unwrap();
        let first = store.get_memory("m1").await.unwrap().unwrap();
        let _ts1 = first.description_generated_at.clone().unwrap();

        store.set_description("m1", "second").await.unwrap();
        let second = store.get_memory("m1").await.unwrap().unwrap();
        assert_eq!(second.description.as_deref(), Some("second"));
        // Timestamp should be updated (or at least present)
        assert!(second.description_generated_at.is_some());
    }

    // ── entity_fields ──

    const E1: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    #[tokio::test]
    async fn entity_field_write_and_read_with_provenance() {
        let store = SqliteStore::open_in_memory().unwrap();

        let applied = store
            .set_entity_field(E1, "email", "j@x.com", FieldSource::Manual, None)
            .await
            .unwrap();
        assert!(applied);
        let applied = store
            .set_entity_field(
                E1,
                "job_title",
                "Eng Lead",
                FieldSource::Enriched,
                Some("https://linkedin.com/in/jane"),
            )
            .await
            .unwrap();
        assert!(applied);

        let fields = store.get_entity_fields(E1).await.unwrap();
        assert_eq!(fields.len(), 2);
        // Ordered by field_name: email, job_title.
        let email = &fields[0];
        assert_eq!(email.field_name, "email");
        assert_eq!(email.value, "j@x.com");
        assert_eq!(email.source, FieldSource::Manual);
        assert_eq!(email.source_url, None);
        assert!(email.updated_at.ends_with('Z'));

        let job = &fields[1];
        assert_eq!(job.field_name, "job_title");
        assert_eq!(job.source, FieldSource::Enriched);
        assert_eq!(
            job.source_url.as_deref(),
            Some("https://linkedin.com/in/jane")
        );
    }

    #[tokio::test]
    async fn enriched_write_does_not_clobber_manual_field() {
        let store = SqliteStore::open_in_memory().unwrap();

        store
            .set_entity_field(E1, "company", "Acme", FieldSource::Manual, None)
            .await
            .unwrap();

        // Enriched write to the same field must be suppressed.
        let applied = store
            .set_entity_field(
                E1,
                "company",
                "Globex",
                FieldSource::Enriched,
                Some("https://example.com"),
            )
            .await
            .unwrap();
        assert!(!applied, "enriched write should be suppressed");

        let fields = store.get_entity_fields(E1).await.unwrap();
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].value, "Acme");
        assert_eq!(fields[0].source, FieldSource::Manual);
        assert_eq!(fields[0].source_url, None);
    }

    #[tokio::test]
    async fn manual_write_overwrites_any_source() {
        let store = SqliteStore::open_in_memory().unwrap();

        store
            .set_entity_field(E1, "company", "Globex", FieldSource::Enriched, None)
            .await
            .unwrap();
        // Manual write always wins.
        let applied = store
            .set_entity_field(E1, "company", "Acme", FieldSource::Manual, None)
            .await
            .unwrap();
        assert!(applied);

        let fields = store.get_entity_fields(E1).await.unwrap();
        assert_eq!(fields[0].value, "Acme");
        assert_eq!(fields[0].source, FieldSource::Manual);
        // And a subsequent enriched write is now blocked.
        let applied = store
            .set_entity_field(E1, "company", "Initech", FieldSource::Enriched, None)
            .await
            .unwrap();
        assert!(!applied);
    }

    #[tokio::test]
    async fn enriched_write_updates_existing_enriched_field() {
        let store = SqliteStore::open_in_memory().unwrap();

        store
            .set_entity_field(E1, "job_title", "Engineer", FieldSource::Enriched, None)
            .await
            .unwrap();
        let applied = store
            .set_entity_field(
                E1,
                "job_title",
                "Senior Engineer",
                FieldSource::Enriched,
                None,
            )
            .await
            .unwrap();
        assert!(applied);

        let fields = store.get_entity_fields(E1).await.unwrap();
        assert_eq!(fields[0].value, "Senior Engineer");
    }

    #[tokio::test]
    async fn get_entity_fields_empty_for_unknown_entity() {
        let store = SqliteStore::open_in_memory().unwrap();
        let fields = store.get_entity_fields(E1).await.unwrap();
        assert!(fields.is_empty());
    }

    #[tokio::test]
    async fn list_undescribed_returns_only_null_descriptions() {
        let store = SqliteStore::open_in_memory().unwrap();
        store.write(&make_mem("m1", "k1", "w"), &[]).await.unwrap();
        store.write(&make_mem("m2", "k2", "w"), &[]).await.unwrap();
        store.write(&make_mem("m3", "k3", "w"), &[]).await.unwrap();

        // Describe one
        store.set_description("m1", "described").await.unwrap();

        let undescribed = store.list_undescribed(100).await.unwrap();
        assert_eq!(undescribed.len(), 2);
        let ids: Vec<&str> = undescribed.iter().map(|m| m.id.as_str()).collect();
        assert!(!ids.contains(&"m1"));
        assert!(ids.contains(&"m2"));
        assert!(ids.contains(&"m3"));
    }

    #[tokio::test]
    async fn list_undescribed_respects_limit() {
        let store = SqliteStore::open_in_memory().unwrap();
        for i in 0..5 {
            store
                .write(&make_mem(&format!("m{i}"), &format!("k{i}"), "w"), &[])
                .await
                .unwrap();
        }

        let undescribed = store.list_undescribed(2).await.unwrap();
        assert_eq!(undescribed.len(), 2);
    }

    // ── Co-retrieval index tests ────────────────────────────────────

    async fn insert_retrieval_event(store: &SqliteStore, memory_ids: &[&str]) {
        let ids_json = serde_json::to_string(&memory_ids).unwrap();
        let event = RetrievalEvent {
            query_hash: "test_hash".into(),
            timestamp: "2024-01-01T00:00:00Z".into(),
            memory_ids_json: ids_json,
            method: "cascade".into(),
            wing: None,
            question_type: None,
            session_id: None,
        };
        store.log_retrieval_event(&event).await.unwrap();
    }

    #[tokio::test]
    async fn rebuild_co_retrieval_index_from_empty() {
        let store = SqliteStore::open_in_memory().unwrap();
        let count = store.rebuild_co_retrieval_index().await.unwrap();
        assert_eq!(count, 0);
    }

    #[tokio::test]
    async fn read_pool_sees_committed_writes_immediately() {
        // The pool's one real hazard is stale reads: writes land on the write
        // connection, reads on separate reader connections. WAL readers take
        // the latest committed snapshot at read time, so a committed write must
        // be visible to the very next read.
        let tmp = tempfile::TempDir::new().unwrap();
        let store = SqliteStore::open(&tmp.path().join("memory.db")).unwrap();
        assert!(
            !store.readers.is_empty(),
            "file-backed read-write open should build a reader pool"
        );

        for i in 0..12 {
            let m = make_mem(&format!("m{i}"), &format!("k{i}"), "w");
            store.write(&m, &[]).await.unwrap();
            // Read straight back through the pool, before any other write.
            let got = store.get_memory(&format!("m{i}")).await.unwrap();
            assert!(
                got.is_some(),
                "write {i} not visible to the pooled reader immediately after commit"
            );
        }

        // Round-robin must cover every reader, not just the first.
        for _ in 0..(store.readers.len() * 3) {
            assert_eq!(store.list_wing_memories("w", 0.0).await.unwrap().len(), 12);
        }

        // A delete is equally visible.
        store.delete_memory_by_key("k0").await.unwrap();
        assert!(store.get_memory("m0").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn read_pool_can_be_disabled_and_memory_dbs_never_pool() {
        let tmp = tempfile::TempDir::new().unwrap();
        let off = SqliteStore::open_with_config(
            &tmp.path().join("off.db"),
            &SqliteStoreConfig {
                read_pool_size: Some(0),
                ..SqliteStoreConfig::default()
            },
        )
        .unwrap();
        assert!(off.readers.is_empty(), "size 0 must disable pooling");

        // 1 reader is pointless (nothing to interleave with) and is also off.
        let one = SqliteStore::open_with_config(
            &tmp.path().join("one.db"),
            &SqliteStoreConfig {
                read_pool_size: Some(1),
                ..SqliteStoreConfig::default()
            },
        )
        .unwrap();
        assert!(one.readers.is_empty(), "size 1 must disable pooling");

        // A second connection to ":memory:" would be a different database.
        let mem = SqliteStore::open_in_memory().unwrap();
        assert!(mem.readers.is_empty(), "in-memory must never pool");
        let m = make_mem("m1", "k1", "w");
        mem.write(&m, &[]).await.unwrap();
        assert!(mem.get_memory("m1").await.unwrap().is_some());
    }

    #[tokio::test]
    async fn projected_peers_match_full_rows_in_both_orders() {
        let store = SqliteStore::open_in_memory().unwrap();
        for (id, score, at, wing) in [
            ("x", 0.9, "2026-03-05 09:00:00", "other"),
            ("a", 0.6, "2026-03-01T09:00:00Z", "w"),
            ("b", 0.5, "2026-03-01T06:00:00-03:00", "w"),
            ("c", 0.9, "2026-01-01 12:00:00", "w"),
            ("d", 0.4, "2026-03-03 09:00:00", "w"),
        ] {
            let mut m = make_mem(id, id, wing);
            m.content = "paragraph ".repeat(6500);
            m.signal_score = score;
            m.created_at = Some(at.into());
            m.hall = (id != "b").then(|| "fact".to_owned());
            store.write_borrowed(&m, &[]).await.unwrap();
        }
        for cap in [Some(0), Some(1), Some(2), Some(64), None] {
            let full = match cap {
                Some(n) => store.list_wing_memories_capped("w", 0.5, n).await.unwrap(),
                None => store.list_wing_memories("w", 0.5).await.unwrap(),
            };
            let peers = store.fingerprint_peers("w", 0.5, cap).await.unwrap();
            assert_eq!(
                peers,
                full.into_iter()
                    .map(FingerprintPeer::from)
                    .collect::<Vec<_>>()
            );
        }
        let conn = store.conn();
        for (sql, index) in [
            (
                "SELECT id,hall,created_at FROM memories WHERE wing='w' AND signal_score>=0.5
              ORDER BY datetime(created_at) DESC, id DESC LIMIT 65",
                "COVERING INDEX idx_memories_wing_recency",
            ),
            (
                "SELECT id,summary_preview FROM episodes WHERE wing='w' AND ended_at>'2025'
              ORDER BY ended_at DESC, id LIMIT 1",
                "idx_episodes_wing_recent",
            ),
        ] {
            let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let plan = stmt
                .query_map([], |r| r.get::<_, String>(3))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
                .join(" ");
            assert!(
                plan.contains(index) && !plan.contains("TEMP B-TREE"),
                "{plan}"
            );
        }
    }

    #[tokio::test]
    async fn link_index_upgrade_preserves_votes_across_collisions_ties_and_nulls() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        {
            let db = SqliteStore::open(&path).unwrap();
            for id in ["a", "b", "c", "d", "e"] {
                db.write(&make_mem(id, id, "w"), &[]).await.unwrap();
            }
            db.conn().execute_batch(
                "DROP INDEX idx_fp_hash;
                 DROP INDEX idx_fp_wing_anchor_hall;
                 DROP INDEX idx_memories_wing_recency;
                 DROP INDEX idx_episodes_wing_recent;
                 CREATE INDEX idx_episodes_wing ON episodes(wing);
                 CREATE INDEX idx_memories_wing_recency ON memories(wing, datetime(created_at) DESC, id DESC);
                 CREATE INDEX idx_fp_wing_hash ON constellation_fingerprints(wing,fingerprint_hash);
                 CREATE INDEX idx_fp_wing_anchor_hall ON constellation_fingerprints(wing,anchor_hall);
                 INSERT INTO constellation_fingerprints
                     (id,fingerprint_hash,anchor_memory_id,target_memory_id,wing,anchor_hall,target_hall)
                 VALUES ('ab','hit','a','b','w','fact','fact'),
                        ('ab-copy','other','a','b','w','fact','advice'),
                        ('bc','other','b','c','w','fact',NULL),
                        ('ca','other','c','a','w',NULL,'fact'),
                        ('cd','hit','c','d','w','event','advice'),
                        ('de','hit','d','e','other','fact','fact'),
                        ('ae','other','a','e','w','event','event');"
            ).unwrap();
        }
        // A pair contributes just once even when the hash, both halls and
        // an independently stored copy all match. Ties sort by memory ID.
        for read_only in [true, false, false, true] {
            let db = SqliteStore::open_with_config(
                &path,
                &SqliteStoreConfig {
                    read_only,
                    ..Default::default()
                },
            )
            .unwrap();
            let hits = db
                .fingerprint_search("w", "fact", &["hit".into(), "hit".into()], 10)
                .await
                .unwrap();
            let scores: Vec<_> = hits.iter().map(|h| (h.id.as_str(), h.hits)).collect();
            assert_eq!(scores, [("c", 3), ("a", 2), ("b", 2), ("d", 1)]);
            if !read_only {
                let conn = db.conn();
                let partial: bool = conn
                    .query_row(
                        "SELECT partial FROM pragma_index_list('constellation_fingerprints')
                    WHERE name='idx_fp_wing_anchor_hall'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert!(partial);
                let columns: i64 = conn
                    .query_row(
                        "SELECT count(*) FROM pragma_index_info('idx_memories_wing_recency')",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(columns, 6);
                let check: String = conn
                    .query_row("PRAGMA integrity_check", [], |row| row.get(0))
                    .unwrap();
                assert_eq!(check, "ok");
            }
        }
    }

    #[tokio::test]
    async fn capped_wing_listing_is_bounded_and_recent_first() {
        let store = SqliteStore::open_in_memory().unwrap();
        for i in 0..10 {
            let mut m = make_mem(&format!("m{i}"), &format!("k{i}"), "w");
            // Explicit, strictly increasing timestamps so "most recent" is
            // unambiguous rather than resolved by the id tiebreak.
            m.created_at = Some(format!("2026-07-{:02} 12:00:00", i + 1));
            store.write(&m, &[]).await.unwrap();
        }

        let all = store.list_wing_memories("w", 0.0).await.unwrap();
        assert_eq!(all.len(), 10, "uncapped listing is unchanged");

        let capped = store.list_wing_memories_capped("w", 0.0, 3).await.unwrap();
        let ids: Vec<&str> = capped.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["m9", "m8", "m7"],
            "cap must retain the most RECENT peers; a signal-ordered cap was \
             measured to retain the oldest and change fingerprint_search output"
        );

        // Asking for more than exists is not an error and does not pad.
        let over = store.list_wing_memories_capped("w", 0.0, 50).await.unwrap();
        assert_eq!(over.len(), 10);
    }

    #[tokio::test]
    async fn fingerprint_cap_bounds_edges_written_per_memory() {
        use crate::ingest::{ingest_with, IngestConfig, IngestOpts};
        let store = SqliteStore::open_in_memory().unwrap();
        let config = IngestConfig {
            max_fingerprint_peers: Some(4),
            ..IngestConfig::default()
        };
        for i in 0..12 {
            ingest_with(
                &format!("{i:016x}"),
                &format!("note:{i}"),
                "a durable observation about the deployment region",
                "note",
                0.0,
                "private",
                &config,
                &store,
                IngestOpts::default(),
            )
            .await
            .unwrap();
        }

        // Unbounded pairing would give sum(0..12) = 66 edges; the cap holds
        // each write to at most 4, so the total is bounded by 12 * 4.
        let edges: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM constellation_fingerprints", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(
            edges <= 48,
            "cap=4 over 12 writes must bound edges to <=48, got {edges}"
        );
        assert!(edges > 0, "cap must not disable fingerprinting entirely");
    }

    #[tokio::test]
    async fn write_time_session_is_durable_idempotent_and_ranked() {
        let store = SqliteStore::open_in_memory().unwrap();
        store.write(&make_mem("m1", "k1", "w"), &[]).await.unwrap();
        store.write(&make_mem("m2", "k2", "w"), &[]).await.unwrap();

        assert_eq!(
            store
                .associate_memory_session("m1", "chat-a")
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            store
                .associate_memory_session("m2", "chat-a")
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            store
                .associate_memory_session("m2", "chat-a")
                .await
                .unwrap(),
            0,
            "replaying the same write must not inflate the pair"
        );
        let related = store.related_memories("m1", 10).await.unwrap();
        assert_eq!(related.len(), 1);
        assert_eq!(related[0].memory_id, "m2");
        assert_eq!(related[0].co_count, 1);

        // Rebuilding must preserve the write-time signal, not erase it.
        assert_eq!(store.rebuild_co_retrieval_index().await.unwrap(), 1);
        let rebuilt = store.related_memories("m1", 10).await.unwrap();
        assert_eq!(rebuilt[0].co_count, 1);

        let stored: i64 = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM memory_sessions WHERE session_id = 'chat-a'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stored, 2);
    }

    #[tokio::test]
    async fn rebuild_co_retrieval_index_single_event_no_pairs() {
        let store = SqliteStore::open_in_memory().unwrap();
        insert_retrieval_event(&store, &["m1"]).await;
        let count = store.rebuild_co_retrieval_index().await.unwrap();
        assert_eq!(count, 0, "single memory in event produces no pairs");
    }

    #[tokio::test]
    async fn rebuild_co_retrieval_index_pairs_from_one_event() {
        let store = SqliteStore::open_in_memory().unwrap();
        insert_retrieval_event(&store, &["m1", "m2", "m3"]).await;
        let count = store.rebuild_co_retrieval_index().await.unwrap();
        // 3 memories → C(3,2) = 3 pairs
        assert_eq!(count, 3);

        let related = store.related_memories("m1", 10).await.unwrap();
        assert_eq!(related.len(), 2);
        assert!(related.iter().all(|r| r.co_count == 1));
    }

    #[tokio::test]
    async fn rebuild_co_retrieval_index_aggregates_across_events() {
        let store = SqliteStore::open_in_memory().unwrap();
        insert_retrieval_event(&store, &["m1", "m2"]).await;
        insert_retrieval_event(&store, &["m1", "m2", "m3"]).await;
        let count = store.rebuild_co_retrieval_index().await.unwrap();
        // Event 1: (m1,m2). Event 2: (m1,m2),(m1,m3),(m2,m3). Unique pairs: 3.
        assert_eq!(count, 3);

        let related = store.related_memories("m1", 10).await.unwrap();
        // m2 co-occurred with m1 in both events → co_count=2
        let m2_entry = related.iter().find(|r| r.memory_id == "m2").unwrap();
        assert_eq!(m2_entry.co_count, 2);
        // m3 co-occurred with m1 in one event → co_count=1
        let m3_entry = related.iter().find(|r| r.memory_id == "m3").unwrap();
        assert_eq!(m3_entry.co_count, 1);
    }

    #[tokio::test]
    async fn rebuild_co_retrieval_index_normalizes_pair_order() {
        let store = SqliteStore::open_in_memory().unwrap();
        // Event has m2 before m1 — should still normalize to (m1, m2)
        insert_retrieval_event(&store, &["m2", "m1"]).await;
        let count = store.rebuild_co_retrieval_index().await.unwrap();
        assert_eq!(count, 1);

        // Query from either side should work
        let from_m1 = store.related_memories("m1", 10).await.unwrap();
        assert_eq!(from_m1.len(), 1);
        assert_eq!(from_m1[0].memory_id, "m2");

        let from_m2 = store.related_memories("m2", 10).await.unwrap();
        assert_eq!(from_m2.len(), 1);
        assert_eq!(from_m2[0].memory_id, "m1");
    }

    #[tokio::test]
    async fn rebuild_co_retrieval_index_idempotent() {
        let store = SqliteStore::open_in_memory().unwrap();
        insert_retrieval_event(&store, &["m1", "m2"]).await;

        let count1 = store.rebuild_co_retrieval_index().await.unwrap();
        let count2 = store.rebuild_co_retrieval_index().await.unwrap();
        assert_eq!(count1, count2, "rebuild should be idempotent");

        let related = store.related_memories("m1", 10).await.unwrap();
        assert_eq!(related[0].co_count, 1, "counts should not accumulate");
    }

    #[tokio::test]
    async fn related_memories_orders_by_co_count_desc() {
        let store = SqliteStore::open_in_memory().unwrap();
        // m1+m2 co-occur 3 times, m1+m3 once
        for _ in 0..3 {
            insert_retrieval_event(&store, &["m1", "m2"]).await;
        }
        insert_retrieval_event(&store, &["m1", "m3"]).await;
        store.rebuild_co_retrieval_index().await.unwrap();

        let related = store.related_memories("m1", 10).await.unwrap();
        assert_eq!(related.len(), 2);
        assert_eq!(related[0].memory_id, "m2");
        assert_eq!(related[0].co_count, 3);
        assert_eq!(related[1].memory_id, "m3");
        assert_eq!(related[1].co_count, 1);
    }

    #[tokio::test]
    async fn lift_suppresses_popularity_bias_where_raw_cocount_fails() {
        // The documented co-retrieval failure: a globally-popular memory
        // co-occurs with everything, so raw co_count ranks it top for every
        // seed (a generic blob crowds out specific associations).
        //
        // Scenario: "popular" appears in EVERY retrieval. Seed "A" is
        // specifically associated with "B" (they co-occur across several
        // A-specific retrievals) but B is otherwise rare. Distractors C..F
        // pad popular's global frequency.
        let store = SqliteStore::open_in_memory().unwrap();
        // A-specific sessions: A, B, popular co-occur (B is A's real associate).
        for _ in 0..4 {
            insert_retrieval_event(&store, &["A", "B", "popular"]).await;
        }
        // Many other sessions where "popular" co-occurs with unrelated memories
        // (this is what makes it globally popular but not A-specific).
        for other in ["C", "D", "E", "F", "G", "H"] {
            for _ in 0..4 {
                insert_retrieval_event(&store, &[other, "popular"]).await;
            }
        }
        store.rebuild_co_retrieval_index().await.unwrap();

        // Raw co_count: "popular" co-occurs with A 4 times, "B" with A 4 times —
        // a tie or popular-favored; popular is NOT suppressed.
        let raw = store.related_memories("A", 5).await.unwrap();
        let raw_top = &raw[0].memory_id;
        // popular appears among A's raw neighbors at full weight.
        assert!(
            raw.iter().any(|r| r.memory_id == "popular"),
            "popular should be a raw neighbor of A"
        );

        // Lift: B is specifically associated with A (low global occ), popular is
        // globally popular (huge occ) -> B outranks popular under lift.
        let rec = store.recommend_by_lift("A", 5, 1).await.unwrap();
        assert_eq!(
            rec[0].memory_id,
            "B",
            "lift should rank the A-specific memory B first, got {:?}",
            rec.iter()
                .map(|r| (&r.memory_id, r.lift))
                .collect::<Vec<_>>()
        );
        let b_lift = rec.iter().find(|r| r.memory_id == "B").unwrap().lift;
        let pop_lift = rec
            .iter()
            .find(|r| r.memory_id == "popular")
            .map(|r| r.lift)
            .unwrap_or(0.0);
        assert!(
            b_lift > pop_lift,
            "B's lift ({b_lift}) must exceed popular's ({pop_lift}) — popularity suppressed"
        );
        // The fix is real: raw put popular at/near the top; lift demotes it.
        assert!(
            raw_top == "popular" || raw_top == "B",
            "sanity: raw top is popular or B (co_count tie), got {raw_top}"
        );
    }

    #[tokio::test]
    async fn related_memories_respects_limit() {
        let store = SqliteStore::open_in_memory().unwrap();
        insert_retrieval_event(&store, &["m1", "m2", "m3", "m4", "m5", "m6"]).await;
        store.rebuild_co_retrieval_index().await.unwrap();

        let related = store.related_memories("m1", 2).await.unwrap();
        assert_eq!(related.len(), 2);
    }

    #[tokio::test]
    async fn related_memories_returns_empty_for_unknown_id() {
        let store = SqliteStore::open_in_memory().unwrap();
        insert_retrieval_event(&store, &["m1", "m2"]).await;
        store.rebuild_co_retrieval_index().await.unwrap();

        let related = store.related_memories("unknown", 10).await.unwrap();
        assert!(related.is_empty());
    }

    // ── Session retrieval tests ─────────────────────────────────────

    fn make_session_event(session: Option<&str>, ts: &str, ids: &[&str]) -> RetrievalEvent {
        RetrievalEvent {
            query_hash: "h".into(),
            timestamp: ts.into(),
            memory_ids_json: serde_json::to_string(&ids).unwrap(),
            method: "cascade".into(),
            wing: None,
            question_type: None,
            session_id: session.map(|s| s.into()),
        }
    }

    #[tokio::test]
    async fn log_event_with_session_id() {
        let store = SqliteStore::open_in_memory().unwrap();
        let event = make_session_event(Some("sess-1"), "2024-01-01T00:00:00Z", &["m1"]);
        store.log_retrieval_event(&event).await.unwrap();

        let conn = store.conn();
        let sid: Option<String> = conn
            .query_row(
                "SELECT session_id FROM retrieval_events LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(sid.as_deref(), Some("sess-1"));
    }

    #[tokio::test]
    async fn log_event_without_session_id_stores_null() {
        let store = SqliteStore::open_in_memory().unwrap();
        let event = make_session_event(None, "2024-01-01T00:00:00Z", &["m1"]);
        store.log_retrieval_event(&event).await.unwrap();

        let conn = store.conn();
        let sid: Option<String> = conn
            .query_row(
                "SELECT session_id FROM retrieval_events LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(sid.is_none());
    }

    #[tokio::test]
    async fn events_for_session_returns_only_matching() {
        let store = SqliteStore::open_in_memory().unwrap();
        for i in 0..3 {
            let e = make_session_event(Some("A"), &format!("2024-01-0{i}T00:00:00Z"), &["m1"]);
            store.log_retrieval_event(&e).await.unwrap();
        }
        for i in 0..2 {
            let e = make_session_event(Some("B"), &format!("2024-02-0{i}T00:00:00Z"), &["m2"]);
            store.log_retrieval_event(&e).await.unwrap();
        }

        let events = store.events_for_session("A", 100).await.unwrap();
        assert_eq!(events.len(), 3);
        assert!(events.iter().all(|e| e.session_id.as_deref() == Some("A")));
    }

    #[tokio::test]
    async fn events_for_session_orders_by_timestamp_asc() {
        let store = SqliteStore::open_in_memory().unwrap();
        // Insert out of order
        store
            .log_retrieval_event(&make_session_event(
                Some("S"),
                "2024-01-03T00:00:00Z",
                &["m1"],
            ))
            .await
            .unwrap();
        store
            .log_retrieval_event(&make_session_event(
                Some("S"),
                "2024-01-01T00:00:00Z",
                &["m2"],
            ))
            .await
            .unwrap();
        store
            .log_retrieval_event(&make_session_event(
                Some("S"),
                "2024-01-02T00:00:00Z",
                &["m3"],
            ))
            .await
            .unwrap();

        let events = store.events_for_session("S", 100).await.unwrap();
        assert_eq!(events.len(), 3);
        assert!(events[0].timestamp < events[1].timestamp);
        assert!(events[1].timestamp < events[2].timestamp);
    }

    #[tokio::test]
    async fn events_for_session_respects_limit() {
        let store = SqliteStore::open_in_memory().unwrap();
        for i in 0..5 {
            let e = make_session_event(Some("S"), &format!("2024-01-0{i}T00:00:00Z"), &["m1"]);
            store.log_retrieval_event(&e).await.unwrap();
        }

        let events = store.events_for_session("S", 2).await.unwrap();
        assert_eq!(events.len(), 2);
    }

    #[tokio::test]
    async fn events_for_session_returns_empty_for_unknown() {
        let store = SqliteStore::open_in_memory().unwrap();
        let e = make_session_event(Some("X"), "2024-01-01T00:00:00Z", &["m1"]);
        store.log_retrieval_event(&e).await.unwrap();

        let events = store.events_for_session("unknown", 100).await.unwrap();
        assert!(events.is_empty());
    }

    #[tokio::test]
    async fn memories_for_session_dedupes_across_events() {
        let store = SqliteStore::open_in_memory().unwrap();
        let e1 = make_session_event(Some("S"), "2024-01-01T00:00:00Z", &["m1", "m2"]);
        let e2 = make_session_event(Some("S"), "2024-01-02T00:00:00Z", &["m2", "m3"]);
        store.log_retrieval_event(&e1).await.unwrap();
        store.log_retrieval_event(&e2).await.unwrap();

        let mems = store.memories_for_session("S").await.unwrap();
        assert_eq!(mems.len(), 3, "m2 should appear only once");
        // m1, m2 from first event; m3 from second (m2 deduped)
        assert_eq!(mems, vec!["m1", "m2", "m3"]);
    }

    #[tokio::test]
    async fn memories_for_session_orders_by_first_seen() {
        let store = SqliteStore::open_in_memory().unwrap();
        let e1 = make_session_event(Some("S"), "2024-01-01T00:00:00Z", &["m1"]);
        let e2 = make_session_event(Some("S"), "2024-01-02T00:00:00Z", &["m2"]);
        store.log_retrieval_event(&e1).await.unwrap();
        store.log_retrieval_event(&e2).await.unwrap();

        let mems = store.memories_for_session("S").await.unwrap();
        assert_eq!(mems, vec!["m1", "m2"], "m1 should come before m2");
    }

    // ── WriteOutcome / content-hash dedup tests ─────────────────────

    #[tokio::test]
    async fn write_inserts_new_memory() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mem = Memory {
            id: "m1".into(),
            key: "k1".into(),
            content: "hello world".into(),
            wing: Some("w".into()),
            hall: Some("fact".into()),
            signal_score: 0.7,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        let outcome = store.write(&mem, &[]).await.unwrap();
        assert_eq!(outcome, WriteOutcome::Inserted);

        // Row exists with correct content_hash
        let conn = store.conn();
        let hash: String = conn
            .query_row(
                "SELECT content_hash FROM memories WHERE key = 'k1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let expected = blake3::hash(b"hello world").to_hex().to_string();
        assert_eq!(hash, expected);
    }

    #[tokio::test]
    async fn write_noop_on_identical_content_preserves_signal_score() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mem = Memory {
            id: "m1".into(),
            key: "k1".into(),
            content: "stable content".into(),
            wing: Some("w".into()),
            hall: Some("fact".into()),
            signal_score: 0.6,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        store.write(&mem, &[]).await.unwrap();

        // Reinforce to bump signal_score to 0.8
        store.reinforce_memory("k1", 0.2).await.unwrap();
        let after_reinforce: f64 = {
            let conn = store.conn();
            conn.query_row(
                "SELECT signal_score FROM memories WHERE key = 'k1'",
                [],
                |row| row.get(0),
            )
            .unwrap()
        };
        assert!((after_reinforce - 0.8).abs() < 0.01);

        // Re-write identical content (stale signal_score 0.6 in struct)
        let outcome = store.write(&mem, &[]).await.unwrap();
        assert_eq!(outcome, WriteOutcome::NoOp);

        // signal_score should still be 0.8
        let final_score: f64 = {
            let conn = store.conn();
            conn.query_row(
                "SELECT signal_score FROM memories WHERE key = 'k1'",
                [],
                |row| row.get(0),
            )
            .unwrap()
        };
        assert!(
            (final_score - 0.8).abs() < 0.01,
            "signal_score should be preserved at 0.8, got {final_score}"
        );
    }

    /// `set_hall` must report whether it actually changed anything, and must
    /// re-hash the fingerprints of the memory it changed and only those.
    ///
    /// Two comparisons carry the behaviour and neither is incidental: the
    /// `n == 0` early return is what makes an unknown id a `false` rather than
    /// a silent success, and the `anchor_id == id` test decides which SIDE of
    /// each fingerprint pair gets the new hall. Flip either and the stored
    /// fingerprint hash stops matching what `fingerprint_search` will look up,
    /// which is a routing failure no other test in this crate would notice.
    #[tokio::test]
    async fn set_hall_reports_whether_it_changed_a_row_and_rehashes_only_that_memory() {
        use crate::fingerprint::make_fingerprint_hash;
        let store = SqliteStore::open_in_memory().unwrap();
        let mem = |id: &str, key: &str, content: &str| Memory {
            id: id.into(),
            key: key.into(),
            content: content.into(),
            wing: Some("ops".into()),
            hall: Some("event".into()),
            signal_score: 0.9,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: Some("2026-08-19 03:00:00".into()),
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        let a = mem("id-a", "k-a", "The ledger export finished in 4471ms");
        let b = mem("id-b", "k-b", "The vault archive was verified overnight");
        store.write(&a, &[]).await.unwrap();
        let fp = Fingerprint {
            id: "fp-1".into(),
            hash: make_fingerprint_hash("event", "event", "ops", crate::TimeBucket::SameDay),
            anchor_memory_id: "id-a".into(),
            target_memory_id: "id-b".into(),
            wing: "ops".into(),
            anchor_hall: "event".into(),
            target_hall: "event".into(),
            time_delta_bucket: crate::TimeBucket::SameDay.as_str().into(),
        };
        // Fingerprints are written alongside the memory that completes the pair.
        store.write(&b, &[fp]).await.unwrap();

        // Unknown id changes nothing and says so.
        assert!(
            !store.set_hall("no-such-id", "fact").await.unwrap(),
            "an unknown id must report false, not silent success"
        );

        // Changing the ANCHOR side updates anchor_hall and leaves target_hall.
        assert!(store.set_hall("id-a", "fact").await.unwrap());
        let (ah, th, hash): (String, String, String) = {
            let conn = store.conn();
            conn.query_row(
                "SELECT anchor_hall, target_hall, fingerprint_hash FROM constellation_fingerprints WHERE id = 'fp-1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
        };
        assert_eq!(
            (ah.as_str(), th.as_str()),
            ("fact", "event"),
            "only the anchor side moves"
        );
        assert_eq!(
            hash,
            make_fingerprint_hash("fact", "event", "ops", crate::TimeBucket::SameDay),
            "the stored hash must equal the canonical hash of the stored fields"
        );

        // Changing the TARGET side moves the other half.
        assert!(store.set_hall("id-b", "advice").await.unwrap());
        let (ah, th, hash): (String, String, String) = {
            let conn = store.conn();
            conn.query_row(
                "SELECT anchor_hall, target_hall, fingerprint_hash FROM constellation_fingerprints WHERE id = 'fp-1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
        };
        assert_eq!((ah.as_str(), th.as_str()), ("fact", "advice"));
        assert_eq!(
            hash,
            make_fingerprint_hash("fact", "advice", "ops", crate::TimeBucket::SameDay)
        );
    }

    /// A repeated identical write does not touch `last_reinforced_at` — the
    /// half of the no-op contract the signal_score test does not cover, and
    /// the half a consumer keying on stable ids depends on knowing.
    ///
    /// Pins the seam rather than the wish: collapsing N occurrences into one
    /// memory is correct, but the collapse alone makes the memory *quieter*,
    /// not stronger. Reinforcement is a separate, explicit act, because only
    /// the caller can distinguish a re-occurrence from a replay.
    #[tokio::test]
    async fn write_noop_does_not_reinforce_so_the_caller_must_ask() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mem = Memory {
            id: "id-rep".into(),
            key: "k-rep".into(),
            content: "Started working in project Grocery Savers".into(),
            wing: Some("ops".into()),
            hall: Some("event".into()),
            signal_score: 0.6,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: Some("2026-08-19 03:00:00".into()),
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        assert_eq!(
            store.write(&mem, &[]).await.unwrap(),
            WriteOutcome::Inserted
        );

        let reinforced_at = |store: &SqliteStore| -> Option<String> {
            let conn = store.conn();
            conn.query_row(
                "SELECT last_reinforced_at FROM memories WHERE key = 'k-rep'",
                [],
                |row| row.get::<_, Option<String>>(0),
            )
            .unwrap()
        };
        assert!(
            reinforced_at(&store).is_none(),
            "precondition: never reinforced"
        );

        // The 2nd, 3rd, 25th occurrence of the same event.
        for _ in 0..3 {
            assert_eq!(store.write(&mem, &[]).await.unwrap(), WriteOutcome::NoOp);
        }
        assert!(
            reinforced_at(&store).is_none(),
            "a repeated write must NOT reinforce — the caller has to ask"
        );

        // Asking is what moves it.
        store.reinforce_memory("k-rep", 0.2).await.unwrap();
        assert!(
            reinforced_at(&store).is_some(),
            "explicit reinforce_memory sets last_reinforced_at"
        );
    }

    #[tokio::test]
    async fn write_noop_does_not_touch_updated_at() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mem = Memory {
            id: "m1".into(),
            key: "k1".into(),
            content: "stable".into(),
            wing: Some("w".into()),
            hall: Some("fact".into()),
            signal_score: 0.7,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        store.write(&mem, &[]).await.unwrap();

        let original_updated_at: Option<String> = {
            let conn = store.conn();
            conn.query_row(
                "SELECT updated_at FROM memories WHERE key = 'k1'",
                [],
                |row| row.get(0),
            )
            .unwrap()
        };

        // Sleep 1 second then re-write identical content
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let outcome = store.write(&mem, &[]).await.unwrap();
        assert_eq!(outcome, WriteOutcome::NoOp);

        let after_updated_at: Option<String> = {
            let conn = store.conn();
            conn.query_row(
                "SELECT updated_at FROM memories WHERE key = 'k1'",
                [],
                |row| row.get(0),
            )
            .unwrap()
        };
        assert_eq!(original_updated_at, after_updated_at);
    }

    #[tokio::test]
    async fn write_content_change_updates_in_place() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mem1 = Memory {
            id: "m1".into(),
            key: "k1".into(),
            content: "v1".into(),
            wing: Some("w".into()),
            hall: Some("fact".into()),
            signal_score: 0.7,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        store.write(&mem1, &[]).await.unwrap();

        let original_updated_at: Option<String> = {
            let conn = store.conn();
            conn.query_row(
                "SELECT updated_at FROM memories WHERE key = 'k1'",
                [],
                |row| row.get(0),
            )
            .unwrap()
        };

        tokio::time::sleep(std::time::Duration::from_secs(1)).await;

        let mem2 = Memory {
            id: "m2".into(),
            key: "k1".into(),
            content: "v2".into(),
            wing: Some("w".into()),
            hall: Some("fact".into()),
            signal_score: 0.9,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        let outcome = store.write(&mem2, &[]).await.unwrap();
        assert_eq!(outcome, WriteOutcome::ContentUpdated);

        let conn = store.conn();
        let (content, hash, updated_at): (String, String, Option<String>) = conn
            .query_row(
                "SELECT content, content_hash, updated_at FROM memories WHERE key = 'k1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(content, "v2");
        let expected_hash = blake3::hash(b"v2").to_hex().to_string();
        assert_eq!(hash, expected_hash);
        assert_ne!(updated_at, original_updated_at, "updated_at should advance");
    }

    #[tokio::test]
    async fn write_content_change_preserves_signal_score_and_other_fields() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mem = Memory {
            id: "m1".into(),
            key: "k1".into(),
            content: "original".into(),
            wing: Some("w".into()),
            hall: Some("fact".into()),
            signal_score: 0.5,
            visibility: "private".into(),
            source: Some("test_source".into()),
            device_id: None,
            confidence: 0.9,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        store.write(&mem, &[]).await.unwrap();

        // Reinforce to bump signal_score
        store.reinforce_memory("k1", 0.3).await.unwrap();

        // Write with new content but different signal_score/wing/hall in struct
        let mem2 = Memory {
            id: "m2".into(),
            key: "k1".into(),
            content: "updated content".into(),
            wing: Some("different_wing".into()),
            hall: Some("different_hall".into()),
            signal_score: 0.1, // caller passes stale/wrong score
            visibility: "public".into(),
            source: Some("new_source".into()),
            device_id: None,
            confidence: 0.5,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        let outcome = store.write(&mem2, &[]).await.unwrap();
        assert_eq!(outcome, WriteOutcome::ContentUpdated);

        let conn = store.conn();
        let (content, signal_score, wing, hall, visibility, source): (
            String,
            f64,
            Option<String>,
            Option<String>,
            String,
            Option<String>,
        ) = conn
            .query_row(
                "SELECT content, signal_score, wing, hall, visibility, source FROM memories WHERE key = 'k1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
            )
            .unwrap();
        assert_eq!(content, "updated content");
        // signal_score preserved: 0.5 + 0.3 = 0.8
        assert!(
            (signal_score - 0.8).abs() < 0.01,
            "signal_score should be preserved at 0.8, got {signal_score}"
        );
        // All other fields should be preserved from original insert
        assert_eq!(wing.as_deref(), Some("w"));
        assert_eq!(hall.as_deref(), Some("fact"));
        assert_eq!(visibility, "private");
        assert_eq!(source.as_deref(), Some("test_source"));
    }

    #[tokio::test]
    async fn write_null_hash_row_routes_correctly_noop() {
        let store = SqliteStore::open_in_memory().unwrap();
        // Insert a row with NULL content_hash (simulating pre-backfill state)
        {
            let conn = store.conn();
            conn.execute(
                "INSERT INTO memories (id, key, content, wing, hall, signal_score, visibility)
                 VALUES ('m1', 'k1', 'legacy content', 'w', 'fact', 0.7, 'private')",
                [],
            )
            .unwrap();
        }

        // Write identical content
        let mem = Memory {
            id: "m_new".into(),
            key: "k1".into(),
            content: "legacy content".into(),
            wing: Some("w".into()),
            hall: Some("fact".into()),
            signal_score: 0.5,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        let outcome = store.write(&mem, &[]).await.unwrap();
        assert_eq!(outcome, WriteOutcome::NoOp);

        // content_hash should now be populated (backfilled)
        let hash: Option<String> = {
            let conn = store.conn();
            conn.query_row(
                "SELECT content_hash FROM memories WHERE key = 'k1'",
                [],
                |row| row.get(0),
            )
            .unwrap()
        };
        assert!(hash.is_some(), "content_hash should be backfilled on NoOp");
        let expected = blake3::hash(b"legacy content").to_hex().to_string();
        assert_eq!(hash.unwrap(), expected);
    }

    #[tokio::test]
    async fn write_null_hash_row_with_different_content_updates() {
        let store = SqliteStore::open_in_memory().unwrap();
        // Insert a row with NULL content_hash
        {
            let conn = store.conn();
            conn.execute(
                "INSERT INTO memories (id, key, content, wing, hall, signal_score, visibility)
                 VALUES ('m1', 'k1', 'old content', 'w', 'fact', 0.7, 'private')",
                [],
            )
            .unwrap();
        }

        // Write different content
        let mem = Memory {
            id: "m_new".into(),
            key: "k1".into(),
            content: "new content".into(),
            wing: Some("w".into()),
            hall: Some("fact".into()),
            signal_score: 0.5,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        };
        let outcome = store.write(&mem, &[]).await.unwrap();
        assert_eq!(outcome, WriteOutcome::ContentUpdated);

        let conn = store.conn();
        let (content, hash): (String, String) = conn
            .query_row(
                "SELECT content, content_hash FROM memories WHERE key = 'k1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(content, "new content");
        let expected = blake3::hash(b"new content").to_hex().to_string();
        assert_eq!(hash, expected);
    }

    #[tokio::test]
    async fn backfill_content_hashes_populates_null_rows() {
        let store = SqliteStore::open_in_memory().unwrap();
        // Insert rows with NULL hashes via direct SQL
        {
            let conn = store.conn();
            for i in 1..=3 {
                conn.execute(
                    "INSERT INTO memories (id, key, content, wing, hall, signal_score, visibility)
                     VALUES (?1, ?2, ?3, 'w', 'fact', 0.5, 'private')",
                    params![format!("m{i}"), format!("k{i}"), format!("content {i}")],
                )
                .unwrap();
            }
        }

        let count = store.backfill_content_hashes().await.unwrap();
        assert_eq!(count, 3);

        // Verify all rows now have hashes
        let conn = store.conn();
        for i in 1..=3 {
            let hash: Option<String> = conn
                .query_row(
                    "SELECT content_hash FROM memories WHERE key = ?1",
                    params![format!("k{i}")],
                    |row| row.get(0),
                )
                .unwrap();
            let expected = blake3::hash(format!("content {i}").as_bytes())
                .to_hex()
                .to_string();
            assert_eq!(hash, Some(expected));
        }
    }

    #[tokio::test]
    async fn backfill_is_idempotent() {
        let store = SqliteStore::open_in_memory().unwrap();
        {
            let conn = store.conn();
            conn.execute(
                "INSERT INTO memories (id, key, content, wing, hall, signal_score, visibility)
                 VALUES ('m1', 'k1', 'hello', 'w', 'fact', 0.5, 'private')",
                [],
            )
            .unwrap();
        }

        let count1 = store.backfill_content_hashes().await.unwrap();
        assert_eq!(count1, 1);

        let count2 = store.backfill_content_hashes().await.unwrap();
        assert_eq!(count2, 0, "second backfill should find no NULL rows");
    }

    // ── Consolidation tests ────────────────────────────────────────

    fn insert_memory_with_key(store: &SqliteStore, key: &str, score: f64) {
        let conn = store.conn();
        conn.execute(
            "INSERT INTO memories (id, key, content, wing, hall, signal_score, visibility)
             VALUES (?1, ?2, ?3, 'w', 'fact', ?4, 'private')",
            params![format!("id_{key}"), key, format!("content of {key}"), score],
        )
        .unwrap();
    }

    fn score_of(store: &SqliteStore, key: &str) -> f64 {
        store
            .conn()
            .query_row(
                "SELECT signal_score FROM memories WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .unwrap()
    }

    #[tokio::test]
    async fn reinforce_batch_matches_per_key_and_clamps() {
        let store = SqliteStore::open_in_memory().unwrap();
        insert_memory_with_key(&store, "a", 0.30);
        insert_memory_with_key(&store, "b", 0.50);
        insert_memory_with_key(&store, "hot", 0.995); // near the 1.0 ceiling

        let n = store
            .reinforce_batch(
                &["a".into(), "b".into(), "hot".into(), "missing".into()],
                0.01,
                spectral_core::visibility::Visibility::Private,
            )
            .await
            .unwrap();

        // Only the three existing keys updated; the batch applies the SAME
        // MIN(score + 0.01, 1.0) nudge as the single-key path, clamping "hot".
        assert_eq!(n, 3, "only existing keys count toward the update total");
        assert!((score_of(&store, "a") - 0.31).abs() < 1e-9);
        assert!((score_of(&store, "b") - 0.51).abs() < 1e-9);
        assert!(
            (score_of(&store, "hot") - 1.0).abs() < 1e-9,
            "must clamp at 1.0"
        );

        // last_reinforced_at was stamped (decay clock reset) for a reinforced key.
        let stamped: Option<String> = store
            .conn()
            .query_row(
                "SELECT last_reinforced_at FROM memories WHERE key = 'a'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            stamped.is_some(),
            "batch reinforce must set last_reinforced_at"
        );

        // Empty batch is a no-op, not an error.
        assert_eq!(
            store
                .reinforce_batch(&[], 0.01, spectral_core::visibility::Visibility::Private)
                .await
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn reinforce_batch_chunks_past_the_param_ceiling() {
        // 2000 keys > SQLite's 999 bound-parameter limit on older builds — a
        // single IN-clause would error ("too many SQL variables"). Chunking must
        // apply the nudge to every existing key without error.
        let store = SqliteStore::open_in_memory().unwrap();
        for i in 0..2000 {
            insert_memory_with_key(&store, &format!("k{i}"), 0.20);
        }
        let keys: Vec<String> = (0..2000).map(|i| format!("k{i}")).collect();
        let updated = store
            .reinforce_batch(&keys, 0.01, spectral_core::visibility::Visibility::Private)
            .await
            .unwrap();
        assert_eq!(updated, 2000, "every key reinforced across chunks");
        assert!((score_of(&store, "k0") - 0.21).abs() < 1e-9);
        assert!((score_of(&store, "k1999") - 0.21).abs() < 1e-9);
    }

    #[tokio::test]
    async fn consolidate_into_basic() {
        let store = SqliteStore::open_in_memory().unwrap();
        insert_memory_with_key(&store, "source1", 0.3);
        insert_memory_with_key(&store, "source2", 0.4);
        insert_memory_with_key(&store, "target", 0.2);

        let result = store
            .consolidate_into(
                &["source1".into(), "source2".into()],
                "target",
                &ConsolidateOpts::default(),
            )
            .await
            .unwrap();

        assert_eq!(result.consolidated, vec!["source1", "source2"]);
        assert!(result.skipped.is_empty());
        // 0.2 + 0.3 + 0.4 = 0.9
        assert!((result.target_score_after - 0.9).abs() < 0.01);
    }

    #[tokio::test]
    async fn consolidate_into_idempotent() {
        let store = SqliteStore::open_in_memory().unwrap();
        insert_memory_with_key(&store, "src", 0.3);
        insert_memory_with_key(&store, "tgt", 0.2);

        let r1 = store
            .consolidate_into(&["src".into()], "tgt", &ConsolidateOpts::default())
            .await
            .unwrap();
        let r2 = store
            .consolidate_into(&["src".into()], "tgt", &ConsolidateOpts::default())
            .await
            .unwrap();

        assert_eq!(r1.consolidated, vec!["src"]);
        assert_eq!(r2.consolidated, vec!["src"]);
    }

    #[tokio::test]
    async fn consolidate_into_target_not_found() {
        let store = SqliteStore::open_in_memory().unwrap();
        insert_memory_with_key(&store, "src", 0.5);

        let err = store
            .consolidate_into(&["src".into()], "nonexistent", &ConsolidateOpts::default())
            .await;
        assert!(err.is_err());
        assert!(err.unwrap_err().to_string().contains("does not exist"));
    }

    #[tokio::test]
    async fn consolidate_into_skip_reasons() {
        let store = SqliteStore::open_in_memory().unwrap();
        insert_memory_with_key(&store, "src", 0.3);
        insert_memory_with_key(&store, "tgt1", 0.2);
        insert_memory_with_key(&store, "tgt2", 0.2);

        // Consolidate src into tgt1
        store
            .consolidate_into(&["src".into()], "tgt1", &ConsolidateOpts::default())
            .await
            .unwrap();

        // Try to consolidate src into tgt2 — should skip (already consolidated elsewhere)
        let result = store
            .consolidate_into(
                &["src".into(), "nonexistent".into(), "tgt2".into()],
                "tgt2",
                &ConsolidateOpts::default(),
            )
            .await
            .unwrap();

        assert!(result.consolidated.is_empty());
        assert_eq!(result.skipped.len(), 3);
        assert!(matches!(
            result.skipped[0].1,
            SkipReason::AlreadyConsolidatedElsewhere(_)
        ));
        assert!(matches!(result.skipped[1].1, SkipReason::SourceNotFound));
        assert!(matches!(
            result.skipped[2].1,
            SkipReason::SourceEqualsTarget
        ));
    }

    #[tokio::test]
    async fn consolidate_into_chain_flattening() {
        let store = SqliteStore::open_in_memory().unwrap();
        insert_memory_with_key(&store, "a", 0.1);
        insert_memory_with_key(&store, "b", 0.2);
        insert_memory_with_key(&store, "c", 0.3);

        // A→B
        store
            .consolidate_into(&["a".into()], "b", &ConsolidateOpts::default())
            .await
            .unwrap();

        // B→C should flatten A→C
        store
            .consolidate_into(&["b".into()], "c", &ConsolidateOpts::default())
            .await
            .unwrap();

        // list_consolidated for C should show both A and B
        let edges_c = store.list_consolidated(Some("c")).await.unwrap();
        let sources_c: Vec<&str> = edges_c.iter().map(|e| e.source_key.as_str()).collect();
        assert!(sources_c.contains(&"a"));
        assert!(sources_c.contains(&"b"));

        // Original A→B edge preserved for history
        let edges_b = store.list_consolidated(Some("b")).await.unwrap();
        let sources_b: Vec<&str> = edges_b.iter().map(|e| e.source_key.as_str()).collect();
        assert!(sources_b.contains(&"a"));
    }

    #[tokio::test]
    async fn consolidate_into_score_capped_at_one() {
        let store = SqliteStore::open_in_memory().unwrap();
        insert_memory_with_key(&store, "src", 0.9);
        insert_memory_with_key(&store, "tgt", 0.8);

        let result = store
            .consolidate_into(&["src".into()], "tgt", &ConsolidateOpts::default())
            .await
            .unwrap();

        assert!((result.target_score_after - 1.0).abs() < f64::EPSILON);
    }

    #[tokio::test]
    async fn list_unconsolidated_excludes_sources() {
        let store = SqliteStore::open_in_memory().unwrap();
        insert_memory_with_key(&store, "a", 0.5);
        insert_memory_with_key(&store, "b", 0.5);
        insert_memory_with_key(&store, "c", 0.5);

        store
            .consolidate_into(&["a".into()], "c", &ConsolidateOpts::default())
            .await
            .unwrap();

        let keys = store.list_unconsolidated(10).await.unwrap();
        assert!(keys.contains(&"b".to_string()));
        assert!(keys.contains(&"c".to_string()));
        assert!(!keys.contains(&"a".to_string()));
    }

    #[tokio::test]
    async fn consolidated_source_keys_returns_set() {
        let store = SqliteStore::open_in_memory().unwrap();
        insert_memory_with_key(&store, "a", 0.5);
        insert_memory_with_key(&store, "b", 0.5);
        insert_memory_with_key(&store, "c", 0.5);

        store
            .consolidate_into(&["a".into(), "b".into()], "c", &ConsolidateOpts::default())
            .await
            .unwrap();

        let sources = store.consolidated_source_keys().await.unwrap();
        assert!(sources.contains("a"));
        assert!(sources.contains("b"));
        assert!(!sources.contains("c"));
    }

    // ── FK CASCADE migration tests ───────────────────────────────────

    /// Helper: create a DB with the OLD schema (NO CASCADE on fingerprints/spectrogram)
    /// and insert deliberately orphaned rows.
    fn create_old_schema_db_with_orphans() -> Connection {
        let conn = Connection::open_in_memory().unwrap();

        // Disable FK enforcement so we can insert orphaned rows for testing
        conn.execute_batch("PRAGMA foreign_keys = OFF").unwrap();

        // Minimal memories table
        conn.execute_batch(
            "CREATE TABLE memories (
                id TEXT PRIMARY KEY,
                key TEXT NOT NULL UNIQUE,
                content TEXT NOT NULL,
                wing TEXT,
                hall TEXT,
                signal_score REAL DEFAULT 0.5,
                visibility TEXT NOT NULL DEFAULT 'private',
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                updated_at TEXT NOT NULL DEFAULT (datetime('now')),
                source TEXT DEFAULT NULL,
                device_id BLOB DEFAULT NULL,
                confidence REAL NOT NULL DEFAULT 1.0
            );
            CREATE TABLE constellation_fingerprints (
                id TEXT PRIMARY KEY,
                fingerprint_hash TEXT NOT NULL,
                anchor_memory_id TEXT NOT NULL,
                target_memory_id TEXT NOT NULL,
                wing TEXT,
                anchor_hall TEXT,
                target_hall TEXT,
                time_delta_bucket TEXT,
                created_at TEXT,
                FOREIGN KEY (anchor_memory_id) REFERENCES memories(id),
                FOREIGN KEY (target_memory_id) REFERENCES memories(id)
            );
            CREATE INDEX IF NOT EXISTS idx_fp_hash ON constellation_fingerprints(fingerprint_hash);
            CREATE INDEX IF NOT EXISTS idx_fp_wing_hash ON constellation_fingerprints(wing, fingerprint_hash);
            CREATE INDEX IF NOT EXISTS idx_fp_wing_anchor_hall ON constellation_fingerprints(wing, anchor_hall);
            CREATE INDEX IF NOT EXISTS idx_fp_wing_target_hall ON constellation_fingerprints(wing, target_hall);
            CREATE TABLE memory_spectrogram (
                memory_id TEXT PRIMARY KEY,
                entity_density REAL,
                action_type TEXT,
                decision_polarity REAL,
                causal_depth REAL,
                emotional_valence REAL,
                temporal_specificity REAL,
                novelty REAL,
                peak_dimensions TEXT,
                created_at TEXT DEFAULT (datetime('now')),
                FOREIGN KEY (memory_id) REFERENCES memories(id)
            );
            CREATE INDEX IF NOT EXISTS idx_spectrogram_action ON memory_spectrogram(action_type);
            CREATE TABLE memory_annotations (
                id TEXT PRIMARY KEY,
                memory_id TEXT NOT NULL,
                description TEXT NOT NULL,
                who TEXT NOT NULL,
                why TEXT NOT NULL,
                where_ TEXT,
                when_ TEXT NOT NULL,
                how TEXT NOT NULL,
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                FOREIGN KEY (memory_id) REFERENCES memories(id) ON DELETE CASCADE
            );
            CREATE TABLE consolidation_edges (
                source_key TEXT NOT NULL,
                target_key TEXT NOT NULL,
                consolidated_at TEXT NOT NULL DEFAULT (datetime('now')),
                PRIMARY KEY (source_key, target_key),
                FOREIGN KEY (source_key) REFERENCES memories(key) ON DELETE CASCADE
            );
            CREATE TABLE co_retrieval_pairs (
                memory_id_a TEXT NOT NULL,
                memory_id_b TEXT NOT NULL,
                co_count INTEGER NOT NULL DEFAULT 0,
                last_updated TEXT NOT NULL,
                PRIMARY KEY (memory_id_a, memory_id_b)
            );",
        )
        .unwrap();

        // Insert 2 valid memories
        conn.execute_batch(
            "INSERT INTO memories (id, key, content) VALUES ('m1', 'k1', 'valid memory 1');
             INSERT INTO memories (id, key, content) VALUES ('m2', 'k2', 'valid memory 2');",
        )
        .unwrap();

        // Insert valid fingerprints (both anchored to existing memories)
        conn.execute_batch(
            "INSERT INTO constellation_fingerprints (id, fingerprint_hash, anchor_memory_id, target_memory_id)
             VALUES ('fp1', 'hash1', 'm1', 'm2');
             INSERT INTO constellation_fingerprints (id, fingerprint_hash, anchor_memory_id, target_memory_id)
             VALUES ('fp2', 'hash2', 'm2', 'm1');",
        )
        .unwrap();

        // Insert ORPHANED fingerprints (reference non-existent memories)
        conn.execute_batch(
            "INSERT INTO constellation_fingerprints (id, fingerprint_hash, anchor_memory_id, target_memory_id)
             VALUES ('fp_orphan1', 'hash3', 'DELETED_M', 'm1');
             INSERT INTO constellation_fingerprints (id, fingerprint_hash, anchor_memory_id, target_memory_id)
             VALUES ('fp_orphan2', 'hash4', 'm1', 'DELETED_M');
             INSERT INTO constellation_fingerprints (id, fingerprint_hash, anchor_memory_id, target_memory_id)
             VALUES ('fp_orphan3', 'hash5', 'GONE_A', 'GONE_B');",
        )
        .unwrap();

        // Insert valid spectrogram row
        conn.execute_batch(
            "INSERT INTO memory_spectrogram (memory_id, entity_density) VALUES ('m1', 0.5)",
        )
        .unwrap();

        // Insert ORPHANED spectrogram row
        conn.execute_batch(
            "INSERT INTO memory_spectrogram (memory_id, entity_density) VALUES ('DELETED_M', 0.8)",
        )
        .unwrap();

        conn
    }

    #[test]
    fn fk_cascade_migration_removes_orphans() {
        let conn = create_old_schema_db_with_orphans();

        // Pre-migration: 5 fingerprints (2 valid + 3 orphans), 2 spectrograms (1 valid + 1 orphan)
        let fp_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM constellation_fingerprints", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(fp_count, 5, "pre-migration: 5 fingerprints");

        let spec_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM memory_spectrogram", [], |r| r.get(0))
            .unwrap();
        assert_eq!(spec_count, 2, "pre-migration: 2 spectrograms");

        // Run migration
        SqliteStore::migrate_fk_cascade(&conn).unwrap();

        // Post-migration: orphans removed
        let fp_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM constellation_fingerprints", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            fp_count, 2,
            "post-migration: only 2 valid fingerprints remain"
        );

        let spec_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM memory_spectrogram", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            spec_count, 1,
            "post-migration: only 1 valid spectrogram remains"
        );
    }

    #[test]
    fn fk_cascade_migration_surviving_rows_intact() {
        let conn = create_old_schema_db_with_orphans();
        SqliteStore::migrate_fk_cascade(&conn).unwrap();

        // Valid fingerprints still present with correct data
        let hash: String = conn
            .query_row(
                "SELECT fingerprint_hash FROM constellation_fingerprints WHERE id = 'fp1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hash, "hash1");

        // Valid spectrogram still present
        let density: f64 = conn
            .query_row(
                "SELECT entity_density FROM memory_spectrogram WHERE memory_id = 'm1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!((density - 0.5).abs() < 0.001);
    }

    #[test]
    fn fk_cascade_migration_foreign_key_check_clean() {
        let conn = create_old_schema_db_with_orphans();
        SqliteStore::migrate_fk_cascade(&conn).unwrap();

        // PRAGMA foreign_key_check should return 0 violations
        let violations: i64 = conn
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(violations, 0, "no FK violations after migration");
    }

    #[test]
    fn fk_cascade_active_after_migration() {
        let conn = create_old_schema_db_with_orphans();
        SqliteStore::migrate_fk_cascade(&conn).unwrap();

        // Enable FK enforcement to test CASCADE behavior
        conn.execute_batch("PRAGMA foreign_keys = ON").unwrap();

        // Delete parent memory m1 — its fingerprints and spectrogram should cascade-delete
        conn.execute("DELETE FROM memories WHERE id = 'm1'", [])
            .unwrap();

        // fp1 (anchor=m1, target=m2) and fp2 (anchor=m2, target=m1) should both be gone
        // because m1 is referenced as anchor in fp1 and target in fp2
        let fp_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM constellation_fingerprints", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            fp_count, 0,
            "CASCADE deleted both fingerprints referencing m1"
        );

        // Spectrogram for m1 should be gone
        let spec_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM memory_spectrogram", [], |r| r.get(0))
            .unwrap();
        assert_eq!(spec_count, 0, "CASCADE deleted spectrogram for m1");
    }

    #[test]
    fn fk_cascade_migration_idempotent() {
        let conn = create_old_schema_db_with_orphans();

        // Run migration twice
        SqliteStore::migrate_fk_cascade(&conn).unwrap();
        SqliteStore::migrate_fk_cascade(&conn).unwrap(); // second run: no-op

        // Still 2 valid fingerprints
        let fp_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM constellation_fingerprints", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(fp_count, 2);

        // Still 1 valid spectrogram
        let spec_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM memory_spectrogram", [], |r| r.get(0))
            .unwrap();
        assert_eq!(spec_count, 1);

        // FK check still clean
        let violations: i64 = conn
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(violations, 0);
    }

    #[test]
    fn fk_cascade_ddl_contains_cascade_after_migration() {
        let conn = create_old_schema_db_with_orphans();
        SqliteStore::migrate_fk_cascade(&conn).unwrap();

        // Verify the DDL now contains ON DELETE CASCADE
        let fp_ddl: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='constellation_fingerprints'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let fp_lower = fp_ddl.to_lowercase();
        assert!(
            fp_lower.contains("on delete cascade"),
            "fingerprints DDL should contain CASCADE: {fp_ddl}"
        );

        let spec_ddl: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='memory_spectrogram'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let spec_lower = spec_ddl.to_lowercase();
        assert!(
            spec_lower.contains("on delete cascade"),
            "spectrogram DDL should contain CASCADE: {spec_ddl}"
        );
    }

    #[test]
    fn audit_fk_orphans_reports_orphans() {
        let conn = create_old_schema_db_with_orphans();

        // Before migration, audit should find orphans
        let results = SqliteStore::audit_fk_orphans(&conn).unwrap();
        let anchor_orphans = results
            .iter()
            .find(|(desc, _)| desc.contains("anchor_memory_id"))
            .unwrap()
            .1;
        assert!(anchor_orphans > 0, "should find orphaned anchor references");
    }

    #[test]
    fn audit_fk_orphans_clean_after_migration() {
        let conn = create_old_schema_db_with_orphans();
        SqliteStore::migrate_fk_cascade(&conn).unwrap();

        // After migration, all FK orphan counts should be 0
        let results = SqliteStore::audit_fk_orphans(&conn).unwrap();
        for (desc, count) in &results {
            assert_eq!(*count, 0, "orphans remain on: {desc}");
        }
    }

    fn r7_mem(i: usize, content: &str) -> Memory {
        Memory {
            id: format!("r7-id-{i}"),
            key: format!("r7-key-{i}"),
            content: content.to_string(),
            wing: Some(
                if i.is_multiple_of(2) {
                    "wing-a"
                } else {
                    "wing-b"
                }
                .to_string(),
            ),
            hall: Some("fact".to_string()),
            signal_score: 0.7,
            visibility: "private".to_string(),
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        }
    }

    /// R7 parity pin: one batched transaction produces byte-identical rows and
    /// identical outcomes to sequential per-event writes.
    #[tokio::test]
    async fn write_batch_matches_sequential_writes() {
        let seq = SqliteStore::open_in_memory().unwrap();
        let bat = SqliteStore::open_in_memory().unwrap();

        let items: Vec<(Memory, Vec<Fingerprint>)> = (0..25)
            .map(|i| {
                let m = r7_mem(i, &format!("the deploy pipeline record {i} was reviewed"));
                let fps = if i % 5 == 0 {
                    vec![Fingerprint {
                        id: format!("fp-{i}"),
                        hash: format!("hash-{i}"),
                        anchor_memory_id: format!("r7-id-{i}"),
                        target_memory_id: "r7-id-0".to_string(),
                        wing: "wing-a".to_string(),
                        anchor_hall: "fact".to_string(),
                        target_hall: "fact".to_string(),
                        time_delta_bucket: "same_day".to_string(),
                    }]
                } else {
                    Vec::new()
                };
                (m, fps)
            })
            .collect();

        let mut seq_outcomes = Vec::new();
        for (m, f) in &items {
            seq_outcomes.push(seq.write(m, f).await.unwrap());
        }
        let bat_outcomes = bat.write_batch(&items).await.unwrap();
        assert_eq!(seq_outcomes, bat_outcomes);

        let ids: Vec<String> = items.iter().map(|(m, _)| m.id.clone()).collect();
        let seq_rows = seq.fetch_by_ids(&ids).await.unwrap();
        let bat_rows = bat.fetch_by_ids(&ids).await.unwrap();
        assert_eq!(seq_rows.len(), 25);
        assert_eq!(bat_rows.len(), 25);
        for (a, b) in seq_rows.iter().zip(&bat_rows) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.key, b.key);
            assert_eq!(a.content, b.content);
            assert_eq!(a.wing, b.wing);
            assert_eq!(a.hall, b.hall);
            assert_eq!(a.content_hash, b.content_hash);
            assert_eq!(a.signal_score, b.signal_score);
            assert_eq!(a.visibility, b.visibility);
        }
    }

    /// Probes inside the batch transaction see earlier writes of the same
    /// batch, so intra-batch duplicate keys behave exactly as sequential
    /// writes: insert, then no-op on same content, then content-update.
    #[tokio::test]
    async fn write_batch_intra_batch_duplicates_behave_sequentially() {
        let store = SqliteStore::open_in_memory().unwrap();
        let a = r7_mem(1, "the incident retrospective covered rollback steps");
        let mut same = a.clone();
        same.id = "r7-id-1b".to_string();
        let mut changed = a.clone();
        changed.id = "r7-id-1c".to_string();
        changed.content = "the incident retrospective was rescheduled".to_string();

        let out = store
            .write_batch(&[(a, Vec::new()), (same, Vec::new()), (changed, Vec::new())])
            .await
            .unwrap();
        assert_eq!(
            out,
            vec![
                WriteOutcome::Inserted,
                WriteOutcome::NoOp,
                WriteOutcome::ContentUpdated
            ]
        );
    }

    #[tokio::test]
    async fn write_batch_rejects_a_narrower_label_and_rolls_back_earlier_rows() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mut original = r7_mem(1, "shared project update");
        original.visibility = "team".into();
        store.write(&original, &[]).await.unwrap();
        for label in ["private", "unknown", "Public"] {
            let first = r7_mem(2, "earlier event");
            let mut edit = original.clone();
            edit.visibility = label.into();
            edit.content = "restricted replacement".into();
            let items = [(first.clone(), Vec::new()), (edit, Vec::new())];
            let err = store.write_batch(&items).await.unwrap_err();
            assert!(err.to_string().contains("wider visibility"));
            assert!(store.get_memory(&first.id).await.unwrap().is_none());
            let row = store.get_memory(&original.id).await.unwrap().unwrap();
            assert_eq!(row.content, original.content);
            assert_eq!(row.visibility, original.visibility);
        }
    }

    /// End-to-end parity: `ingest_batch_with` produces the same rows and
    /// outcomes as a loop of `ingest_with` over the same inputs.
    #[tokio::test]
    async fn ingest_batch_matches_sequential_ingest() {
        use crate::ingest::{ingest_batch_with, ingest_with, IngestConfig, IngestItem, IngestOpts};

        let config = IngestConfig::default();
        let seq = SqliteStore::open_in_memory().unwrap();
        let bat = SqliteStore::open_in_memory().unwrap();

        let contents: Vec<String> = (0..12)
            .map(|i| {
                format!("the capacity forecast for sprint {i} was approved by the platform team")
            })
            .collect();

        let mut seq_results = Vec::new();
        for (i, c) in contents.iter().enumerate() {
            seq_results.push(
                ingest_with(
                    &format!("ing-id-{i}"),
                    &format!("ing-key-{i}"),
                    c,
                    "core",
                    0.0,
                    "private",
                    &config,
                    &seq,
                    IngestOpts::default(),
                )
                .await
                .unwrap(),
            );
        }

        let items = contents
            .iter()
            .enumerate()
            .map(|(i, c)| IngestItem {
                id: format!("ing-id-{i}"),
                key: format!("ing-key-{i}"),
                content: c.clone(),
                category: "core".to_string(),
                visibility: "private".to_string(),
                opts: IngestOpts::default(),
            })
            .collect();
        let bat_results = ingest_batch_with(items, &config, &bat).await.unwrap();

        assert_eq!(seq_results.len(), bat_results.len());
        for (a, b) in seq_results.iter().zip(&bat_results) {
            assert_eq!(a.write_outcome, b.write_outcome);
            assert_eq!(a.memory.key, b.memory.key);
            assert_eq!(a.memory.wing, b.memory.wing);
            assert_eq!(a.memory.hall, b.memory.hall);
            assert_eq!(a.memory.signal_score, b.memory.signal_score);
            assert_eq!(a.memory.episode_id, b.memory.episode_id);
        }

        // The ONE documented divergence, pinned: batch members do not
        // fingerprint-pair with each other (peers are read before any member
        // is written), while sequential ingest pairs item N against items
        // 1..N-1. On an empty store all pairing is intra-batch, so batch
        // yields zero fingerprints and sequential yields at least one.
        let seq_fps: usize = seq_results.iter().map(|r| r.fingerprints.len()).sum();
        let bat_fps: usize = bat_results.iter().map(|r| r.fingerprints.len()).sum();
        assert!(seq_fps > 0, "sequential must pair against earlier items");
        assert_eq!(bat_fps, 0, "intra-batch pairing must not happen");
    }

    // ── R16: SQL-level bm25 tiebreak ───────────────────────────────
    //
    // Both tests construct a GENUINE bm25 tie (byte-identical content,
    // single-token keys ⇒ identical doclen and identical term frequencies)
    // and assert which row survives `LIMIT 1`. The two ids are literals
    // chosen at authoring time so that the LEXICOGRAPHICALLY LARGER id is
    // inserted FIRST: a plan that emits scan (rowid) order returns
    // `ffffffffffffff01`, and only the `, m.id` tiebreak returns
    // `0000000000000001`. Nothing is computed at runtime, so the assertion
    // cannot pass under both orderings.

    /// Insert a row straight into `memories` (fires the FTS sync triggers)
    /// with a caller-chosen literal id.
    fn insert_tie_row(store: &SqliteStore, id: &str, key: &str, content: &str) {
        let conn = store.conn();
        conn.execute(
            "INSERT INTO memories (id, key, content, wing, hall, signal_score, visibility)
             VALUES (?1, ?2, ?3, 'w', 'fact', 0.5, 'private')",
            params![id, key, content],
        )
        .unwrap();
    }

    const TIE_ID_HIGH: &str = "ffffffffffffff01";
    const TIE_ID_LOW: &str = "0000000000000001";

    #[tokio::test]
    async fn fts_tie_is_broken_by_memory_id_default_path() {
        let store = SqliteStore::open_in_memory().unwrap();
        assert!(!store.fusion, "this test must cover the non-fusion default");

        // High id first, so insertion/rowid order disagrees with id order.
        insert_tie_row(&store, TIE_ID_HIGH, "zulu", "shared tie content");
        insert_tie_row(&store, TIE_ID_LOW, "alfa", "shared tie content");
        insert_tie_row(&store, "8888888888888888", "mike", "unrelated filler text");

        let words = vec!["shared".to_string(), "tie".to_string()];

        // The tie is real: both rows match and both are returned at k=2.
        let both = store.fts_search(&words, 2).await.unwrap();
        assert_eq!(both.len(), 2, "both tied rows must match the query");
        let mut ids: Vec<&str> = both.iter().map(|h| h.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![TIE_ID_LOW, TIE_ID_HIGH]);

        // The LIMIT boundary is decided by our SQL, not by the query plan.
        let top = store.fts_search(&words, 1).await.unwrap();
        assert_eq!(top.len(), 1);
        assert_eq!(
            top[0].id, TIE_ID_LOW,
            "LIMIT-1 winner of a bm25 tie must be the lexicographically \
             smallest memory id, not whatever the query plan emits first"
        );
    }

    #[tokio::test]
    async fn fts_tie_is_broken_by_memory_id_fusion_path() {
        // Fusion needs a real file: `ensure_fusion_index` builds
        // `memories_fts_raw` and its sync triggers at open.
        let dir = tempfile::tempdir().unwrap();
        let cfg = SqliteStoreConfig {
            fts_fusion: true,
            ..Default::default()
        };
        let store = SqliteStore::open_with_config(&dir.path().join("memory.db"), &cfg).unwrap();
        assert!(store.fusion, "this test must cover the fusion path");

        insert_tie_row(&store, TIE_ID_HIGH, "zulu", "shared tie content");
        insert_tie_row(&store, TIE_ID_LOW, "alfa", "shared tie content");
        insert_tie_row(&store, "8888888888888888", "mike", "unrelated filler text");

        let words = vec!["shared".to_string(), "tie".to_string()];

        let both = store.fts_search(&words, 2).await.unwrap();
        assert_eq!(both.len(), 2, "both tied rows must match the query");

        // Each fusion channel's ORDER BY produces the rank that feeds RRF, so
        // an untiebroken channel silently perturbs the fused score. Pin the
        // fused winner.
        let top = store.fts_search(&words, 1).await.unwrap();
        assert_eq!(top.len(), 1);
        assert_eq!(
            top[0].id, TIE_ID_LOW,
            "fusion channel ranks must be tiebroken by memory id before RRF"
        );
    }

    // ── R17/R18: tiebreaks on the remaining ORDER BY … LIMIT sites ──
    //
    // Unlike the R16 tests, one adversarial insertion order is NOT enough
    // here: measured on this build, tied-key emission order differs by plan
    // (an index scan emits rowid-DESC ties, a temp sort emits insertion
    // order), so a single arrangement can coincide with the pinned winner.
    // Each test therefore runs BOTH insertion orders on independent stores
    // and asserts the same winner: any untiebroken plan whose tie order
    // tracks insertion/rowid must fail one of the two arrangements.
    // Three tests pin the three severity classes of the family — a DELETE
    // boundary, a guaranteed tie block (signal_score defaults to 0.5), and a
    // LIMIT-1 single pick. The other sites carry the identical clause shape.

    /// Insert a row with a caller-chosen id, created_at, and source, for
    /// exercising time-ordered ties.
    fn insert_timed_row(store: &SqliteStore, id: &str, key: &str, created_at: &str, source: &str) {
        let conn = store.conn();
        conn.execute(
            "INSERT INTO memories (id, key, content, wing, hall, signal_score, visibility,
                                   created_at, source)
             VALUES (?1, ?2, 'timed tie content', 'w', 'fact', 0.5, 'private', ?3, ?4)",
            params![id, key, created_at, source],
        )
        .unwrap();
    }

    #[tokio::test]
    async fn r18_prune_delete_tie_is_broken_by_id() {
        let ts = "2026-01-01 12:00:00";
        // Which row is DESTROYED must be decided by our SQL, not the query
        // plan: the `id DESC` tiebreak keeps the largest id in both
        // insertion orders. The `drop_index` arm matters: with
        // `idx_memories_wing_recency` present the planner's index walk
        // happens to emit ties in `id DESC` order anyway (the index's own
        // trailing key), so only the sorter plan can distinguish the pinned
        // clause from planner luck.
        for drop_index in [false, true] {
            for order in [[TIE_ID_LOW, TIE_ID_HIGH], [TIE_ID_HIGH, TIE_ID_LOW]] {
                let store = SqliteStore::open_in_memory().unwrap();
                if drop_index {
                    store
                        .conn()
                        .execute("DROP INDEX idx_memories_wing_recency", [])
                        .unwrap();
                }
                for (i, id) in order.iter().enumerate() {
                    insert_timed_row(&store, id, &format!("key-{i}"), ts, "src");
                }

                let deleted = store
                    .prune_wing_keeping_recent_per_source("w", 1)
                    .await
                    .unwrap();
                assert_eq!(deleted, 1, "exactly one of the tied pair must be pruned");

                let survivor: String = {
                    let conn = store.conn();
                    conn.query_row("SELECT id FROM memories", [], |r| r.get(0))
                        .unwrap()
                };
                assert_eq!(
                    survivor, TIE_ID_HIGH,
                    "the survivor of a same-second prune tie must be the largest \
                     id regardless of plan (inserted {order:?}, dropped index: \
                     {drop_index})"
                );
            }
        }
    }

    #[tokio::test]
    async fn r17_signal_score_tie_is_broken_by_id() {
        // signal_score defaults to 0.5, so the LIMIT boundary sits inside a
        // tie block BY CONSTRUCTION (R17).
        for order in [[TIE_ID_LOW, TIE_ID_HIGH], [TIE_ID_HIGH, TIE_ID_LOW]] {
            let store = SqliteStore::open_in_memory().unwrap();
            for (i, id) in order.iter().enumerate() {
                insert_tie_row(&store, id, &format!("key-{i}"), "shared tie content");
            }

            let top = store.list_memories_by_signal(0.0, 1).await.unwrap();
            assert_eq!(top.len(), 1);
            assert_eq!(
                top[0].id, TIE_ID_LOW,
                "LIMIT-1 winner of a signal_score tie must be the smallest \
                 id in either insertion order (inserted {order:?})"
            );
        }
    }

    #[tokio::test]
    async fn r18_episode_ended_at_tie_is_broken_by_id() {
        let make = |id: &str| Episode {
            id: id.into(),
            started_at: "2026-01-01 10:00:00".into(),
            ended_at: "2026-01-01 10:30:00".into(),
            memory_count: 1,
            wing: "w".into(),
            summary_preview: None,
        };
        for order in [["aa-episode", "zz-episode"], ["zz-episode", "aa-episode"]] {
            let store = SqliteStore::open_in_memory().unwrap();
            for id in order {
                store.write_episode(&make(id)).await.unwrap();
            }

            let recent = store
                .find_recent_episode(
                    "w",
                    "2026-01-01 00:00:00",
                    spectral_core::visibility::Visibility::Private,
                )
                .await
                .unwrap()
                .expect("an episode matches");
            assert_eq!(
                recent.id, "aa-episode",
                "a LIMIT-1 pick between episodes tied on ended_at must be \
                 pinned in either insertion order (inserted {order:?})"
            );

            let listed = store.list_episodes(None, 1).await.unwrap();
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].id, "aa-episode");
        }
    }
}

#[cfg(test)]
mod bitemporal_tests {
    use super::*;

    fn mem(key: &str, content: &str) -> Memory {
        Memory {
            id: format!("id-{key}"),
            key: key.to_string(),
            content: content.to_string(),
            wing: Some("general".into()),
            hall: Some("fact".into()),
            signal_score: 0.5,
            visibility: "private".into(),
            source: None,
            device_id: None,
            confidence: 1.0,
            // Explicit: these facts were recorded in January, so asking
            // "what was true in May" is a coherent question about them. A row
            // ingested today was genuinely NOT in the brain last May, and
            // COALESCE(valid_from, created_at) is right to hide it.
            created_at: Some("2026-01-01T00:00:00Z".into()),
            last_reinforced_at: None,
            episode_id: None,
            compaction_tier: None,
            declarative_density: None,
            description: None,
            description_generated_at: None,
            content_hash: None,
            source_brain_id: None,
            signature: None,
        }
    }

    /// The G1 claim, stated as a test: recall is a function of what the brain
    /// contained at an instant, not of what it contains now.
    #[tokio::test]
    async fn what_would_we_have_answered_then() {
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .write(&mem("fact:role", "I work at Acme"), &[])
            .await
            .unwrap();

        // True until 2026-06-01, then not.
        assert!(store
            .invalidate_at("fact:role", "2026-06-01T00:00:00Z")
            .unwrap());

        let before = store.keys_as_of("2026-05-01T00:00:00Z").unwrap();
        let after = store.keys_as_of("2026-07-01T00:00:00Z").unwrap();

        assert!(
            before.contains(&"fact:role".to_string()),
            "must be visible before invalidation"
        );
        assert!(
            !after.contains(&"fact:role".to_string()),
            "must be invisible after"
        );
    }

    #[tokio::test]
    async fn invalidation_never_deletes() {
        let store = SqliteStore::open_in_memory().unwrap();
        store.write(&mem("fact:x", "some fact"), &[]).await.unwrap();
        store
            .invalidate_at("fact:x", "2020-01-01T00:00:00Z")
            .unwrap();

        // Gone from the present...
        assert!(!store
            .keys_as_of("2026-01-01T00:00:00Z")
            .unwrap()
            .contains(&"fact:x".to_string()));
        // ...but the row is still there, which is the whole point.
        assert!(
            store.get_memory("id-fact:x").await.unwrap().is_some(),
            "row must survive invalidation"
        );
        let (_, to) = store.validity_of("fact:x").unwrap().expect("validity row");
        assert_eq!(to, "2020-01-01T00:00:00Z");
    }

    #[tokio::test]
    async fn fresh_rows_use_the_sentinel_not_null() {
        // A NULL would force `IS NULL OR ...` predicates, which cannot use an
        // index. The sentinel is what keeps validity a range comparison.
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .write(&mem("fact:y", "still true"), &[])
            .await
            .unwrap();
        let (_, to) = store.validity_of("fact:y").unwrap().expect("validity row");
        assert_eq!(to, VALID_TO_SENTINEL);
        assert!(
            store
                .keys_as_of("2999-01-01T00:00:00Z")
                .unwrap()
                .contains(&"fact:y".to_string()),
            "sentinel must outlast any realistic query instant"
        );
    }

    #[tokio::test]
    async fn the_window_is_half_open() {
        // Adjacent versions of a fact must never both match at the boundary.
        let store = SqliteStore::open_in_memory().unwrap();
        store.write(&mem("fact:z", "v1"), &[]).await.unwrap();
        let cut = "2026-06-01T00:00:00Z";
        store.invalidate_at("fact:z", cut).unwrap();
        assert!(
            !store
                .keys_as_of(cut)
                .unwrap()
                .contains(&"fact:z".to_string()),
            "`valid_to` is EXCLUSIVE: the instant of invalidation is already after"
        );
    }

    #[tokio::test]
    async fn as_of_is_stable_across_repeated_calls() {
        let store = SqliteStore::open_in_memory().unwrap();
        store.write(&mem("a", "one"), &[]).await.unwrap();
        store.write(&mem("b", "two"), &[]).await.unwrap();
        store.invalidate_at("b", "2026-03-01T00:00:00Z").unwrap();
        let first = store.keys_as_of("2026-01-01T00:00:00Z").unwrap();
        for _ in 0..3 {
            assert_eq!(store.keys_as_of("2026-01-01T00:00:00Z").unwrap(), first);
        }
    }

    #[tokio::test]
    async fn invalidating_a_missing_key_reports_it() {
        let store = SqliteStore::open_in_memory().unwrap();
        assert!(!store.invalidate_at("nope", "2026-01-01T00:00:00Z").unwrap());
    }
}

/// Direct tests for the **SQL** copy of the visibility rule.
///
/// The admissibility rule is stated twice in this codebase: once in Rust as
/// `Visibility::allows`, and once here as the `VIS_RANK_SQL >= {vis_rank}`
/// predicate in [`fts_search_scoped`]. That redundancy is deliberate — the SQL
/// copy must filter *before* `LIMIT`, or a scoped recall silently returns
/// fewer than `k` admissible rows — but it had a cost that went unnoticed:
///
/// - Inverting `Visibility::allows` alone produces **no leak** through FTS
///   recall, because this predicate has already removed the inadmissible rows
///   before the Rust `retain` in `spectral-graph` runs. The correct copy masks
///   the broken one.
/// - Symmetrically, no test reached this predicate directly. Every existing
///   visibility test went through `spectral-graph`, where the Rust `retain`
///   would mask a bug *here*.
///
/// So both copies were individually untested while the pair looked covered.
/// The dangerous refactor is not a bug in either one — it is deleting the Rust
/// `retain` as "obviously redundant", which leaves this predicate solely
/// load-bearing. These tests live in `spectral-ingest` on purpose: the Rust
/// `retain` is in a different crate and is not in this call path, so nothing
/// here can be masked by it.
///
/// The expectations are hand-written and must not be derived from
/// `VIS_RANK_SQL`, `visibility_rank`, or `Visibility::allows`.
#[cfg(test)]
mod visibility_pushdown {
    use super::*;
    use spectral_core::visibility::Visibility;

    /// One memory per label, all sharing a term so a single query matches all four.
    const TERM: &str = "zephyrine";

    fn store_with_one_memory_per_label() -> SqliteStore {
        let store = SqliteStore::open_in_memory().unwrap();
        {
            let conn = store.conn();
            for (i, label) in ["private", "team", "org", "public"].iter().enumerate() {
                conn.execute(
                    "INSERT INTO memories (id, key, content, wing, hall, signal_score, visibility)
                     VALUES (?1, ?2, ?3, 'w', 'fact', ?4, ?5)",
                    params![
                        format!("id_{label}"),
                        format!("key_{label}"),
                        format!("a {TERM} note labelled {label}"),
                        // Descending score by rank so a broken pushdown that
                        // filtered AFTER `LIMIT 1` would keep the *private*
                        // row and return nothing for a public scope.
                        1.0 - (i as f64) * 0.1,
                        label
                    ],
                )
                .unwrap();
            }
        }
        store
    }

    async fn labels_visible_to(store: &SqliteStore, scope: Visibility, k: usize) -> Vec<String> {
        let mut got: Vec<String> = store
            .fts_search_scoped(&[TERM.to_string()], k, scope)
            .await
            .unwrap()
            .into_iter()
            .map(|h| h.visibility)
            .collect();
        got.sort();
        got
    }

    /// The admissible set for each scope, written out by hand.
    #[tokio::test]
    async fn each_scope_sees_exactly_the_labels_it_should() {
        let store = store_with_one_memory_per_label();

        // (scope, exactly these labels) — the lower-left triangle, spelled out.
        let expected: [(Visibility, &[&str]); 4] = [
            (Visibility::Private, &["org", "private", "public", "team"]),
            (Visibility::Team, &["org", "public", "team"]),
            (Visibility::Org, &["org", "public"]),
            (Visibility::Public, &["public"]),
        ];

        for (scope, want) in expected {
            let got = labels_visible_to(&store, scope, 10).await;
            let want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
            assert_eq!(
                got, want,
                "a {scope:?}-scoped store query returned the wrong label set"
            );
        }
    }

    /// The negative half, stated separately so a predicate that admitted
    /// everything fails here loudly rather than only inside the set comparison.
    #[tokio::test]
    async fn a_public_scope_never_sees_private_team_or_org_content() {
        let store = store_with_one_memory_per_label();
        let got = labels_visible_to(&store, Visibility::Public, 10).await;
        for leaked in ["private", "team", "org"] {
            assert!(
                !got.contains(&leaked.to_string()),
                "{leaked} content leaked into a Public-scoped store query: {got:?}"
            );
        }
    }

    /// The wing and fingerprint tiers state the rule in SQL too, before `LIMIT`.
    #[tokio::test]
    async fn every_tier_applies_the_scope_before_its_limit() {
        let store = store_with_one_memory_per_label();
        store
            .conn()
            .execute(
                "INSERT INTO constellation_fingerprints
                    (id, fingerprint_hash, anchor_memory_id, target_memory_id,
                     wing, anchor_hall, target_hall, time_delta_bucket)
                 SELECT a.id || b.id, 'h', a.id, b.id, 'w', 'fact', 'fact', 'same_day'
                 FROM memories a JOIN memories b ON a.id < b.id",
                [],
            )
            .unwrap();
        let (words, hashes) = ([TERM.to_string()], ["h".to_string()]);
        for (scope, want) in [
            (Visibility::Private, 4),
            (Visibility::Team, 3),
            (Visibility::Org, 2),
            (Visibility::Public, 1),
        ] {
            for limit in [want, 10] {
                let by_word = store.wing_search_scoped("w", &words, limit, scope);
                let by_signal = store.wing_search_scoped("w", &[], limit, scope);
                let by_link = store.fingerprint_search_scoped("w", "fact", &hashes, limit, scope);
                let linked = by_link.await.unwrap();
                // In this complete graph each eligible endpoint has exactly
                // one vote per *other* visible record. The lone public row
                // must not borrow an edge or a vote from a hidden neighbour.
                let linked_count = if want < 2 { 0 } else { want };
                assert!(linked.iter().all(|hit| hit.hits == want - 1));
                for (hits, expected) in [
                    (by_word.await, want),
                    (by_signal.await, want),
                    (Ok(linked), linked_count),
                ] {
                    let hits = hits.unwrap();
                    assert_eq!(hits.len(), expected, "{scope:?}");
                    let rank = visibility_rank(scope);
                    let labels = &["private", "team", "org", "public"][rank as usize..];
                    assert!(hits.iter().all(|h| labels.contains(&&*h.visibility)));
                }
            }
        }
    }

    /// The reason the rule is pushed into SQL rather than applied afterwards.
    ///
    /// The private row carries the highest score, so filtering after `LIMIT 1`
    /// would take the private row and then drop it, returning nothing. Getting
    /// the public row proves the predicate ran inside the query.
    #[tokio::test]
    async fn the_predicate_is_applied_before_limit_not_after() {
        let store = store_with_one_memory_per_label();
        let got = labels_visible_to(&store, Visibility::Public, 1).await;
        assert_eq!(
            got,
            vec!["public".to_string()],
            "with k=1 a Public scope must still get its one admissible row — \
             an empty result means visibility was filtered AFTER the LIMIT"
        );
    }

    /// A Private-context read admits every label, which is why the code emits
    /// no predicate at all in that case. Pinned so that optimisation cannot
    /// quietly become "Private sees only private".
    #[tokio::test]
    async fn a_private_context_admits_every_label() {
        let store = store_with_one_memory_per_label();
        assert_eq!(
            labels_visible_to(&store, Visibility::Private, 10)
                .await
                .len(),
            4,
            "a Private-context read should admit all four labels"
        );
    }

    /// An unrecognised label must be treated as Private (the `ELSE 0` arm),
    /// failing closed rather than defaulting to visible.
    #[tokio::test]
    async fn an_unknown_label_is_treated_as_private_not_public() {
        let store = SqliteStore::open_in_memory().unwrap();
        {
            let conn = store.conn();
            conn.execute(
                "INSERT INTO memories (id, key, content, wing, hall, signal_score, visibility)
                 VALUES ('id_x', 'key_x', ?1, 'w', 'fact', 1.0, 'not-a-real-label')",
                params![format!("a {TERM} note with a bogus label")],
            )
            .unwrap();
        }
        assert!(
            labels_visible_to(&store, Visibility::Public, 10)
                .await
                .is_empty(),
            "an unrecognised visibility label must fail closed (treated as \
             Private), not become visible to a Public scope"
        );
        assert_eq!(
            labels_visible_to(&store, Visibility::Private, 10)
                .await
                .len(),
            1,
            "it should still be readable in a Private context"
        );
    }
}
