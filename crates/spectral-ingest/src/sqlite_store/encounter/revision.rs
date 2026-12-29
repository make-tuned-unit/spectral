//! Guard the interval between reading an eligible history and dispatching a
//! delivery. Membership can change without a single byte of the text changing.
use super::{PriorWindow, SqliteStore};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, MAIN_DB};
use spectral_core::visibility::Visibility;
use std::sync::{Arc, Mutex, Weak};

/// A write landed while an answer was gathered. Nothing was recorded, and
/// asking again reads the new state.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Changed(pub &'static str);

/// Local to one open brain. Includes changes to episode order, speaker/source
/// metadata and session membership. A write on another handle conservatively
/// ends the interval. Local exposure and use bookkeeping leave it intact.
#[derive(Clone, Debug)]
pub struct EvidenceRevision {
    owner: Weak<Mutex<Connection>>,
    revision: (u64, i64, u64),
}

impl EvidenceRevision {
    /// The narrower content projection used by document and message lookup.
    pub fn primary(&self) -> (u64, i64) {
        (self.revision.0, self.revision.1)
    }

    pub(in crate::sqlite_store) fn belongs_to(&self, store: &SqliteStore) -> bool {
        self.owner.ptr_eq(&Arc::downgrade(&store.conn))
    }

    pub(in crate::sqlite_store) fn verify_locked(&self, db: &Connection) -> Result<()> {
        ensure!(
            self.revision == current(db)?,
            Changed("primary memory or session membership changed while gathering turn evidence")
        );
        Ok(())
    }

    /// Compare only on the original writer connection. Never compare
    /// data_version counters from two different SQLite handles.
    pub fn verify(&self, store: &SqliteStore) -> Result<()> {
        ensure!(
            self.belongs_to(store),
            "evidence belongs to a different brain"
        );
        let conn = store
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        self.verify_locked(&conn)
    }
}

fn current(db: &Connection) -> Result<(u64, i64, u64)> {
    let (local, external, _) = SqliteStore::projection_revision(db)?;
    let extra = if db.is_readonly(MAIN_DB)? {
        0
    } else {
        db.prepare_cached("SELECT n FROM temp.evidence_changes")?
            .query_row([], |row| row.get(0))?
    };
    Ok((local, external, extra))
}

impl SqliteStore {
    /// The same eligibility checks apply to workflows, Harmony and turn
    /// receipts. Install the extra tracking only on the first such read.
    pub fn evidence_revision(&self) -> Result<EvidenceRevision> {
        let db = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        if self.evidence_tracking.get().is_none() && !db.is_readonly(MAIN_DB)? {
            db.execute_batch(
                "CREATE TEMP TABLE IF NOT EXISTS evidence_changes(n INTEGER NOT NULL);
                 INSERT INTO evidence_changes SELECT 0 WHERE NOT EXISTS (
                     SELECT 1 FROM evidence_changes);
                 CREATE TEMP TRIGGER IF NOT EXISTS evidence_metadata
                 AFTER UPDATE OF wing,episode_id,source ON main.memories
                 WHEN OLD.wing IS NOT NEW.wing OR OLD.episode_id IS NOT NEW.episode_id
                      OR OLD.source IS NOT NEW.source
                 BEGIN UPDATE evidence_changes SET n=n+1; END;
                 CREATE TEMP TRIGGER IF NOT EXISTS evidence_link
                 AFTER INSERT ON main.memory_sessions
                 BEGIN UPDATE evidence_changes SET n=n+1; END;
                 CREATE TEMP TRIGGER IF NOT EXISTS evidence_relink
                 AFTER UPDATE OF memory_id,session_id ON main.memory_sessions
                 WHEN OLD.memory_id IS NOT NEW.memory_id OR OLD.session_id IS NOT NEW.session_id
                 BEGIN UPDATE evidence_changes SET n=n+1; END;
                 CREATE TEMP TRIGGER IF NOT EXISTS evidence_unlink
                 AFTER DELETE ON main.memory_sessions
                 BEGIN UPDATE evidence_changes SET n=n+1; END;",
            )?;
            // Initialization is serialized by the connection lock above.
            self.evidence_tracking.get_or_init(|| ());
        }
        Ok(EvidenceRevision {
            owner: Arc::downgrade(&self.conn),
            revision: current(&db)?,
        })
    }
}

/// Reuse a set of eligible ordered runs only between its nearest time
/// boundaries, at the original clearance, on the same brain and session.
pub(super) struct EpisodeScope {
    revision: EvidenceRevision,
    session: Option<String>,
    visibility: Visibility,
    since: DateTime<Utc>,
    until: Option<DateTime<Utc>>,
}

impl EpisodeScope {
    pub(super) fn start(
        store: &SqliteStore,
        visibility: Visibility,
        session: Option<&str>,
    ) -> Result<Self> {
        Ok(Self {
            revision: store.evidence_revision()?,
            session: session.map(str::to_owned),
            visibility,
            since: DateTime::<Utc>::MIN_UTC,
            until: None,
        })
    }

    pub(super) fn include(&mut self, window: PriorWindow, now: DateTime<Utc>) {
        for edge in [window.start, window.end] {
            if edge <= now {
                self.since = self.since.max(edge);
            } else {
                self.until = Some(self.until.map_or(edge, |t| t.min(edge)));
            }
        }
    }

    /// A history that was just read is read again if a write passed.
    pub(super) fn verify_built(&self, store: &SqliteStore) -> Result<()> {
        self.revision.verify(store)
    }

    /// Asking again cannot help here: only the caller can rebuild the index.
    pub(super) fn verify_revision(&self, store: &SqliteStore) -> Result<()> {
        self.revision
            .verify(store)
            .map_err(|e| anyhow::anyhow!("{e}"))
            .context("episode history changed or belongs to a different brain, rebuild its index")
    }

    pub(super) fn verify(
        &self,
        store: &SqliteStore,
        visibility: Visibility,
        now: DateTime<Utc>,
        active_session: Option<&str>,
    ) -> Result<()> {
        ensure!(
            self.visibility == visibility
                && self.session.as_deref() == active_session
                && now >= self.since
                && self.until.is_none_or(|end| now < end),
            "episode scope changed, rebuild its index"
        );
        self.verify_revision(store)
    }
}
