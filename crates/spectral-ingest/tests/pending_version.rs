//! Interleave edits between scheduling and polling the exact future handed
//! to the graph runtime. No timers or assumptions about executor scheduling.
#![cfg(feature = "sqlite")]
use rusqlite::{params, Connection};
use spectral_core::visibility::Visibility;
use spectral_ingest::sqlite_store::SqliteStore;
use spectral_ingest::{hash_query, LedgerOutcome, MemoryStore, TurnDelivery};

fn insert(db: &Connection, key: &str, text: &str) -> anyhow::Result<()> {
    db.execute(
        "INSERT INTO memories(id,key,content,content_hash,visibility) VALUES(?1,?1,?2,?3,'public')",
        params![key, text, hash_query(text)],
    )?;
    Ok(())
}

fn note(id: &str, keys: &[&str]) -> TurnDelivery {
    TurnDelivery {
        occurrence_id: id.into(),
        delivery_digest: "test".into(),
        query_hash: None,
        session_id: Some("review".into()),
        policy: "pending".into(),
        delivered_at: "2026-03-10T00:00:00Z".into(),
        visibility: Visibility::Public,
        members: keys
            .iter()
            .enumerate()
            .map(|(i, &key)| (i, key.to_owned(), key.to_owned(), hash_query("first")))
            .collect(),
    }
}

const COMMIT: &str = "2026-03-11T00:00:00Z";

#[tokio::test]
async fn restoring_the_delivered_bytes_before_dispatch_cannot_revive_feedback() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    let store = SqliteStore::open(&path)?;
    let db = Connection::open(path)?;
    insert(&db, "stable", "first")?;
    insert(&db, "restored", "first")?;
    let event = note("held", &["stable", "restored"]);
    let pending = store.record_linked_delivery(&event, None);
    db.execute(
        "UPDATE memories SET content='second',content_hash=?1 WHERE id='restored'",
        [hash_query("second")],
    )?;
    db.execute(
        "UPDATE memories SET content='first',content_hash=?1 WHERE id='restored'",
        [hash_query("first")],
    )?;
    pending.await?;
    let invalid = [
        ("stable".to_owned(), LedgerOutcome::Used),
        ("restored".to_owned(), LedgerOutcome::Used),
    ];
    assert!(
        store
            .commit_turn_outcomes("held", &invalid, 0.1, COMMIT)
            .await
            .is_err(),
        "credit followed a content edit and byte-for-byte restoration"
    );
    assert_eq!(
        store
            .commit_turn_outcomes("held", &invalid[..1], 0.1, COMMIT)
            .await?,
        1
    );
    let retired: (Option<String>, Option<String>) = db.query_row(
        "SELECT delivered_hash, retired_hash FROM turn_members WHERE memory_id='restored'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(retired, (None, Some(hash_query("first"))));
    Ok(())
}

