//! Outcome evidence for explicitly linked, ordered observations.
//! The local digest is a grouping key, not encryption or a proof of use.
use super::{
    connection_cutoff, fields, read_memory, utc_sql, visibility_rank, EncounterMemory, SqliteStore,
    VIS_RANK_SQL,
};
use chrono::{DateTime, Utc};
use rusqlite::params;
use spectral_core::visibility::Visibility;

/// Exact, order-sensitive fingerprint. The query and the sources returned
/// by recall never enter this key. Each observation has a length boundary.
#[derive(Clone, Copy)]
pub struct SituationKey(pub(crate) [u8; 32]);

impl SituationKey {
    fn new(observations: &[&str]) -> anyhow::Result<Self> {
        anyhow::ensure!((2..=16).contains(&observations.len())
            && observations.iter().all(|s| !s.trim().is_empty())
            && observations.iter().any(|s| *s != observations[0]),
            "situation history requires 2–16 nonblank observations with at least two distinct values");
        let mut h = blake3::Hasher::new_derive_key("spectral.situation.ordered-observations.v1");
        for text in observations {
            h.update(&(text.len() as u64).to_le_bytes());
            h.update(text.as_bytes());
        }
        Ok(Self(*h.finalize().as_bytes()))
    }

    pub fn for_session(observations: &[&str], session: Option<&str>) -> anyhow::Result<Self> {
        anyhow::ensure!(
            session.is_some_and(|s| !s.trim().is_empty()),
            "situation history requires an explicit session ID"
        );
        Self::new(observations)
    }
}

/// A summary of explicit reports about one current source, never a claim
/// that the response solved the problem. A Wrong report always stays visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SituationVerdict {
    RepeatedUse,
    SingleUse,
    Contested,
    Rejected,
    IgnoredOnly,
}

/// A bounded sample of TurnReceipt IDs from the very same snapshot as the
/// counts. Representatives are selected by ID, not recency or rank.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SituationWitnesses {
    /// Up to two different sessions with use and no rejection.
    pub used: Vec<String>,
    /// A session with rejection and no use.
    pub wrong: Option<String>,
    /// A (use, rejection) pair from one session that reported both.
    pub mixed: Option<(String, String)>,
    /// A session that reported only non-use.
    pub ignored: Option<String>,
}

/// A session occupies exactly one bucket. An explicit ignore does not
/// cancel a use or rejection. Unreported exposures contribute nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SituationOutcome {
    pub memory: EncounterMemory,
    pub used_sessions: usize,
    pub wrong_sessions: usize,
    pub mixed_sessions: usize,
    pub ignored_sessions: usize,
    pub witnesses: SituationWitnesses,
}

impl SituationOutcome {
    pub fn verdict(&self) -> SituationVerdict {
        use SituationVerdict::*;
        match (self.used_sessions, self.wrong_sessions, self.mixed_sessions) {
            (_, _, n) if n > 0 => Contested,
            (0, 0, _) => IgnoredOnly,
            (0, _, _) => Rejected,
            (1, 0, _) => SingleUse,
            (_, 0, _) => RepeatedUse,
            _ => Contested,
        }
    }
}

impl SqliteStore {
    /// Show prior feedback for exactly this window. Group *after* filtering
    /// to visible, committed, current-version reports outside the live session.
    /// SQL selects one snapshot and never returns session IDs to the caller.
    pub fn situation_outcomes(
        &self,
        observations: &[&str],
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
    ) -> anyhow::Result<Vec<SituationOutcome>> {
        let key = SituationKey::for_session(observations, active_session)?;
        let conn = self.read_conn();
        let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        // Read-only pre-upgrade stores have no attributed outcomes.
        if !conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('turn_members')
                           WHERE name='situation_hash')",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            return Ok(Vec::new());
        }

        let at = self.observation_time();
        let columns = fields(at);
        let observed = utc_sql(at);
        let committed = utc_sql("e.committed_at");
        let delivered = utc_sql("e.delivered_at");
        let since = utc_sql("COALESCE(m.valid_from,m.created_at)");
        let until = utc_sql("m.valid_to");
        // Pick one receipt per outcome per session before sampling across
        // sessions. Keep a mixed pair together even if the smallest use ID
        // and the smallest rejection ID belong to different sessions.
        let mut stmt = conn.prepare_cached(&format!(
            "WITH sessions AS (
                SELECT t.memory_id,
                       MIN(t.occurrence_id) FILTER (WHERE t.outcome='used') AS u,
                       MIN(t.occurrence_id) FILTER (WHERE t.outcome='wrong') AS w,
                       MIN(t.occurrence_id) FILTER (WHERE t.outcome='ignored') AS i
                FROM turn_members t
                JOIN turn_events e USING(occurrence_id)
                JOIN memories m ON m.id=t.memory_id AND m.content_hash=t.delivered_hash
                WHERE t.situation_hash=?1 AND t.scope_rank >= ?2 AND {VIS_RANK_SQL} >= ?2
                  AND e.voided_at IS NULL AND e.committed_at IS NOT NULL
                  AND e.session_id<>?3 AND length(trim(e.session_id))>0
                  AND t.outcome IN ('used','wrong','ignored')
                  AND {observed} <= {delivered} AND {delivered} <= {committed}
                  AND {committed} < ?4 AND {since} <= ?4 AND ?4 < {until}
                GROUP BY t.memory_id, e.session_id
             )
             SELECT {columns},
                    COUNT(u) FILTER (WHERE w IS NULL),
                    COUNT(w) FILTER (WHERE u IS NULL),
                    COUNT(u) FILTER (WHERE w IS NOT NULL),
                    COUNT(i) FILTER (WHERE u IS NULL AND w IS NULL),
                    MIN(u) FILTER (WHERE w IS NULL),
                    MAX(u) FILTER (WHERE w IS NULL),
                    MIN(w) FILTER (WHERE u IS NULL),
                    MIN(json_array(u,w)) FILTER (WHERE u IS NOT NULL AND w IS NOT NULL),
                    MIN(i) FILTER (WHERE u IS NULL AND w IS NULL)
             FROM sessions s JOIN memories m ON m.id=s.memory_id
             GROUP BY m.id ORDER BY m.key, m.id"
        ))?;
        let mut rows = stmt.query(params![
            key.0.as_slice(),
            visibility_rank(visibility),
            active_session,
            connection_cutoff(before)
        ])?;
        let mut outcomes = Vec::new();
        while let Some(row) = rows.next()? {
            let bounds: [Option<String>; 2] = [row.get(10)?, row.get(11)?];
            let mut used: Vec<String> = bounds.into_iter().flatten().collect();
            used.dedup();
            let mixed: Option<String> = row.get(13)?;
            outcomes.push(SituationOutcome {
                memory: read_memory(row)?,
                used_sessions: row.get(6)?,
                wrong_sessions: row.get(7)?,
                mixed_sessions: row.get(8)?,
                ignored_sessions: row.get(9)?,
                witnesses: SituationWitnesses {
                    used,
                    wrong: row.get(12)?,
                    mixed: mixed.as_deref().map(serde_json::from_str).transpose()?,
                    ignored: row.get(14)?,
                },
            });
        }
        Ok(outcomes)
    }

    /// Clear this association across all sessions. The outcome ledger and
    /// source contents remain intact. The owner may explicitly opt in again.
    pub fn unlink_situation(&self, observations: &[&str]) -> anyhow::Result<usize> {
        let key = SituationKey::new(observations)?;
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        Ok(conn.execute(
            "UPDATE turn_members SET situation_hash=NULL WHERE situation_hash=?1",
            [key.0.as_slice()],
        )?)
    }
}
