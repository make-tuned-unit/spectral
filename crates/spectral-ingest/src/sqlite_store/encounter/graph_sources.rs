//! Bind graph extraction to a single revision. A digest proves equal bytes,
//! but two sessions may store those bytes independently. Allocate a durable
//! identity only for rows that actually supply graph evidence.
use super::{prior_window, visibility_rank, SqliteStore, Visibility, VIS_RANK_SQL};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

/// Opaque join key between the graph and the live source, plus the content
/// digest used by existing document APIs. The token never affects ranking.
#[derive(Clone, Copy)]
pub struct GraphSource {
    pub version: [u8; 16],
    pub document: [u8; 32],
}

pub(crate) fn install_graph_sources(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS graph_memory_sources(
            memory_id TEXT PRIMARY KEY REFERENCES memories(id) ON DELETE CASCADE,
            version BLOB NOT NULL UNIQUE, document BLOB NOT NULL
         ) WITHOUT ROWID;
         CREATE TRIGGER IF NOT EXISTS retire_graph_source
         AFTER UPDATE OF content,visibility,key,id ON memories
         WHEN old.content IS NOT new.content OR old.visibility IS NOT new.visibility
           OR old.key IS NOT new.key OR old.id IS NOT new.id
         BEGIN
            DELETE FROM graph_memory_sources WHERE memory_id=old.id;
         END;",
    )?;
    Ok(())
}

impl SqliteStore {
    /// Check audience and validity before creating any graph artifacts. A
    /// concurrent edit after this commit invalidates the token in the same
    /// transaction as the edit, even if the old bytes are later restored.
    pub fn bind_graph_source(
        &self,
        id: &str,
        scope: Visibility,
        now: DateTime<Utc>,
    ) -> anyhow::Result<GraphSource> {
        let mut conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let observed = self.observation_time();
        let document = tx
            .prepare_cached(&format!(
                "SELECT m.content,{observed},COALESCE(m.valid_from,m.created_at),m.valid_to
             FROM memories m WHERE m.id=?1 AND {VIS_RANK_SQL}>=?2"
            ))?
            .query_row(params![id, visibility_rank(scope)], |row| {
                if !prior_window(row, 1, 2)?.is_some_and(|w| w.contains(now)) {
                    return Ok(None);
                }
                let content = row.get_ref(0)?.as_str()?;
                Ok(Some(*blake3::hash(content.as_bytes()).as_bytes()))
            })
            .optional()?
            .flatten()
            .ok_or_else(|| anyhow::anyhow!("no active source memory at this visibility"))?;
        tx.prepare_cached(
            "INSERT INTO graph_memory_sources(memory_id,version,document)
             VALUES(?1,randomblob(16),?2) ON CONFLICT(memory_id) DO NOTHING",
        )?
        .execute(params![id, document.as_slice()])?;
        let version = tx
            .prepare_cached(
                "SELECT version FROM graph_memory_sources WHERE memory_id=?1 AND document=?2",
            )?
            .query_row(params![id, document.as_slice()], |row| row.get(0))?;
        tx.commit()?;
        Ok(GraphSource { version, document })
    }

    /// Owner lookup for the inverse provenance API. Distinguish unknown
    /// memories from unbound ones, including legacy read-only databases.
    pub fn current_graph_source(
        &self,
        id: &str,
        now: DateTime<Utc>,
    ) -> anyhow::Result<Option<GraphSource>> {
        let reader = self.read_conn();
        let conn = reader.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let bound: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='graph_memory_sources')",
            [], |row|row.get(0),
        )?;
        let observed = self.observation_time();
        let (fields, join) = if bound {
            (
                "s.version,s.document",
                "LEFT JOIN graph_memory_sources s ON s.memory_id=m.id",
            )
        } else {
            ("NULL,NULL", "")
        };
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {fields},{observed},COALESCE(m.valid_from,m.created_at),m.valid_to
             FROM memories m {join} WHERE m.id=?1"
        ))?;
        stmt.query_row([id], |row| {
            if let Some(version) = row.get(0)? {
                if prior_window(row, 2, 3)?.is_some_and(|w| w.contains(now)) {
                    return Ok(Some(GraphSource {
                        version,
                        document: row.get(1)?,
                    }));
                }
            }
            Ok(None)
        })
        .optional()?
        .ok_or_else(|| anyhow::anyhow!("unknown memory id: {id}"))
    }

    /// Lookup by revision for reachable nodes only. Apply the same time,
    /// audience and episode/session exclusions as encounter retrieval.
    pub fn resolve_graph_source(
        &self,
        version: &[u8; 16],
        scope: Visibility,
        now: DateTime<Utc>,
        session: Option<&str>,
    ) -> anyhow::Result<Option<(String, [u8; 32])>> {
        let reader = self.read_conn();
        let conn = reader.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let observed = self.observation_time();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT m.key,s.document,{observed},COALESCE(m.valid_from,m.created_at),m.valid_to
             FROM graph_memory_sources s JOIN memories m ON m.id=s.memory_id
             WHERE s.version=?1 AND {VIS_RANK_SQL}>=?2
               AND (?3 IS NULL OR (m.episode_id IS NOT ?3 AND NOT EXISTS(
                    SELECT 1 FROM memory_sessions ms WHERE ms.memory_id=m.id AND ms.session_id=?3
               )))"
        ))?;
        Ok(stmt
            .query_row(
                params![version.as_slice(), visibility_rank(scope), session],
                |row| {
                    if prior_window(row, 2, 3)?.is_some_and(|w| w.contains(now)) {
                        Ok(Some((row.get(0)?, row.get(1)?)))
                    } else {
                        Ok(None)
                    }
                },
            )
            .optional()?
            .flatten())
    }
}