#[tokio::test]
async fn replacing_the_row_cannot_restore_a_forgotten_exposure() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    let store = SqliteStore::open(&path)?;
    let db = Connection::open(path)?;
    for key in ["same", "gone", "stable"] {
        insert(&db, key, "first")?;
    }
    let event = note("held", &["same", "gone", "stable"]);
    let pending = store.record_linked_delivery(&event, None);
    db.execute_batch("DELETE FROM memories WHERE id IN ('same','gone')")?;
    insert(&db, "same", "first")?;
    pending.await?;
    let members = db
        .prepare("SELECT memory_key FROM turn_members")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(members, ["stable"]);
    assert_eq!(
        store
            .commit_turn_outcomes(
                "held",
                &[("stable".to_owned(), LedgerOutcome::Used)],
                0.1,
                COMMIT
            )
            .await?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn unrelated_edits_and_same_byte_writes_keep_the_original_witness() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    let store = SqliteStore::open(&path)?;
    let db = Connection::open(path)?;
    insert(&db, "source", "first")?;
    let event = note("held", &["source"]);
    let pending = store.record_linked_delivery(&event, None);
    insert(&db, "other", "second")?;
    db.execute_batch(
        "UPDATE memories SET content=content, updated_at=datetime('now');
                      DELETE FROM memories WHERE id='other';",
    )?;
    pending.await?;
    assert_eq!(
        store
            .commit_turn_outcomes(
                "held",
                &[("source".to_owned(), LedgerOutcome::Used)],
                0.1,
                COMMIT
            )
            .await?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn an_upgraded_database_keeps_old_sources_and_distinguishes_reused_keys() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    drop(SqliteStore::open(&path)?);
    let db = Connection::open(&path)?;
    db.execute_batch(
        "DROP TRIGGER assign_record_instance;
         DROP TRIGGER count_content_edits;
         ALTER TABLE memories DROP COLUMN record_instance;
         ALTER TABLE memories DROP COLUMN content_edit;",
    )?;
    insert(&db, "existing", "first")?;
    insert(&db, "another", "first")?;
    let store = SqliteStore::open(&path)?;
    let event = note("old-db", &["existing", "another"]);
    let pending = store.record_linked_delivery(&event, None);
    db.execute("DELETE FROM memories WHERE key='another'", [])?;
    insert(&db, "another", "first")?;
    pending.await?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM turn_members WHERE memory_key='another'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    assert_eq!(
        store
            .commit_turn_outcomes(
                "old-db",
                &[("existing".to_owned(), LedgerOutcome::Used)],
                0.1,
                COMMIT
            )
            .await?,
        1
    );
    drop(store);
    let store = SqliteStore::open(&path)?;
    store.record_linked_delivery(&event, None).await?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM turn_members", [], |r| r
            .get::<_, i64>(0))?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn editing_while_queued_unlinks_exact_and_template_situations() -> anyhow::Result<()> {
    use spectral_ingest::sqlite_store::encounter::SituationKey;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    let store = SqliteStore::open(&path)?;
    let db = Connection::open(path)?;
    insert(&db, "active", "first")?;
    insert(&db, "changed", "first")?;
    let event = note("linked", &["active", "changed"]);
    let cues = SituationKey::for_session(&["load row 17", "error 504"], Some("review"))?;
    let pending = store.record_linked_delivery(&event, Some(cues));
    db.execute(
        "UPDATE memories SET content='another',content_hash=?1 WHERE id='changed'",
        [hash_query("another")],
    )?;
    pending.await?;
    let status = db
        .prepare(
            "SELECT memory_key, situation_hash IS NOT NULL, template_hash IS NOT NULL,
                delivered_hash IS NOT NULL, retired_hash IS NOT NULL
         FROM turn_members ORDER BY rank",
        )?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, bool>(1)?,
                r.get::<_, bool>(2)?,
                r.get::<_, bool>(3)?,
                r.get::<_, bool>(4)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        status,
        [
            ("active".to_owned(), true, true, true, false),
            ("changed".to_owned(), false, false, false, true)
        ]
    );
    Ok(())
}

#[tokio::test]
async fn session_changes_while_selecting_prevent_any_delivery() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    let store = SqliteStore::open(&path)?;
    let db = Connection::open(path)?;
    insert(&db, "source", "first")?;
    let event = note("stale", &["source"]);
    let revision = store.evidence_revision()?;
    let pending = store.record_checked_delivery(&event, None, revision.clone(), false)?;
    store.associate_memory_session("source", "review").await?;
    // A content-only counter cannot see this change in eligibility.
    assert_eq!(revision.primary(), store.recognition_revision()?);
    assert!(revision.verify(&store).is_err());
    assert!(store
        .record_checked_delivery(&event, None, revision, true)
        .is_err());
    assert!(pending.await.is_err());
    assert_eq!(
        db.query_row("SELECT count(*) FROM turn_events", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[tokio::test]
async fn the_immediate_transaction_checks_other_writers_before_the_receipt() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    let store = SqliteStore::open(&path)?;
    let db = Connection::open(path)?;
    insert(&db, "source", "first")?;
    let event = note("stale", &["source"]);
    let revision = store.evidence_revision()?;
    let pending = store.record_checked_delivery(&event, None, revision, false)?;
    db.execute(
        "UPDATE memories SET visibility='private' WHERE key='source'",
        [],
    )?;
    assert!(pending.await.is_err());
    assert_eq!(
        db.query_row("SELECT count(*) FROM turn_events", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[tokio::test]
async fn evidence_is_bound_to_its_writer_and_reusable_across_bookkeeping() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    let store = SqliteStore::open(&path)?;
    let other = SqliteStore::open(&path)?;
    let db = Connection::open(path)?;
    insert(&db, "source", "first")?;
    let event = note("reusable", &["source"]);
    let revision = store.evidence_revision()?;
    assert!(revision.verify(&other).is_err());
    for deferred in [false, true] {
        assert!(other
            .record_checked_delivery(&event, None, revision.clone(), deferred)
            .is_err());
        store
            .record_checked_delivery(&event, None, revision.clone(), deferred)?
            .await?;
    }
    let updates = [("source".to_owned(), LedgerOutcome::Used)];
    assert_eq!(
        store
            .commit_turn_outcomes("reusable", &updates, 0.1, COMMIT)
            .await?,
        1
    );
    revision.verify(&store)?;
    Ok(())
}
