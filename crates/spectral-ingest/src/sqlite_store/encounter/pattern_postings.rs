//! Map structural cues to candidate keys only. A posting never proves a
//! match, supplies a vote, or decides which records belong to an episode.
use super::{template::template_only, visibility_rank, SqliteStore, VIS_RANK_SQL};
use anyhow::Result;
use rusqlite::{params, Connection};
use spectral_core::visibility::Visibility;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub(crate) struct PatternPostings {
    visibility: Visibility,
    revision: (u64, i64),
    by_template: HashMap<blake3::Hash, HashSet<Arc<str>>>,
    by_key: HashMap<Arc<str>, blake3::Hash>,
}

fn digest(text: &str) -> blake3::Hash {
    blake3::hash(template_only(text).as_bytes())
}

impl PatternPostings {
    fn insert(&mut self, key: &str, content: &str) {
        let key: Arc<str> = key.into();
        let hash = digest(content);
        self.by_template
            .entry(hash)
            .or_default()
            .insert(key.clone());
        self.by_key.insert(key, hash);
    }

    fn remove(&mut self, key: &str) {
        if let Some(hash) = self.by_key.remove(key) {
            if let Some(keys) = self.by_template.get_mut(&hash) {
                keys.remove(key);
                if keys.is_empty() {
                    self.by_template.remove(&hash);
                }
            }
        }
    }

    fn refresh(previous: Option<Self>, conn: &Connection, visibility: Visibility) -> Result<Self> {
        let revision = SqliteStore::connection_revision(conn)?;
        let rank = visibility_rank(visibility);
        if let Some(mut index) =
            previous.filter(|p| p.visibility == visibility && p.revision.1 == revision.1)
        {
            if index.revision == revision {
                return Ok(index);
            }
            if let Some(keys) = SqliteStore::changed_keys(conn, index.revision.0, revision.0)? {
                let mut read = conn.prepare_cached(&format!(
                    "SELECT m.content FROM memories m WHERE m.key=?1 AND {VIS_RANK_SQL} >= ?2"
                ))?;
                for key in keys.into_iter().collect::<HashSet<_>>() {
                    index.remove(&key);
                    let mut rows = read.query(params![key, rank])?;
                    if let Some(row) = rows.next()? {
                        index.insert(&key, row.get_ref(0)?.as_str()?);
                    }
                }
                index.revision = revision;
                return Ok(index);
            }
        }

        // Membership, session links and time can change without a content
        // revision. Include unassigned rows too and re-read eligibility on
        // every request. Even an empty template can have an exact byte hit.
        let mut index = Self {
            visibility,
            revision,
            by_template: HashMap::new(),
            by_key: HashMap::new(),
        };
        let mut read = conn.prepare_cached(&format!(
            "SELECT m.key, m.content FROM memories m WHERE {VIS_RANK_SQL} >= ?1"
        ))?;
        let mut rows = read.query([rank])?;
        while let Some(row) = rows.next()? {
            index.insert(row.get_ref(0)?.as_str()?, row.get_ref(1)?.as_str()?);
        }
        Ok(index)
    }
}

impl SqliteStore {
    pub(super) fn pattern_keys(
        &self,
        conn: &Connection,
        visibility: Visibility,
        cue: &str,
    ) -> Result<Option<String>> {
        let mut cache = self
            .pattern_postings
            .lock()
            .map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        // Discard a partially updated projection on any read error.
        let index = PatternPostings::refresh(cache.take(), conn, visibility)?;
        let keys = index.by_template.get(&digest(cue));
        // One bind irrespective of fan-out. Never truncate a frequent cue.
        let result = keys
            .map(|s| serde_json::to_string(&s.iter().map(AsRef::as_ref).collect::<Vec<&str>>()))
            .transpose()?;
        *cache = Some(index);
        Ok(result)
    }

