//! Activity writes and retention. The graph layer needs the actual primary
//! ids to maintain the separate recognition database, including for imports.

use super::{write_memory_in_tx, Memory, SqliteStore, WriteOutcome};
use rusqlite::{params, TransactionBehavior};

impl SqliteStore {
    /// Upsert a redacted activity within its private wing. An ordinary memory
    /// update preserves visibility, so a collision with a public key would
    /// otherwise publish private activity. Check and write in one transaction.
    pub fn write_activity(&self, memory: &Memory) -> anyhow::Result<WriteOutcome> {
        let wing = memory
            .wing
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("missing activity wing"))?;
        anyhow::ensure!(memory.visibility == "private", "activity must be private");
        let mut conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let conflict: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM memories WHERE key = ?1
             AND (visibility IS NOT 'private' OR wing IS NOT ?2))",
            params![memory.key, wing],
            |r| r.get(0),
        )?;
        anyhow::ensure!(
            !conflict,
            "activity key belongs to a different memory scope"
        );
        let outcome = write_memory_in_tx(&tx, memory, &[])?;
        tx.commit()?;
        Ok(outcome)
    }

    /// Return only ids actually deleted. SQLite and RFC 3339 timestamps can
    /// coexist in this column, so a string comparison is unsafe.
    pub fn delete_wing_before_returning_ids(
        &self,
        wing: &str,
        before: &str,
    ) -> anyhow::Result<Vec<String>> {
        self.delete_wing_rows(
            wing,
            "DELETE FROM memories WHERE wing = ?1 AND datetime(created_at) < datetime(?2)
             RETURNING id",
            before,
        )
    }

    /// Keep the N most recent rows per non-null source, preserving the
    /// existing deterministic descending-id tie break at second precision.
    pub fn prune_wing_returning_ids(&self, wing: &str, keep: usize) -> anyhow::Result<Vec<String>> {
        self.delete_wing_rows(
            wing,
            "DELETE FROM memories WHERE id IN (
                SELECT id FROM (
                    SELECT id, row_number() OVER (
                        PARTITION BY source ORDER BY datetime(created_at) DESC, id DESC
                    ) AS position
                    FROM memories WHERE wing = ?1 AND source IS NOT NULL
                ) WHERE position > ?2
             ) RETURNING id",
            i64::try_from(keep).unwrap_or(i64::MAX),
        )
    }

    fn delete_wing_rows(
        &self,
        wing: &str,
        sql: &str,
        cutoff: impl rusqlite::ToSql,
    ) -> anyhow::Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let mut stmt = conn.prepare_cached(sql)?;
        let rows = stmt.query_map(params![wing, cutoff], |row| row.get(0))?;
        let removed = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        if !removed.is_empty() {
            self.clear_pattern_postings();
        }
        Ok(removed)
    }
}
