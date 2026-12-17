//! Fingerprint index storage.
//!
//! `RecognitionStore` is the persistence seam: an in-memory implementation
//! for tests and embedding, and a SQLite implementation that can live in a
//! brain's `memory.db` or a sidecar file. Row growth is linear in enrolled
//! content (≈ max_peaks × fan_out pair rows + winnowed grams per memory) —
//! by design, unlike the retired quadratic constellation table.

use crate::extract::StimulusPrints;
use anyhow::Result;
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
    conn: rusqlite::Connection,
}

// At most one committed, versioned replacement. Any other local write
// breaks the exact interval and any external commit changes data_version.
struct Replacement {
    before: u64,
    after: u64,
    id: String,
    hash: String,
}

impl SqliteRecognitionStore {
    /// Includes changes by this connection and commits by other connections.
    pub fn revision(&self) -> Result<(u64, i64)> {
        let external = self
            .conn
            .prepare_cached("PRAGMA data_version")?
            .query_row([], |r| r.get(0))?;
        Ok((self.conn.total_changes(), external))
    }

    pub fn open(path: &std::path::Path) -> Result<Self> {
        let conn = rusqlite::Connection::open(path)?;
        // IO PRAGMAs match the memory store (sqlite_store.rs): in WAL mode
        // `synchronous = NORMAL` is crash-durable (only a power/OS crash can
        // lose the last commit) and drops the per-commit fsync; `temp_store =
        // MEMORY` and `mmap_size` remove page-cache eviction stalls as the
        // fingerprint tables grow. IO settings only — enrolled rows, hashes,
        // and match results are byte-identical, so recognition output is
        // unchanged.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous  = NORMAL;
             PRAGMA temp_store   = MEMORY;
             PRAGMA mmap_size    = 268435456;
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
             );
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
             -- In a WITHOUT ROWID table each secondary index also contains
             -- the other primary key columns. These hash-first indexes were
             -- complete duplicates of the tables. Keep the ID-first indexes
             -- for edits and deletion. Writable opens reclaim pages for reuse.
             DROP INDEX IF EXISTS idx_rec_pairs_hash;
             DROP INDEX IF EXISTS idx_rec_grams_hash;
             DROP INDEX IF EXISTS idx_rec_minhash_band;
             CREATE INDEX IF NOT EXISTS idx_rec_pairs_id ON recognition_pairs(memory_id);
             CREATE INDEX IF NOT EXISTS idx_rec_grams_id ON recognition_grams(memory_id);
             CREATE INDEX IF NOT EXISTS idx_rec_minhash_id ON recognition_minhash_bands(memory_id);",
        )?;
        if !Self::has_versions(&conn)? {
            conn.execute_batch("ALTER TABLE recognition_enrolled ADD COLUMN content_hash TEXT")?;
        }
        Ok(Self {
            conn,
            postings: Default::default(),
            replacement: None,
        })
    }

    /// Open an existing recognition database strictly read-only: no DDL
    /// runs, and any later write (enroll) fails at the driver level. Fails
    /// if the file does not exist.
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
        conn.execute_batch("PRAGMA query_only = ON;")?;
        Ok(Self {
            conn,
            postings: Default::default(),
            replacement: None,
        })
    }

    /// Physically erase logically-deleted rows from the sidecar file — the
    /// physical half of forgetting (deletion-guarantees claim D4). The pair /
    /// gram tables store human-readable feature *labels* that quote verbatim
    /// fragments of enrolled content, so `forget_memory` alone leaves those
    /// bytes in free pages and the WAL until this runs. Truncating checkpoint
    /// first (drops stale WAL frames), then `VACUUM` (drops free pages).
    ///
    /// Returns SQLite's busy error if another connection keeps the WAL in use
    /// past the busy timeout. Deleted labels may then still be on disk.
    pub fn vacuum(&self) -> Result<()> {
        self.truncate_wal()?;
        self.conn.execute_batch("VACUUM")?;
        // VACUUM in WAL mode writes the rebuilt image through the WAL; a
        // final checkpoint moves it into the main file so pre-vacuum bytes
        // do not survive there (deletion-guarantees D4 byte-scan).
        self.truncate_wal()?;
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
        memory_id: &str,
        prints: &StimulusPrints,
    ) -> Result<()> {
        tx.execute(
            "INSERT OR IGNORE INTO recognition_enrolled (memory_id) VALUES (?1)",
            [memory_id],
        )?;
        {
            let mut ins_pair = tx.prepare_cached(
                "INSERT OR IGNORE INTO recognition_pairs (hash, memory_id, label) VALUES (?1, ?2, ?3)",
            )?;
            for (h, label) in &prints.pair_hashes {
                ins_pair.execute(rusqlite::params![*h as i64, memory_id, label])?;
            }
            let mut ins_gram = tx.prepare_cached(
                "INSERT OR IGNORE INTO recognition_grams (hash, memory_id, label) VALUES (?1, ?2, ?3)",
            )?;
            for (h, label) in &prints.gram_hashes {
                ins_gram.execute(rusqlite::params![*h as i64, memory_id, label])?;
            }
        }
        Ok(())
    }

    fn forget_memory_tx(tx: &rusqlite::Transaction<'_>, memory_id: &str) -> Result<bool> {
        let removed = tx.execute(
            "DELETE FROM recognition_enrolled WHERE memory_id = ?1",
            [memory_id],
        )?;
        tx.execute(
            "DELETE FROM recognition_pairs WHERE memory_id = ?1",
            [memory_id],
        )?;
        tx.execute(
            "DELETE FROM recognition_grams WHERE memory_id = ?1",
            [memory_id],
        )?;
        tx.execute(
            "DELETE FROM recognition_minhash_sig WHERE memory_id = ?1",
            [memory_id],
        )?;
        tx.execute(
            "DELETE FROM recognition_minhash_bands WHERE memory_id = ?1",
            [memory_id],
        )?;
        tx.execute(
            "DELETE FROM recognition_pending WHERE memory_id = ?1",
            [memory_id],
        )?;
        Ok(removed > 0)
    }

    /// Remove all channels and pending retries for a retention batch in a
    /// single sidecar commit. Already absent ids are harmless.
    pub fn forget_batch(&mut self, ids: &[&str]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for id in ids {
            Self::forget_memory_tx(&tx, id)?;
        }
        tx.commit()?;
        Ok(())
    }

    fn index_minhash_tx(
        tx: &rusqlite::Transaction<'_>,
        memory_id: &str,
        signature: &[u64],
        bands: &[u64],
    ) -> Result<()> {
        let sig_bytes = crate::minhash::signature_to_bytes(signature);
        tx.execute(
            "INSERT OR REPLACE INTO recognition_minhash_sig (memory_id, sig) VALUES (?1, ?2)",
            rusqlite::params![memory_id, sig_bytes],
        )?;
        {
            let mut ins = tx.prepare_cached(
                "INSERT OR IGNORE INTO recognition_minhash_bands (band_hash, memory_id) VALUES (?1, ?2)",
            )?;
            for &b in bands {
                ins.execute(rusqlite::params![b as i64, memory_id])?;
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
        let before = self.conn.total_changes();
        let tx = self.conn.transaction()?;
        Self::forget_memory_tx(&tx, id)?;
        Self::index_memory_tx(&tx, id, prints)?;
        if let Some(set) = shingles {
            Self::index_minhash_tx(&tx, id, set, set)?;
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
        let sql = if Self::has_versions(&self.conn)? {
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
        if !Self::has_versions(&self.conn)? {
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

    /// Inspect every table, even if a partial delete removed the marker.
    pub fn has_residue(&self, id: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM recognition_enrolled WHERE memory_id = ?1
             UNION ALL SELECT 1 FROM recognition_pending WHERE memory_id = ?1
             UNION ALL SELECT 1 FROM recognition_pairs WHERE memory_id = ?1
             UNION ALL SELECT 1 FROM recognition_grams WHERE memory_id = ?1
             UNION ALL SELECT 1 FROM recognition_minhash_sig WHERE memory_id = ?1
             UNION ALL SELECT 1 FROM recognition_minhash_bands WHERE memory_id = ?1)",
            [id],
            |r| r.get(0),
        )?)
    }

    fn lookup_table(&self, table: &str, hashes: &[(u64, String)]) -> Result<Vec<FeatureMatch>> {
        let mut out = Vec::new();
        // Count distinct ids once per hash. A correlated COUNT for every
        // matching row made a feature shared by n memories cost O(n²).
        let sql = format!(
            "SELECT memory_id, label FROM {table} WHERE hash = ?1 ORDER BY memory_id, label"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        for (h, _) in hashes {
            let start = out.len();
            let mut rows = stmt.query([*h as i64])?;
            let mut df = 0;
            while let Some(row) = rows.next()? {
                let memory_id: String = row.get(0)?;
                if out.len() == start
                    || out
                        .last()
                        .is_some_and(|m: &FeatureMatch| m.memory_id != memory_id)
                {
                    df += 1;
                }
                out.push(FeatureMatch {
                    hash: *h,
                    memory_id,
                    label: row.get(1)?,
                    doc_frequency: 0,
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
            .query_row("SELECT COUNT(*) FROM recognition_enrolled", [], |r| {
                r.get(0)
            })?;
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
        let tx = self.conn.transaction()?;
        Self::index_memory_tx(&tx, memory_id, prints)?;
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
        let tx = self.conn.transaction()?;
        let removed = Self::forget_memory_tx(&tx, memory_id)?;
        tx.commit()?;
        self.replacement = None;
        Ok(removed)
    }

    fn index_minhash(&mut self, memory_id: &str, signature: &[u64], bands: &[u64]) -> Result<()> {
        let tx = self.conn.transaction()?;
        Self::index_minhash_tx(&tx, memory_id, signature, bands)?;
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
        let sql = format!(
            "SELECT b.memory_id, COUNT(*) FROM recognition_minhash_bands b
             WHERE b.band_hash IN ({}) GROUP BY b.memory_id
             HAVING EXISTS (SELECT 1 FROM recognition_minhash_sig s WHERE s.memory_id=b.memory_id)",
            vec!["?"; probe.len()].join(",")
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(probe.iter().map(|&h| h as i64)),
            |r| {
                Ok(crate::MinHashMatch {
                    memory_id: r.get(0)?,
                    similarity: r.get::<_, i64>(1)? as f64 / probe.len() as f64,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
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
        let sql = format!(
            "SELECT DISTINCT b.memory_id, s.sig
             FROM recognition_minhash_bands b
             JOIN recognition_minhash_sig s ON s.memory_id = b.memory_id
             WHERE b.band_hash IN ({placeholders})"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let params: Vec<i64> = probe_bands.iter().map(|&b| b as i64).collect();
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |r| {
            let id: String = r.get(0)?;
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
        let dir = tempfile::tempdir().unwrap();
        let mut sq = SqliteRecognitionStore::open(&dir.path().join("rec.db")).unwrap();
        let prints = fingerprint_stimulus("hello unique world of testing", &cfg);
        sq.index_memory("m1", &prints).unwrap();
        sq.index_memory("m1", &prints).unwrap();
        let n: i64 = sq
            .conn
            .query_row("SELECT COUNT(*) FROM recognition_pairs", [], |r| r.get(0))
            .unwrap();
        let unique: i64 = sq
            .conn
            .query_row(
                "SELECT COUNT(DISTINCT hash || memory_id || label) FROM recognition_pairs",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, unique, "re-indexing must not duplicate rows");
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