    /// Keep nothing in memory that was read from a deleted note.
    pub(crate) fn clear_kept_postings(&self) {
        self.pattern_postings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        self.kept_words().take();
        // Deletions leave the next read no way to patch this either.
        self.recall_projection
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{sqlite_store::SqliteStoreConfig, MemoryStore};
    use chrono::{DateTime, Duration, Utc};
    use Visibility::{Private, Public};

    fn cutoff() -> DateTime<Utc> {
        "2026-06-01T00:00:00Z".parse().unwrap()
    }

    fn equivalent(
        store: &SqliteStore,
        scope: Visibility,
        now: DateTime<Utc>,
        session: Option<&str>,
        cue: &str,
    ) -> Result<usize> {
        let steps = ["Started export 2", cue];
        let before = store.recognition_read_state()?;
        let selected = store.episodes_for_pattern(scope, now, session, cue)?;
        let all = store.episode_index(scope, now, session)?;
        assert_eq!(all.compare(&steps), selected.compare(&steps));
        let expected = all.compare_patterns(&steps);
        assert_eq!(expected, selected.compare_patterns(&steps));
        assert_eq!(
            before,
            store.recognition_read_state()?,
            "read changed the store"
        );
        Ok(expected.map_or(0, |r| r.cue.episodes()))
    }

    const SEED: &str = "
        INSERT INTO memories(id,key,content,created_at,episode_id,visibility) VALUES
        ('a','a','Started export 2','2026-05-31T23:59:00Z','run','public'),
        ('b','b','Row 7 on prod-3','2026-05-31T23:59:01Z','run','public'),
        ('c','c','Cleared lock','2026-05-31T23:59:02Z','run','public'),
        ('d','d','Row 8 on prod-4','2026-05-31T23:59:03Z','other','private'),
        ('e','e','...','2026-05-31T23:59:04Z','other','public'),
        ('f','f','Row 9 on prod-5','2026-05-31T23:59:05Z',NULL,'public');";
    const CUE: &str = "Row 9 on prod-5";

    #[tokio::test]
    async fn live_edits_and_forgetting_never_leave_stale_votes() -> Result<()> {
        let store = SqliteStore::open_in_memory()?;
        let check = |cue| equivalent(&store, Public, cutoff(), None, cue);
        assert_eq!(check(CUE)?, 0);
        store.conn().execute_batch(SEED)?;
        assert_eq!(check(CUE)?, 1);
        assert_eq!(check("...")?, 0); // empty template, exact scopes still agree
        assert_eq!(equivalent(&store, Private, cutoff(), None, CUE)?, 2);
        assert_eq!(check(CUE)?, 1);
        store.conn().execute_batch(
            "UPDATE memories SET key='renamed', content='Row 7 on staging-1' WHERE key='b';
             UPDATE memories SET visibility='public' WHERE key='d';",
        )?;
        assert_eq!(check("Row 10 on staging-2")?, 1);
        assert_eq!(check(CUE)?, 1);
        store.conn().execute_batch(
            "BEGIN; UPDATE memories SET visibility='private' WHERE key='d'; ROLLBACK;",
        )?;
        assert_eq!(check(CUE)?, 1);
        store
            .conn()
            .execute_batch("UPDATE memories SET visibility='private' WHERE key='d'")?;
        assert_eq!(check(CUE)?, 0);
        assert!(store.delete_memory_by_key("renamed").await?.existed);
        assert!(store.pattern_postings.lock().unwrap().is_none());
        assert_eq!(check("Row 10 on staging-2")?, 0);
        // A log gap must force a rebuild even if the total delta is small.
        store.conn().execute_batch(
            "UPDATE memories SET content='Row 1 on prod-1' WHERE key='a';
             DELETE FROM temp.memory_changes;",
        )?;
        assert_eq!(check(CUE)?, 1);
        Ok(())
    }

    #[test]
    fn scope_and_chronology_are_checked_again_on_every_read() -> Result<()> {
        let store = SqliteStore::open_in_memory()?;
        store.conn().execute_batch(SEED)?;
        let check = |session| equivalent(&store, Public, cutoff(), session, CUE);
        assert_eq!(check(None)?, 1);
        assert_eq!(check(Some("run"))?, 0);
        assert_eq!(
            equivalent(&store, Public, cutoff() - Duration::seconds(58), None, CUE)?,
            0
        );
        let revision = store.recognition_revision()?;
        store.conn().execute_batch(
            "INSERT INTO memory_sessions(memory_id,session_id) VALUES('c','active');
             UPDATE memories SET episode_id='third' WHERE key='f';",
        )?;
        assert_eq!(revision, store.recognition_revision()?);
        assert_eq!(check(Some("active"))?, 1);
        assert_eq!(check(None)?, 2);
        for bad in ["2026-05-31T23:59:01Z", "2026-06-01T00:00:00Z", "unknown"] {
            store.conn().execute(
                "UPDATE memories SET content_observed_at=? WHERE key='c'",
                [bad],
            )?;
            assert_eq!(check(None)?, 1);
        }
        Ok(())
    }

    #[test]
    fn read_only_and_writable_handles_see_external_commits() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("memory.db");
        let writer = SqliteStore::open(&path)?;
        let reader = SqliteStore::open_with_config(
            &path,
            &SqliteStoreConfig {
                read_only: true,
                ..Default::default()
            },
        )?;
        let check = |count| -> Result<()> {
            for store in [&writer, &reader] {
                assert_eq!(
                    equivalent(store, Public, cutoff(), Some("live"), CUE)?,
                    count
                );
            }
            Ok(())
        };
        check(0)?;
        let other = Connection::open(&path)?;
        other.execute_batch(SEED)?;
        check(1)?;
        other.execute_batch("UPDATE memories SET visibility='public' WHERE key='d'")?;
        check(2)?;
        other.execute_batch("DELETE FROM memories WHERE key='b'")?;
        check(1)?;
        writer.vacuum()?;
        assert!(writer.pattern_postings.lock().unwrap().is_none());
        check(1)
    }

    #[test]
    fn frequent_cues_and_escaped_keys_keep_every_witness() -> Result<()> {
        let store = SqliteStore::open_in_memory()?;
        {
            let mut conn = store.conn();
            let tx = conn.transaction()?;
            for i in 0..1100 {
                tx.execute(
                    "INSERT INTO memories(id,key,content,created_at,episode_id,visibility)
                     VALUES (?1,?2,?3,'2026-01-01T00:00:00Z',?1,'public')",
                    params![
                        i.to_string(),
                        format!("\n\"Ω\\\0{i}"),
                        format!("Row {i} on prod-4")
                    ],
                )?;
            }
            tx.commit()?;
        }
        assert_eq!(equivalent(&store, Public, cutoff(), None, CUE)?, 1100);
        Ok(())
    }
}
