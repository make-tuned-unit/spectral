//! Outcome evidence for explicitly linked, ordered observations.
//! The local digest is a grouping key, not encryption or a proof of use.
use super::template::template_hashes;
use super::{
    connection_cutoff, fields, read_memory, utc_read, visibility_rank, EncounterMemory,
    SqliteStore, VIS_RANK_SQL,
};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection};
use spectral_core::visibility::Visibility;
use std::collections::{HashMap, HashSet};

/// Scoped, version-bound summary of committed outcomes in the durable turn
/// ledger for one current memory key. Exposure without a committed outcome
/// contributes zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LedgerOutcomeSummary {
    pub used_sessions: usize,
    pub wrong_sessions: usize,
    pub mixed_sessions: usize,
    pub ignored_sessions: usize,
}

impl LedgerOutcomeSummary {
    /// Turn-level ranking credit, applied exactly once. The scoped ledger
    /// already includes uses seen in either situation window. A source
    /// scored as a precedent needs no additional positive multiplier.
    pub fn turn_multiplier(self, precedent: bool) -> f64 {
        if self.wrong_sessions > 0 {
            0.35
        } else if self.mixed_sessions > 0 {
            0.65
        } else if precedent || self.used_sessions == 0 {
            1.0
        } else {
            1.0 + 0.35 * (self.used_sessions as f64).ln_1p()
        }
    }
}

/// Every session that rejected one source, placed against one observed
/// window, and how its clean uses stand against those rejections. A clean
/// use is one by a session that never rejected the source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DisputeRecord {
    /// Rejecting sessions that may have met the source under this window.
    pub here: usize,
    /// Rejecting sessions whose every delivery of the source was made under
    /// other observed windows.
    pub elsewhere: usize,
    /// Clean uses under exactly this window, and under it or its template.
    pub used_exact: usize,
    pub used_template: usize,
    /// The part of those uses that follows the newest rejection here.
    pub later_exact: usize,
    pub later_template: usize,
    /// Rejecting sessions, without and with a use of their own, that no later
    /// clean use has answered. One that rejected the source here is answered
    /// only by a later clean use here, any other by one anywhere.
    pub wrong_unanswered: usize,
    pub mixed_unanswered: usize,
    /// The sessions among them that rejected it here.
    pub here_unanswered: usize,
    /// Delivery whose report is the newest rejection here.
    pub witness: Option<String>,
}

/// Exact, order-sensitive fingerprint paired with its structural-template
/// fingerprint. The query and the sources returned by recall never enter either
/// key. Each observation has a length boundary.
#[derive(Clone, Copy)]
pub struct SituationKey {
    pub(crate) exact: [u8; 32],
    pub(crate) template: [u8; 32],
    // Never write this key. Pre-upgrade records are ambiguous on their own.
    legacy_template: Option<[u8; 32]>,
}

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
        let (template, legacy_template) = template_hashes(observations);
        Ok(Self {
            exact: *h.finalize().as_bytes(),
            template,
            legacy_template,
        })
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

/// Outcome reports for one verified observation window and one read snapshot.
/// Exact and structural matches are disjoint at the delivery level. The same
/// session can report on two different deliveries, so never sum their counts.
pub struct SituationHistory {
    pub key: SituationKey,
    pub exact: Vec<SituationOutcome>,
    pub similar: Vec<SituationOutcome>,
}

