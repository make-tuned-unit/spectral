//! Score compact stored profiles from one primary-store snapshot.
//! Keys, descriptions, content and peak lists never enter the scan.

use super::dialogue::{dialogue_end, dialogue_start};
use super::{connection_cutoff, visibility_rank, SqliteStore, Visibility, VIS_RANK_SQL};
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{params, Row};
use spectral_core::cognitive::ActionType;

/// Numeric dimensions of a stored fingerprint. Novelty depends on other
/// memories and is omitted in scoped reads, even at private clearance.
#[derive(Clone, Copy, Debug)]
pub struct StoredDimensions {
    pub action_type: ActionType,
    pub entity_density: f64,
    pub decision_polarity: f64,
    pub causal_depth: f64,
    pub emotional_valence: f64,
    pub temporal_specificity: f64,
    pub novelty: Option<f64>,
}

fn dimensions(row: &Row<'_>) -> Result<StoredDimensions> {
    Ok(StoredDimensions {
        action_type: ActionType::from_str_lossy(row.get_ref(1)?.as_str()?),
        entity_density: row.get(2)?,
        decision_polarity: row.get(3)?,
        causal_depth: row.get(4)?,
        emotional_valence: row.get(5)?,
        temporal_specificity: row.get(6)?,
        novelty: row.get(7)?,
    })
}

impl SqliteStore {
    /// Stream profiles other than the seeds. Apply the same eligibility
    /// predicate to both sides. None selects the unrestricted historical
    /// experiment, including private and out-of-window records.
    ///
    /// The visitor runs under a read lock and must not reenter this store.
    pub fn visit_profile_neighbors(
        &self,
        seed_ids: &[String],
        scope: Option<(Visibility, DateTime<Utc>, Option<&str>)>,
        mut visit: impl FnMut(&[StoredDimensions], &str, StoredDimensions),
    ) -> Result<()> {
        if seed_ids.is_empty() {
            return Ok(());
        }
        let keys = serde_json::to_string(seed_ids)?;
        let (audience, cutoff, active) = match scope {
            Some((v, at, session)) => (
                v,
                Some(connection_cutoff(at)),
                session.filter(|s| !s.trim().is_empty()),
            ),
            None => (Visibility::Private, None, None),
        };
        let rank = visibility_rank(audience);
        let observed = dialogue_start(self.observation_time());
        let since = dialogue_start("COALESCE(m.valid_from,m.created_at)");
        let until = dialogue_end("m.valid_to");
        let sql = |membership: &str| {
            format!(
                "SELECT s.memory_id, s.action_type, s.entity_density, s.decision_polarity,
                    s.causal_depth, s.emotional_valence, s.temporal_specificity,
                    CASE WHEN ?3 IS NULL THEN s.novelty END
             FROM memory_spectrogram s JOIN memories m ON m.id = s.memory_id
             WHERE s.memory_id {membership} (SELECT value FROM json_each(?1))
               AND {VIS_RANK_SQL} >= ?2
               AND (?3 IS NULL OR ({observed} < ?3 AND {since} <= ?3 AND ?3 < {until}))
               AND (?4 IS NULL OR (m.episode_id IS NOT ?4 AND NOT EXISTS (
                    SELECT 1 FROM memory_sessions ms
                    WHERE ms.memory_id = m.id AND ms.session_id = ?4)))"
            )
        };
        let reader = self.read_conn();
        let conn = reader.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let tx = conn.unchecked_transaction()?;
        let mut seeds = Vec::new();
        {
            let mut stmt = tx.prepare_cached(&sql("IN"))?;
            let mut rows = stmt.query(params![keys, rank, cutoff, active])?;
            while let Some(row) = rows.next()? {
                seeds.push(dimensions(row)?);
            }
        }
        if !seeds.is_empty() {
            let mut stmt = tx.prepare_cached(&sql("NOT IN"))?;
            let mut rows = stmt.query(params![keys, rank, cutoff, active])?;
            while let Some(row) = rows.next()? {
                visit(&seeds, row.get_ref(0)?.as_str()?, dimensions(row)?);
            }
        }
        tx.commit()?;
        Ok(())
    }
}
