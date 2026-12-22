//! Versioned handoff from a read to a possibly delayed ledger write.
//! No content, keys or additional history are persisted for this handoff.
use super::{
    encounter::{EvidenceRevision, SituationKey},
    visibility_rank, SqliteStore,
};
use crate::TurnDelivery;
use anyhow::{ensure, Context, Result};
use rusqlite::{params, OptionalExtension, Transaction};

struct Version {
    // NULL identifies a row predating the migration. All subsequent inserts
    // receive an instance, even if the key, ID, bytes and clock are reused.
    instance: Option<[u8; 16]>,
    edit: Option<i64>,
}

pub(super) struct Versions(Vec<Option<Version>>);

impl Versions {
    /// Run synchronously before handing the write to the executor. A single
    /// read transaction sees every member at the same revision, including
    /// across edits from another database handle.
    pub(super) fn capture(store: &SqliteStore, delivery: &TurnDelivery) -> Result<Self> {
        if delivery.members.is_empty() {
            return Ok(Self(Vec::new()));
        }
        let reader = store.read_conn();
        let mut db = reader
            .lock()
            .map_err(|e| anyhow::anyhow!("delivery reader: {e}"))?;
        let tx = db.transaction()?;
        let mut fetch = tx.prepare_cached(
            "SELECT record_instance,
                    CASE WHEN content_hash IS NULL OR content_hash=?3 THEN content_edit END
             FROM memories WHERE id=?1 AND key=?2",
        )?;
        let mut versions = Vec::with_capacity(delivery.members.len());
        for (_, id, key, hash) in &delivery.members {
            versions.push(
                fetch
                    .query_row(params![id, key, hash], |row| {
                        Ok(Version {
                            instance: row.get(0)?,
                            edit: row.get(1)?,
                        })
                    })
                    .optional()?,
            );
        }
        Ok(Self(versions))
    }

    /// Reproduce the effects of a write followed by any intervening edits.
    /// An edit retires the delivered hash and both situation links. Forget
    /// removes that member altogether. Unrelated members stay usable.
    pub(super) fn insert(
        self,
        tx: &Transaction<'_>,
        delivery: &TurnDelivery,
        situation: Option<&SituationKey>,
    ) -> Result<()> {
        ensure!(
            self.0.len() == delivery.members.len(),
            "incomplete delivery versions"
        );
        let mut member = tx.prepare_cached(
            "INSERT OR IGNORE INTO turn_members
                (occurrence_id, rank, memory_id, memory_key, outcome, delivered_hash,
                 scope_rank, situation_hash, template_hash, retired_hash)
             SELECT ?1, ?2, ?3, ?4, 'unreported',
                    CASE WHEN content_edit=?10 THEN ?5 END, ?6,
                    CASE WHEN content_edit=?10 THEN ?7 END,
                    CASE WHEN content_edit=?10 THEN ?8 END,
                    CASE WHEN content_edit=?10 THEN NULL ELSE ?5 END
             FROM memories WHERE id=?3 AND key=?4 AND record_instance IS ?9",
        )?;
        for ((rank, id, key, hash), version) in delivery.members.iter().zip(self.0) {
            let version = version.context("delivery refers to an unknown source")?;
            member.execute(params![
                delivery.occurrence_id,
                *rank as i64,
                id,
                key,
                hash,
                visibility_rank(delivery.visibility),
                situation.map(|s| s.exact.as_slice()),
                situation.map(|s| s.template.as_slice()),
                version.instance.as_ref().map(|v| v.as_slice()),
                version.edit,
            ])?;
        }
        Ok(())
    }
}

pub(super) enum Guard {
    // Public future or deferred submission. The caller can leave any gap
    // between creating and polling it.
    Captured(Result<Versions>),
    // Immediate delivery from the same view. Verify with the writer
    // transaction already held, avoiding an extra read per selected member.
    Immediate(EvidenceRevision),
}

impl Guard {
    pub(super) fn verify(&self, tx: &Transaction<'_>) -> Result<()> {
        if let Self::Immediate(view) = self {
            view.verify_locked(tx)?;
        }
        Ok(())
    }

    pub(super) fn insert(
        self,
        tx: &Transaction<'_>,
        delivery: &TurnDelivery,
        situation: Option<&SituationKey>,
    ) -> Result<()> {
        if let Self::Captured(versions) = self {
            return versions?.insert(tx, delivery, situation);
        }
        let mut member = tx.prepare_cached(
            "INSERT OR IGNORE INTO turn_members
             (occurrence_id, rank, memory_id, memory_key, outcome, delivered_hash, scope_rank, situation_hash, template_hash)
             VALUES (?1, ?2, ?3, ?4, 'unreported', ?5, ?6, ?7, ?8)",
        )?;
        for (rank, id, key, hash) in &delivery.members {
            member.execute(params![
                delivery.occurrence_id,
                *rank as i64,
                id,
                key,
                hash,
                visibility_rank(delivery.visibility),
                situation.map(|s| s.exact.as_slice()),
                situation.map(|s| s.template.as_slice()),
            ])?;
        }
        Ok(())
    }
}