enum HistorySelection {
    Exact,
    Template { exclude_exact: bool },
    Both,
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
        Ok(self
            .read_situation_history(
                observations,
                visibility,
                before,
                active_session,
                HistorySelection::Exact,
            )?
            .exact)
    }

    /// Show prior feedback for sessions whose observations share the same
    /// normalized structural template (e.g. differing only in row numbers,
    /// timestamps, IDs or host indices). Kept strictly separate from exact
    /// [Self::situation_outcomes]. When `exclude_exact` is true, deliveries
    /// that already matched byte-for-byte are omitted so callers can inspect
    /// exact and patterned precedents without double-counting.
    pub fn situation_outcomes_by_template(
        &self,
        observations: &[&str],
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
        exclude_exact: bool,
    ) -> anyhow::Result<Vec<SituationOutcome>> {
        Ok(self
            .read_situation_history(
                observations,
                visibility,
                before,
                active_session,
                HistorySelection::Template { exclude_exact },
            )?
            .similar)
    }

    /// Validate and fingerprint the live observations just once, then read
    /// both sets of witnesses from a single SQLite snapshot.
    pub fn situation_history(
        &self,
        observations: &[&str],
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
    ) -> anyhow::Result<SituationHistory> {
        self.read_situation_history(
            observations,
            visibility,
            before,
            active_session,
            HistorySelection::Both,
        )
    }

    fn read_situation_history(
        &self,
        observations: &[&str],
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
        selection: HistorySelection,
    ) -> anyhow::Result<SituationHistory> {
        let key = SituationKey::for_session(observations, active_session)?;
        let conn = self.read_conn();
        let mut conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let tx = conn.transaction()?;
        // A read-only pre-upgrade database may lack either column. Never infer
        // an exact match or a pattern from the other kind of evidence.
        let (has_exact, has_template) = tx
            .prepare_cached(
                "SELECT COUNT(*) FILTER (WHERE name='situation_hash') > 0,
                    COUNT(*) FILTER (WHERE name='template_hash') > 0
             FROM pragma_table_info('turn_members')",
            )?
            .query_row([], |row| {
                Ok((row.get::<_, bool>(0)?, row.get::<_, bool>(1)?))
            })?;
        let mut result = SituationHistory {
            key,
            exact: Vec::new(),
            similar: Vec::new(),
        };
        let cutoff = connection_cutoff(before);
        let read = |predicate: &str, hash: &[u8], extra: &[&dyn rusqlite::ToSql]| {
            self.situation_rows(
                &tx,
                predicate,
                hash,
                extra,
                visibility,
                active_session,
                &cutoff,
            )
        };
        if has_exact && !matches!(selection, HistorySelection::Template { .. }) {
            result.exact = read("t.situation_hash=?1", &key.exact, &[])?;
        }
        if has_template && !matches!(selection, HistorySelection::Exact) {
            let exclude = !matches!(
                selection,
                HistorySelection::Template {
                    exclude_exact: false
                }
            );
            if !exclude {
                // Only an independent exact match can disambiguate a legacy
                // marker. Both columns must still be linked. Group old and
                // new deliveries in one pass so each session counts once.
                result.similar = match key.legacy_template.filter(|_| has_exact) {
                    Some(old) => read(
                        "(t.template_hash=?1 OR (t.situation_hash=?5 AND t.template_hash=?6))",
                        &key.template,
                        &[&key.exact.as_slice(), &old.as_slice()],
                    )?,
                    None => read("t.template_hash=?1", &key.template, &[])?,
                };
            } else if has_exact {
                result.similar = read(
                    "t.template_hash=?1 AND (t.situation_hash IS NULL OR t.situation_hash <> ?5)",
                    &key.template,
                    &[&key.exact.as_slice()],
                )?;
            }
        }
        tx.commit()?;
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)]
    fn situation_rows(
        &self,
        conn: &Connection,
        predicate: &str,
        hash: &[u8],
        extra: &[&dyn rusqlite::ToSql],
        visibility: Visibility,
        active_session: Option<&str>,
        cutoff: &str,
    ) -> anyhow::Result<Vec<SituationOutcome>> {
        let at = self.observation_time();
        let columns = fields(at);
        let observed = utc_read(at);
        let committed = utc_read("e.committed_at");
        let delivered = utc_read("e.delivered_at");
        let since = utc_read("COALESCE(m.valid_from,m.created_at)");
        let until = utc_read("m.valid_to");
        let outside = super::prior_source("?3");
        // Choose one receipt per outcome per session before sampling. Keep
        // witnesses for a mixed report together in the same session.
        let mut stmt = conn.prepare_cached(&format!(
            "WITH sessions AS (
                SELECT t.memory_id,
                       MIN(t.occurrence_id) FILTER (WHERE t.outcome='used') AS u,
                       MIN(t.occurrence_id) FILTER (WHERE t.outcome='wrong') AS w,
                       MIN(t.occurrence_id) FILTER (WHERE t.outcome='ignored') AS i
                FROM turn_members t
                JOIN turn_events e USING(occurrence_id)
                JOIN memories m ON m.id=t.memory_id AND m.content_hash=t.delivered_hash
                WHERE {predicate}
                  AND t.scope_rank >= ?2 AND {VIS_RANK_SQL} >= ?2
                  AND e.voided_at IS NULL AND e.committed_at IS NOT NULL
                  AND e.session_id<>?3 AND length(trim(e.session_id))>0 AND {outside}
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
        let mut rows = stmt.query(rusqlite::params_from_iter(
            params![hash, visibility_rank(visibility), active_session, cutoff]
                .iter()
                .copied()
                .chain(extra.iter().copied()),
        ))?;
        Self::collect_situation_outcomes(&mut rows)
    }

    fn collect_situation_outcomes(
        rows: &mut rusqlite::Rows<'_>,
    ) -> anyhow::Result<Vec<SituationOutcome>> {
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
        let has_template: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('turn_members')
                           WHERE name='template_hash')",
            [],
            |row| row.get(0),
        )?;
        if has_template {
            Ok(conn.execute(
                "UPDATE turn_members SET situation_hash=NULL, template_hash=NULL
                 WHERE situation_hash=?1",
                [key.exact.as_slice()],
            )?)
        } else {
            Ok(conn.execute(
                "UPDATE turn_members SET situation_hash=NULL WHERE situation_hash=?1",
                [key.exact.as_slice()],
            )?)
        }
    }

    /// Clear every template-matched association for this pattern across all
    /// sessions without deleting feedback or reinforcement. Also clears
    /// the corresponding, broader group in pre-upgrade data. Such rows
    /// cannot distinguish a literal placeholder from a substituted value.
    pub fn unlink_situation_template(&self, observations: &[&str]) -> anyhow::Result<usize> {
        let key = SituationKey::new(observations)?;
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let has_template: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('turn_members')
                           WHERE name='template_hash')",
            [],
            |row| row.get(0),
        )?;
        if !has_template {
            return Ok(0);
        }
        Ok(conn.execute(
            "UPDATE turn_members SET template_hash=NULL WHERE template_hash IN (?1, ?2)",
            params![
                key.template.as_slice(),
                key.legacy_template.as_ref().map(|v| v.as_slice())
            ],
        )?)
    }

    /// Summarize committed ledger outcomes across all prior deliveries for a
    /// bounded set of candidate memory keys. Strictly enforces content-version
    /// matching (`m.content_hash = t.delivered_hash`), audience visibility
    /// (`scope_rank` and `VIS_RANK_SQL`), clock boundaries (`committed_at < before`),
    /// active-session exclusion, and non-void committed state. Unreported
    /// exposures contribute nothing.
    pub fn ledger_outcomes_for_keys(
        &self,
        keys: &[&str],
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
    ) -> anyhow::Result<HashMap<String, LedgerOutcomeSummary>> {
        self.read_ledger(keys, visibility, before, active_session, None)
    }

    /// What ranking needs of [Self::ledger_outcomes_for_keys], without
    /// reading every delivery these sources ever had. Uses of a source that
    /// no session rejected are counted up to `enough` sessions. Ignored
    /// sessions are not counted at all.
    #[doc(hidden)]
    pub fn ledger_verdicts_for_keys(
        &self,
        keys: &[&str],
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
        enough: usize,
    ) -> anyhow::Result<HashMap<String, LedgerOutcomeSummary>> {
        // A read-only file from before the use clock lacks its index.
        let enough = self.has_use_clock.then_some(enough);
        self.read_ledger(keys, visibility, before, active_session, enough)
    }

    fn read_ledger(
        &self,
        keys: &[&str],
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
        enough: Option<usize>,
    ) -> anyhow::Result<HashMap<String, LedgerOutcomeSummary>> {
        let mut out = HashMap::new();
        if keys.is_empty() {
            return Ok(out);
        }
        let conn = self.read_conn();
        let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        if !has_ledger_entries(&conn)? {
            return Ok(out);
        }

        // IDs are opaque. Trimming the value changes which session is excluded.
        let active = active_session.filter(|s| !s.trim().is_empty());
        let (rank, cutoff) = (visibility_rank(visibility), connection_cutoff(before));
        let keys = serde_json::to_string(keys)?;
        let queries = self.ledger_queries();
        let mut stmt = conn.prepare_cached(match enough {
            Some(_) => &queries.verdicts,
            None => &queries.summary,
        })?;
        let mut rows = match enough {
            Some(enough) => stmt.query(params![rank, active, cutoff, keys, enough])?,
            None => stmt.query(params![rank, active, cutoff, keys])?,
        };
        while let Some(row) = rows.next()? {
            let summary = LedgerOutcomeSummary {
                used_sessions: row.get(1)?,
                wrong_sessions: row.get(2)?,
                mixed_sessions: row.get(3)?,
                ignored_sessions: row.get(4)?,
            };
            if summary != LedgerOutcomeSummary::default() {
                out.insert(row.get(0)?, summary);
            }
        }
        Ok(out)
    }

    /// Current source keys with at least one eligible Wrong or mixed
    /// report. Use before measuring which terms repeat across exchanges.
    pub fn disputed_source_keys(
        &self,
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
    ) -> anyhow::Result<HashSet<String>> {
        let conn = self.read_conn();
        let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        if !has_ledger_entries(&conn)? {
            return Ok(HashSet::new());
        }
        let active = active_session.filter(|s| !s.trim().is_empty());
        let mut stmt = conn.prepare_cached(&self.ledger_queries().disputed)?;
        let rows = stmt.query_map(
            params![
                visibility_rank(visibility),
                active,
                connection_cutoff(before)
            ],
            |r| r.get(0),
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Place every session that rejected a source by where it was *served*
    /// the source, not only by where it reported. A run often learns that a
    /// source failed one observation later, so its report names another
    /// window than the delivery that supplied the source.
    ///
    /// A rejecting session is elsewhere only if it has an ID and each
    /// delivery of this version to it, reported or not, can be placed in an
    /// observed window other than this one and its template. A commit clears
    /// the links of unreported rows. Such a delivery is placed by another
    /// row of the same delivery that this reader may see. A delivery without
    /// any link, an ordinary turn or a voided one, cannot be placed, and its
    /// session is here. A delivery without a report never counts for or
    /// against a source unless the same session rejected it.
    ///
    /// Reports follow the rules of [Self::ledger_outcomes_for_keys]. A use
    /// committed at the same instant as a rejection is not later. A source
    /// without a rejection is absent.
    pub fn dispute_records(
        &self,
        keys: &[&str],
        situation: &SituationKey,
        visibility: Visibility,
        before: DateTime<Utc>,
        active_session: Option<&str>,
    ) -> anyhow::Result<HashMap<String, DisputeRecord>> {
        if keys.is_empty() {
            return Ok(HashMap::new());
        }
        let conn = self.read_conn();
        let conn = conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        if !has_ledger_entries(&conn)? {
            return Ok(HashMap::new());
        }
        let linked: bool = conn
            .prepare_cached(
                "SELECT COUNT(*) = 2 FROM pragma_table_info('turn_members')
                 WHERE name IN ('situation_hash','template_hash')",
            )?
            .query_row([], |row| row.get(0))?;
        if !linked {
            return Ok(HashMap::new());
        }
        let active = active_session.filter(|s| !s.trim().is_empty());
        let mut stmt = conn.prepare_cached(&self.ledger_queries().records)?;
        let mut rows = stmt.query(params![
            visibility_rank(visibility),
            active,
            connection_cutoff(before),
            serde_json::to_string(keys)?,
            situation.exact.as_slice(),
            situation.template.as_slice(),
            // Never NULL, so that the comparison is never unknown.
            situation
                .legacy_template
                .as_ref()
                .map_or(situation.template.as_slice(), |v| v.as_slice()),
        ])?;
        let mut out = HashMap::new();
        while let Some(row) = rows.next()? {
            out.insert(
                row.get(0)?,
                DisputeRecord {
                    here: row.get(1)?,
                    elsewhere: row.get(2)?,
                    used_exact: row.get(3)?,
                    used_template: row.get(4)?,
                    later_exact: row.get(5)?,
                    later_template: row.get(6)?,
                    wrong_unanswered: row.get(7)?,
                    mixed_unanswered: row.get(8)?,
                    here_unanswered: row.get(9)?,
                    witness: row.get(10)?,
                },
            );
        }
        Ok(out)
    }

    fn ledger_queries(&self) -> &'static LedgerQueries {
        use std::sync::OnceLock;
        static OBSERVED: OnceLock<LedgerQueries> = OnceLock::new();
        static LEGACY: OnceLock<LedgerQueries> = OnceLock::new();
        let cache = if self.has_observed_at {
            &OBSERVED
        } else {
            &LEGACY
        };
        cache.get_or_init(|| {
            let at = self.observation_time();
            let observed = utc_read(at);
            let committed = utc_read("e.committed_at");
            let delivered = utc_read("e.delivered_at");
            let since = utc_read("COALESCE(m.valid_from,m.created_at)");
            let until = utc_read("m.valid_to");
            // IN deduplicates candidates. One bound JSON array gives all pool
            // sizes the same cached query plan, parameter count, and snapshot.
            let tables = "FROM turn_members t
                    JOIN turn_events e USING(occurrence_id)
                    JOIN memories m ON m.id = t.memory_id AND m.content_hash = t.delivered_hash";
            let reported = |observed: &str| {
                format!(
                    "t.scope_rank >= ?1 AND e.voided_at IS NULL AND e.committed_at IS NOT NULL
                      AND (?2 IS NULL OR e.session_id IS NULL OR e.session_id <> ?2)
                      AND {observed} <= {delivered} AND {delivered} <= {committed}
                      AND {committed} < ?3"
                )
            };
            let since_observed = reported(&observed);
            let outside = super::prior_source("?2");
            let current = format!("{VIS_RANK_SQL} >= ?1 AND {since} <= ?3 AND ?3 < {until} AND {outside}");
            let eligible = format!("{since_observed} AND {current}");
            const BUCKET: &str =
                "CASE WHEN e.session_id IS NOT NULL AND length(trim(e.session_id)) > 0
                      THEN 's:' || e.session_id
                      ELSE 'o:' || e.occurrence_id
                 END";
            let summary = format!(
                "WITH sessions AS (
                    SELECT m.key AS mem_key, {BUCKET} AS bucket,
                           MAX(CASE WHEN t.outcome = 'used' THEN 1 ELSE 0 END) AS has_u,
                           MAX(CASE WHEN t.outcome = 'wrong' THEN 1 ELSE 0 END) AS has_w,
                           MAX(CASE WHEN t.outcome = 'ignored' THEN 1 ELSE 0 END) AS has_i
                    {tables}
                    WHERE m.key IN (SELECT value FROM json_each(?4) WHERE value <> '')
                      AND +t.outcome IN ('used', 'wrong', 'ignored')
                      AND {eligible}
                    GROUP BY m.key, bucket
                 )
                 SELECT mem_key,
                        SUM(CASE WHEN has_u = 1 AND has_w = 0 THEN 1 ELSE 0 END),
                        SUM(CASE WHEN has_w = 1 AND has_u = 0 THEN 1 ELSE 0 END),
                        SUM(CASE WHEN has_u = 1 AND has_w = 1 THEN 1 ELSE 0 END),
                        SUM(CASE WHEN has_i = 1 AND has_u = 0 AND has_w = 0 THEN 1 ELSE 0 END)
                 FROM sessions
                 GROUP BY mem_key"
            );
            // The same without ignored sessions, and with a limit ?5 on the
            // uses of a source that nobody rejected. Most deliveries of a
            // ledger that has seen much use were never reported or ignored.
            // The two indexes lead past them. Every ID is at least '': that
            // bound only makes SQLite prefer the index that starts with the
            // memory to an old one on the outcome alone.
            const LEDGER: &str = "turn_members t CROSS JOIN turn_events e USING(occurrence_id)";
            const USED: &str = "t.memory_id = m.id AND t.delivered_hash = m.content_hash
                      AND t.used_at_utc > '' AND +t.outcome = 'used'";
            const WRONG: &str = "t.memory_id = m.id AND t.delivered_hash = m.content_hash
                      AND t.occurrence_id >= '' AND t.outcome = 'wrong'";
            let since_seen = reported("m.observed");
            let verdicts = format!(
                "WITH notes AS MATERIALIZED (
                    SELECT m.id, m.key, m.content_hash, {observed} AS observed,
                           EXISTS (SELECT 1 FROM {LEDGER}
                                   WHERE {WRONG} AND {since_observed}) AS rejected
                    FROM memories m
                    WHERE m.key IN (SELECT value FROM json_each(?4) WHERE value <> '')
                      AND {current}
                 )
                 SELECT m.key,
                        (SELECT COUNT(*) FROM (
                            SELECT DISTINCT {BUCKET} FROM {LEDGER}
                            WHERE {USED} AND {since_seen} LIMIT ?5)),
                        0, 0, 0
                 FROM notes m WHERE NOT m.rejected
                 UNION ALL
                 SELECT mem_key, SUM(has_u AND NOT has_w), SUM(has_w AND NOT has_u),
                        SUM(has_u AND has_w), 0
                 FROM (SELECT mem_key, MAX(used) AS has_u, MAX(NOT used) AS has_w
                       FROM (SELECT m.key AS mem_key, {BUCKET} AS bucket, 1 AS used
                             FROM notes m CROSS JOIN {LEDGER}
                             WHERE m.rejected AND {USED} AND {since_seen}
                             UNION ALL
                             SELECT m.key, {BUCKET}, 0
                             FROM notes m CROSS JOIN {LEDGER}
                             WHERE m.rejected AND {WRONG} AND {since_seen})
                       GROUP BY mem_key, bucket)
                 GROUP BY mem_key"
            );
            let disputed = format!(
                "SELECT DISTINCT m.key {tables}
                 WHERE t.outcome='wrong' AND m.key<>'' AND {eligible}"
            );
            // The query of [Self::dispute_records]. ?5 to ?7 are the exact,
            // template and pre-upgrade template of the live situation. This
            // is what a reader may see of one row of a delivery, for the
            // source and for any other row that places the delivery.
            let readable = format!(
                "t.scope_rank >= ?1 AND {VIS_RANK_SQL} >= ?1
                 AND m.content_hash = t.delivered_hash AND {since} <= ?3 AND ?3 < {until} AND {outside}"
            );
            const HERE: &str =
                "(t.situation_hash = ?5 OR t.template_hash = ?6 OR t.template_hash = ?7)";
            let records = format!(
                "WITH reports AS MATERIALIZED (
                    SELECT m.key AS mem_key, m.id AS mem_id,
                           CASE WHEN length(trim(e.session_id)) > 0 THEN e.session_id END AS session,
                           CASE WHEN length(trim(e.session_id)) > 0 THEN 's:' || e.session_id
                                ELSE 'o:' || e.occurrence_id END AS bucket,
                           MAX(CASE WHEN t.outcome='wrong' THEN {committed} END) AS rejected,
                           MAX(CASE WHEN t.outcome='wrong' THEN {committed} || e.occurrence_id END) AS receipt,
                           MAX(CASE WHEN t.outcome='used' THEN {committed} END) AS used,
                           MAX(CASE WHEN t.outcome='used' AND t.situation_hash = ?5
                                    THEN {committed} END) AS used_exact,
                           MAX(CASE WHEN t.outcome='used'
                                     AND (t.situation_hash = ?5 OR t.template_hash = ?6)
                                    THEN {committed} END) AS used_template
                    FROM turn_members t
                    JOIN turn_events e USING(occurrence_id)
                    JOIN memories m ON m.id = t.memory_id
                    WHERE m.key IN (SELECT value FROM json_each(?4) WHERE value <> '')
                      AND +t.outcome IN ('used','wrong') AND {readable}
                      AND e.voided_at IS NULL AND e.committed_at IS NOT NULL
                      AND (?2 IS NULL OR e.session_id IS NULL OR e.session_id <> ?2)
                      AND {observed} <= {delivered} AND {delivered} <= {committed}
                      AND {committed} < ?3
                    GROUP BY m.key, bucket
                 ),
                 -- One pass over the deliveries of each rejected source. The inner
                 -- query reads `t` and `m` of its own, and only for a delivery
                 -- whose row for the source has lost its link.
                 placed AS MATERIALIZED (
                    SELECT m.id AS mem_id, e.session_id AS session,
                           MAX(CASE WHEN t.situation_hash IS NOT NULL AND t.template_hash IS NOT NULL
                                    THEN {HERE}
                                    ELSE COALESCE((
                                        SELECT {HERE}
                                        FROM turn_members t JOIN memories m ON m.id = t.memory_id
                                        WHERE t.occurrence_id = e.occurrence_id
                                          AND t.situation_hash IS NOT NULL
                                          AND t.template_hash IS NOT NULL AND {readable}
                                        LIMIT 1), 1)
                               END) AS here
                    FROM turn_members t
                    JOIN turn_events e USING(occurrence_id)
                    JOIN memories m ON m.id = t.memory_id
                    WHERE t.memory_id IN (SELECT mem_id FROM reports WHERE rejected IS NOT NULL)
                      AND (t.memory_id, e.session_id) IN (
                          SELECT mem_id, session FROM reports WHERE rejected IS NOT NULL)
                      AND {readable} AND {observed} <= {delivered} AND {delivered} < ?3
                    GROUP BY m.id, e.session_id
                 ),
                 runs AS MATERIALIZED (
                    SELECT r.*, CASE WHEN r.rejected IS NOT NULL THEN COALESCE(p.here, 1) END AS here
                    FROM reports r LEFT JOIN placed p USING(mem_id, session)
                 ),
                 marks AS MATERIALIZED (
                    SELECT mem_key,
                           COALESCE(MAX(CASE WHEN here = 1 THEN rejected END), '') AS rejected_here,
                           MAX(CASE WHEN here = 1 THEN receipt END) AS receipt,
                           COALESCE(MAX(CASE WHEN rejected IS NULL THEN used END), '') AS clean_use,
                           COALESCE(MAX(CASE WHEN rejected IS NULL THEN used_template END), '')
                               AS clean_use_here
                    FROM runs GROUP BY mem_key HAVING COUNT(rejected) > 0
                 )
                 SELECT k.mem_key,
                        COUNT(*) FILTER (WHERE here = 1),
                        COUNT(*) FILTER (WHERE here = 0),
                        COUNT(used_exact) FILTER (WHERE rejected IS NULL),
                        COUNT(used_template) FILTER (WHERE rejected IS NULL),
                        COUNT(*) FILTER (WHERE rejected IS NULL AND used_exact > rejected_here),
                        COUNT(*) FILTER (WHERE rejected IS NULL AND used_template > rejected_here),
                        COUNT(*) FILTER (WHERE used IS NULL AND rejected >=
                            CASE here WHEN 1 THEN clean_use_here ELSE clean_use END),
                        COUNT(*) FILTER (WHERE used IS NOT NULL AND rejected >=
                            CASE here WHEN 1 THEN clean_use_here ELSE clean_use END),
                        COUNT(*) FILTER (WHERE here = 1 AND rejected >= clean_use_here),
                        substr(k.receipt, 30)
                 FROM marks k JOIN runs USING(mem_key)
                 GROUP BY k.mem_key"
            );
            LedgerQueries {
                summary,
                verdicts,
                disputed,
                records,
            }
        })
    }
}

struct LedgerQueries {
    summary: String,
    verdicts: String,
    disputed: String,
    records: String,
}

fn has_ledger_entries(conn: &Connection) -> anyhow::Result<bool> {
    let has_ledger: bool = conn
        .prepare_cached(
            "SELECT COUNT(*) = 2 FROM sqlite_master
             WHERE type='table' AND name IN ('turn_members','turn_events')",
        )?
        .query_row([], |r| r.get(0))?;
    Ok(has_ledger
        && conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM turn_members)")?
            .query_row([], |r| r.get::<_, bool>(0))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite_store::{parse_store_time, VALID_TO_SENTINEL};

    #[test]
    fn disputed_lookup_uses_the_partial_index() -> anyhow::Result<()> {
        let store = SqliteStore::open_in_memory()?;
        let conn = store.conn();
        let sql = format!("EXPLAIN QUERY PLAN {}", store.ledger_queries().disputed);
        let plan = conn
            .prepare(&sql)?
            .query_map(params![3, "live", "2025-06-01 00:00:00"], |r| {
                r.get::<_, String>(3)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .join("\n");
        assert!(plan.contains("idx_turn_members_wrong"), "{plan}");
        Ok(())
    }

    #[test]
    fn ledger_summary_seeks_only_the_requested_memories_and_their_receipts() -> anyhow::Result<()> {
        let store = SqliteStore::open_in_memory()?;
        let conn = store.conn();
        let sql = format!("EXPLAIN QUERY PLAN {}", store.ledger_queries().summary);
        for old_schema in [false, true] {
            if old_schema {
                conn.execute_batch(
                    "CREATE INDEX idx_turn_members_outcome ON turn_members(outcome)",
                )?;
            }
            let plan = conn
                .prepare(&sql)?
                .query_map(
                    params![3, "live", "2025-06-01 00:00:00", r#"["guide","manual"]"#],
                    |row| row.get::<_, String>(3),
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .join("\n");
            for seek in [
                "SEARCH m ",
                "(key=?)",
                "SEARCH t ",
                "(memory_id=?)",
                "SEARCH e ",
            ] {
                assert!(plan.contains(seek), "missing {seek}: {plan}");
            }
            assert!(!plan.contains("idx_turn_members_outcome"), "{plan}");
        }
        Ok(())
    }

    #[test]
    fn verdicts_agree_with_the_full_summary() -> anyhow::Result<()> {
        let store = SqliteStore::open_in_memory()?;
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut pick = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) as usize % n
        };
        let clock = |hour: usize| format!("2025-01-{:02}T{:02}:00:00Z", 1 + hour / 24, hour % 24);
        let keys = ["m0", "m1", "m2", "m3", "m4", "m5", "absent", ""];
        // Uses below and above the limit, plain rejections, contradictions.
        let mut seen = [0; 4];
        for _ in 0..50 {
            {
                let conn = store.conn();
                conn.execute_batch("DELETE FROM turn_events; DELETE FROM memories;")?;
                for (m, key) in keys.iter().take(6).enumerate() {
                    let until = [VALID_TO_SENTINEL.to_owned(), clock(100 + pick(100))];
                    conn.execute(
                        "INSERT INTO memories(id,key,content,visibility,content_hash,created_at,valid_to)
                         VALUES(?1,?2,'text',?3,'h',?4,?5)",
                        params![
                            format!("id{m}"),
                            key,
                            ["private", "team", "public"][pick(3)],
                            clock(pick(60)),
                            until[usize::from(pick(6) == 0)],
                        ],
                    )?;
                }
                for n in 0..60 {
                    let (turn, at) = (format!("t{n:02}"), 40 + pick(100));
                    let session = [None, Some(String::new()), Some(" ".into())];
                    let session = match pick(8) {
                        none @ 0..=2 => session[none].clone(),
                        _ => Some(format!("run-{}", pick(12))),
                    };
                    let committed = (pick(8) > 0).then(|| clock(at + pick(12)));
                    // Reports arrive before or after the delivery closes.
                    let early = pick(2) == 0;
                    conn.execute(
                        "INSERT INTO turn_events(occurrence_id,delivery_digest,session_id,policy,
                             delivered_at,committed_at,voided_at)
                         VALUES(?1,'d',?2,'p',?3,?4,?5)",
                        params![
                            turn,
                            session,
                            clock(at),
                            committed.as_ref().filter(|_| early),
                            (pick(10) == 0).then(|| clock(at + 1)),
                        ],
                    )?;
                    for (m, key) in keys.iter().take(6).enumerate() {
                        let outcome = match pick(6) {
                            0 => continue,
                            1 if m % 2 == 0 => "wrong",
                            1 | 2 => "ignored",
                            3 => "unreported",
                            _ => "used",
                        };
                        conn.execute(
                            "INSERT INTO turn_members(occurrence_id,rank,memory_id,memory_key,
                                 outcome,delivered_hash,scope_rank)
                             VALUES(?1,?2,?3,?4,?5,?6,?7)",
                            params![
                                turn,
                                m,
                                format!("id{m}"),
                                key,
                                outcome,
                                ["h", "h", "h", "old"][pick(4)],
                                pick(4),
                            ],
                        )?;
                    }
                    if !early {
                        conn.execute(
                            "UPDATE turn_events SET committed_at=?2 WHERE occurrence_id=?1",
                            params![turn, committed],
                        )?;
                    }
                }
            }
            let before = parse_store_time(&clock(80 + pick(80))).unwrap();
            for scope in [Visibility::Private, Visibility::Team, Visibility::Public] {
                for live in [None, Some("run-3"), Some(" ")] {
                    let full = store.ledger_outcomes_for_keys(&keys, scope, before, live)?;
                    for enough in [1, 2, 3, 1000] {
                        let verdicts =
                            store.ledger_verdicts_for_keys(&keys, scope, before, live, enough)?;
                        for key in keys {
                            let full = full.get(key).copied().unwrap_or_default();
                            let known = full.used_sessions.min(enough);
                            let rejected = full.wrong_sessions + full.mixed_sessions > 0;
                            let expected = LedgerOutcomeSummary {
                                used_sessions: if rejected { full.used_sessions } else { known },
                                ignored_sessions: 0,
                                ..full
                            };
                            assert_eq!(
                                verdicts.get(key).copied().unwrap_or_default(),
                                expected,
                                "{key} {scope:?} {live:?} {enough}"
                            );
                            seen[0] += usize::from(!rejected && known > 0 && known < enough);
                            seen[1] += usize::from(!rejected && full.used_sessions > enough);
                            seen[2] += usize::from(full.wrong_sessions > 0);
                            seen[3] += usize::from(full.mixed_sessions > 0);
                        }
                    }
                }
            }
        }
        assert!(seen.iter().all(|n| *n > 500), "{seen:?}");
        Ok(())
    }

    /// Ranking must not get slower with every delivery there ever was.
    #[test]
    fn verdicts_take_no_more_work_after_long_use() -> anyhow::Result<()> {
        let store = SqliteStore::open_in_memory()?;
        let conn = store.conn();
        conn.execute_batch(
            "INSERT INTO memories(id,key,content,visibility,content_hash,created_at)
             VALUES('good','good','text','team','h','2025-01-01T00:00:00Z'),
                   ('bad','bad','text','team','h','2025-01-01T00:00:00Z'),
                   ('other','other','text','team','h','2025-01-01T00:00:00Z')",
        )?;
        let deliver = |id: &str, outcome: &str, turns: std::ops::Range<usize>| {
            turns.into_iter().try_for_each(|n| -> anyhow::Result<()> {
                let turn = format!("{id} {outcome} {n:04}");
                conn.execute(
                    "INSERT INTO turn_events(occurrence_id,delivery_digest,session_id,policy,
                         delivered_at,committed_at)
                     VALUES(?1,'d',?1,'p','2025-01-02T00:00:00Z','2025-01-02T01:00:00Z')",
                    [&turn],
                )?;
                conn.execute(
                    "INSERT INTO turn_members(occurrence_id,rank,memory_id,memory_key,outcome,
                         delivered_hash,scope_rank)
                     VALUES(?1,0,?2,?2,?3,'h',3)",
                    [&turn, id, outcome],
                )?;
                Ok(())
            })
        };
        let steps = || -> anyhow::Result<i32> {
            let mut stmt = conn.prepare(&store.ledger_queries().verdicts)?;
            let mut found = stmt
                .query_map(
                    params![0, "live", "2025-06-01 00:00:00", r#"["good","bad"]"#, 3],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?
                .collect::<rusqlite::Result<Vec<(String, usize, usize)>>>()?;
            found.sort();
            assert_eq!(found, [("bad".into(), 4, 4), ("good".into(), 3, 0)]);
            Ok(stmt.get_status(rusqlite::StatementStatus::VmStep))
        };
        for id in ["good", "bad", "other"] {
            for outcome in ["used", "ignored", "unreported", "wrong"] {
                if (id, outcome) != ("good", "wrong") {
                    deliver(id, outcome, 0..4)?;
                }
            }
        }
        let few = steps()?;
        for (id, outcome) in [
            ("good", "used"),
            ("good", "ignored"),
            ("good", "unreported"),
            ("bad", "ignored"),
            ("bad", "unreported"),
            ("other", "used"),
            ("other", "wrong"),
        ] {
            deliver(id, outcome, 4..400)?;
            assert_eq!(steps()?, few, "after more of {id} {outcome}");
        }
        // An older program can put its index on the outcome alone back.
        conn.execute_batch("CREATE INDEX idx_turn_members_outcome ON turn_members(outcome)")?;
        assert_eq!(steps()?, few);
        Ok(())
    }

    #[test]
    fn dispute_records_seek_only_the_requested_memories_and_their_receipts() -> anyhow::Result<()> {
        let store = SqliteStore::open_in_memory()?;
        let conn = store.conn();
        let sql = format!("EXPLAIN QUERY PLAN {}", store.ledger_queries().records);
        let window = [0_u8; 32];
        // A pre-upgrade index on the outcome alone must not drive the join.
        for old_schema in [false, true] {
            if old_schema {
                conn.execute_batch(
                    "CREATE INDEX idx_turn_members_outcome ON turn_members(outcome)",
                )?;
            }
            let plan = conn
                .prepare(&sql)?
                .query_map(
                    params![
                        3,
                        "live",
                        "2025-06-01 00:00:00",
                        r#"["guide","manual"]"#,
                        window.as_slice(),
                        window.as_slice(),
                        window.as_slice()
                    ],
                    |row| row.get::<_, String>(3),
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .join("\n");
            for seek in [
                "SEARCH m ",
                "(key=?)",
                "SEARCH t ",
                "(memory_id=?)",
                "SEARCH e ",
            ] {
                assert!(plan.contains(seek), "missing {seek}: {plan}");
            }
            assert!(!plan.contains("idx_turn_members_outcome"), "{plan}");
        }
        Ok(())
    }

    /// The function alone, then every ledger read with it and without it.
    #[test]
    fn the_fast_clock_changes_no_answer() -> anyhow::Result<()> {
        use super::super::utc_sql;
        use rusqlite::functions::FunctionFlags;
        let store = SqliteStore::open_in_memory()?;
        // A small generator keeps every failure repeatable.
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut pick = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) as usize % n
        };
        let days = [
            "2025-01-01",
            "2025-01-02",
            "2025-01-02",
            "2025-01-03",
            "2024-02-29",
            "2025-02-29",
            "2025-02-30",
            "2025-04-31",
            "1900-02-29",
            "2000-02-29",
            "0000-01-01",
            "9999-12-31",
            "2025-00-10",
            "2025-13-10",
            "2025-01-00",
            "2025-01-32",
            "2025-1-02",
            "+025-01-02",
            "12025-01-02",
            "2025/01/02",
            "",
        ];
        let clocks = [
            "00:00:00", "12:00:00", "12:00:01", "23:59:59", "24:00:00", "12:60:00", "12:00:60",
            "12:00", "1:00:00", "-1:00:00", "12:00:0x",
        ];
        let fractions = [
            "",
            ".1",
            ".10",
            ".000000001",
            ".999999999",
            ".9999999999",
            ".",
            ".5x",
            ",5",
        ];
        let zones = [
            "", "Z", "z", "+00:00", "-00:00", "+05:45", "-14:00", "+77:00", " Z", "ZZ", "+0000",
            " ",
        ];
        // Every combination, so that no rare date is left to chance.
        let mut fast = 0;
        {
            let conn = store.conn();
            let mut both = conn.prepare(&format!("SELECT spectral_utc(?1), {}", utc_sql("?1")))?;
            for day in days {
                for gap in ["T", " ", "t", ""] {
                    for time in clocks {
                        for fraction in fractions {
                            for zone in zones {
                                let at = format!("{day}{gap}{time}{fraction}{zone}");
                                let (new, old): (Option<String>, Option<String>) =
                                    both.query_row([&at], |r| Ok((r.get(0)?, r.get(1)?)))?;
                                if new.is_some() {
                                    assert_eq!(new, old, "{at:?}");
                                    fast += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        // 8 real dates, 2 separators, 4 times, 6 fractions, 3 ways to write UTC.
        assert_eq!(fast, 8 * 2 * 4 * 6 * 3);

        let mut clock = |odd: bool| {
            // Mostly close, ordinary times, so that their order decides.
            let some = |all: usize, few: usize| if odd { all } else { few };
            format!(
                "{}{}{}{}{}",
                days[pick(some(days.len(), 4))],
                ["T", " ", "t", ""][pick(some(4, 2))],
                clocks[pick(some(clocks.len(), 4))],
                fractions[pick(some(fractions.len(), 6))],
                zones[pick(some(zones.len(), 7))],
            )
        };
        let windows: [&[&str]; 3] = [
            &["opened", "row 1"],
            &["opened", "row 2"],
            &["shut", "row 1"],
        ];
        let mut seen = [0; 4];
        for _ in 0..80 {
            {
                let conn = store.conn();
                conn.execute_batch("DELETE FROM turn_events; DELETE FROM memories;")?;
                for m in 0..4 {
                    let odd = m == 3;
                    conn.execute(
                        "INSERT INTO memories(id,key,content,visibility,content_hash,created_at,
                                              content_observed_at,valid_from,valid_to)
                         VALUES(?1,?1,'text','team','h',?2,?3,?4,?5)",
                        params![
                            format!("m{m}"),
                            clock(odd),
                            (m == 1).then(|| clock(odd)),
                            (m == 2).then(|| clock(odd)),
                            if m == 0 {
                                "9999-12-31T23:59:59.999Z".into()
                            } else {
                                clock(true)
                            },
                        ],
                    )?;
                }
                for n in 0..60 {
                    let key = SituationKey::new(windows[n % 3])?;
                    conn.execute(
                        "INSERT INTO turn_events(occurrence_id,delivery_digest,session_id,policy,
                                                 delivered_at,committed_at)
                         VALUES(?1,'d',?2,'p',?3,?4)",
                        params![
                            format!("t{n:02}"),
                            format!("run-{}", n / 2),
                            if n % 4 == 0 {
                                "2024-12-31 10:00:00".into()
                            } else {
                                clock(n % 7 == 0)
                            },
                            (n % 9 != 0).then(|| clock(n % 11 == 0)),
                        ],
                    )?;
                    for m in 0..4 {
                        conn.execute(
                            "INSERT INTO turn_members(occurrence_id,rank,memory_id,memory_key,outcome,
                                 delivered_hash,scope_rank,situation_hash,template_hash)
                             VALUES(?1,?2,?3,?3,?4,'h',3,?5,?6)",
                            params![
                                format!("t{n:02}"),
                                m,
                                format!("m{m}"),
                                ["used", "wrong", "ignored", "used"][(n + m + n / 7) % 4],
                                key.exact.as_slice(),
                                key.template.as_slice(),
                            ],
                        )?;
                    }
                }
            }
            let before = parse_store_time("2025-01-03T12:00:00.5Z").unwrap();
            let read = || -> anyhow::Result<[String; 4]> {
                let keys = ["m0", "m1", "m2", "m3"];
                let (scope, live) = (Visibility::Team, Some("run-7"));
                let mut summary: Vec<_> = store
                    .ledger_outcomes_for_keys(&keys, scope, before, live)?
                    .into_iter()
                    .collect();
                summary.sort_by(|a, b| a.0.cmp(&b.0));
                let mut disputed: Vec<_> = store
                    .disputed_source_keys(scope, before, live)?
                    .into_iter()
                    .collect();
                disputed.sort();
                let here = SituationKey::new(windows[0])?;
                let mut records: Vec<_> = store
                    .dispute_records(&keys, &here, scope, before, live)?
                    .into_iter()
                    .collect();
                records.sort_by(|a, b| a.0.cmp(&b.0));
                let exact = store.situation_outcomes(windows[0], scope, before, live)?;
                let similar =
                    store.situation_outcomes_by_template(windows[0], scope, before, live, true)?;
                let shown = |empty: bool, text: String| if empty { String::new() } else { text };
                Ok([
                    shown(summary.is_empty(), format!("{summary:?}")),
                    shown(disputed.is_empty(), format!("{disputed:?}")),
                    shown(records.is_empty(), format!("{records:?}")),
                    shown(
                        exact.is_empty() && similar.is_empty(),
                        format!("{exact:?} {similar:?}"),
                    ),
                ])
            };
            let new = read()?;
            // Without a result from the function only the shared SQL is left.
            store.conn().create_scalar_function(
                "spectral_utc",
                1,
                FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
                |_| Ok(None::<String>),
            )?;
            let old = read()?;
            super::super::set_up_connection(&store.conn())?;
            assert_eq!(new, old);
            for (count, text) in seen.iter_mut().zip(&new) {
                *count += usize::from(!text.is_empty());
            }
        }
        assert!(
            seen.iter().all(|n| *n >= 30),
            "too few answers to compare: {seen:?}"
        );
        Ok(())
    }
}
