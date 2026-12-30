#![cfg(feature = "sqlite")]
use rusqlite::{params, Connection};
use spectral_core::visibility::Visibility::Public;
use spectral_ingest::sqlite_store::{encounter::UseAnchor, SqliteStore};

#[test]
fn both_connection_queries_apply_the_exact_clock_before_limiting_turns() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    let store = SqliteStore::open(&path)?;
    let mut db = Connection::open(&path)?;
    db.execute_batch(
        "INSERT INTO memories (id, key, content, content_hash, visibility, created_at) VALUES
        ('a', 'a', 'first', 'h1', 'public', '2024-01-01T00:00:00Z'),
        ('b', 'b', 'second', 'h2', 'public', '2024-01-01T00:00:00Z'),
        ('c', 'c', 'third', 'h3', 'public', '2024-01-01T00:00:00Z')",
    )?;
    let tx = db.transaction()?;
    for i in 1..=130 {
        // 128 later turns round to the same millisecond as the first two.
        let at = format!("2026-01-01T00:00:00.{i:09}+00:00");
        tx.execute(
            "INSERT INTO turn_events
             (occurrence_id, delivery_digest, policy, delivered_at, committed_at)
             VALUES (?1, 'digest', 'test', ?2, ?2)",
            params![i, at],
        )?;
        tx.execute(
            "INSERT INTO turn_members
             (occurrence_id, rank, memory_id, memory_key, outcome, delivered_hash, scope_rank)
             SELECT ?1, rowid, id, key, 'used', content_hash, 3 FROM memories",
            [i],
        )?;
    }
    tx.commit()?;
    let anchors = [
        UseAnchor {
            observation: 0,
            cue: "first",
            id: "a",
            hash: "h1",
        },
        UseAnchor {
            observation: 1,
            cue: "second",
            id: "b",
            hash: "h2",
        },
    ];
    let early = "2026-01-01T00:00:00.000000001Z".parse()?;
    let second = "2026-01-01T00:00:00.000000002Z".parse()?;
    let cutoff = "2026-01-01T00:00:00.000000003Z".parse()?;
    assert!(store.used_together("a", Public, second, 1)?.is_empty());
    assert!(store
        .shared_connections(&anchors, Public, second, None, 1)?
        .is_empty());
    assert!(store.used_together("a", Public, early, 1)?.is_empty());
    assert!(store
        .shared_connections(&anchors, Public, early, None, 1)?
        .is_empty());
    assert_eq!(store.used_together("a", Public, cutoff, 1)?[0].turns, 2);
    let links = store.shared_connections(&anchors, Public, cutoff, None, 1)?;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].memory.id, "c");
    assert_eq!(links[0].via.len(), 2);
    assert!(links[0].via.iter().all(|v| v.turns == 2));

    // Use the same clock for ordering. Only the two newest turns used c.
    // Their local dates sort before the others until normalized to UTC.
    db.execute_batch(
        "DELETE FROM turn_members WHERE memory_id='c' AND occurrence_id NOT IN ('129','130');
         UPDATE turn_events SET committed_at='2025-12-31T20:00:00.001-04:00'
           WHERE occurrence_id='129';
         UPDATE turn_events SET committed_at='2025-12-31T20:00:00.001000001-04:00'
           WHERE occurrence_id='130';
         UPDATE turn_events SET committed_at='2026-01-01 00:00:00' WHERE occurrence_id='1';
         UPDATE turn_events SET committed_at='2026-01-01T00:00:00.000000002Z'
           WHERE occurrence_id='2';",
    )?;
    let first = "2026-01-01T00:00:00.001Z".parse()?;
    let last = "2026-01-01T00:00:00.001000001Z".parse()?;
    let both = "2026-01-01T00:00:00.001000002Z".parse()?;
    assert_eq!(store.used_together("a", Public, last, 2)?.len(), 1);
    assert_eq!(store.used_together("a", Public, first, 2)?.len(), 1);
    let links = store.used_together("a", Public, both, 2)?;
    assert_eq!(links.len(), 2);
    assert_eq!(links[0].turns, 128);
    assert_eq!(links[1].memory.id, "c");
    assert_eq!(links[1].turns, 2);
    assert_eq!(store.used_together("a", Public, cutoff, 1)?[0].turns, 2);
    // At the endpoint itself neither the connection nor the second route
    // through the same source can still be credited.
    db.execute(
        "UPDATE memories SET valid_to='2026-01-01T01:00:00.001000002+01:00' WHERE id='c'",
        [],
    )?;
    assert_eq!(store.used_together("a", Public, both, 3)?.len(), 1);
    assert!(store
        .shared_connections(&anchors, Public, both, None, 2)?
        .is_empty());
    db.execute("UPDATE memories SET episode_id='active' WHERE id='b'", [])?;
    assert!(store
        .used_together_in_context("a", Public, cutoff, Some("active"), 2)?
        .is_empty());
    db.execute("UPDATE memories SET episode_id=NULL WHERE id='b'", [])?;
    db.execute(
        "INSERT INTO memory_sessions(memory_id,session_id) VALUES ('b','active')",
        [],
    )?;
    assert!(store
        .used_together_in_context("a", Public, cutoff, Some("active"), 2)?
        .is_empty());
    db.execute(
        "UPDATE memories SET valid_from='2026-01-01T00:00:00.000000004Z' WHERE id='a'",
        [],
    )?;
    assert!(store.used_together("a", Public, cutoff, 3)?.is_empty());
    Ok(())
}

#[test]
fn a_legacy_connection_history_survives_upgrade_and_late_edits() -> anyhow::Result<()> {
    use spectral_ingest::sqlite_store::SqliteStoreConfig;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    drop(SqliteStore::open(&path)?);
    let db = Connection::open(&path)?;
    // Recreate a pre-index file. Its original timestamps mix offsets,
    // precision and formats and include a delivery without version proof.
    db.execute_batch(
        "DROP TRIGGER turn_clock_commit;
         DROP TRIGGER turn_clock_insert;
         DROP TRIGGER turn_clock_change;
         DROP INDEX idx_turn_members_memory_time;
         ALTER TABLE turn_members DROP COLUMN used_at_utc;
         CREATE INDEX idx_turn_members_memory ON turn_members(memory_id);
         CREATE INDEX idx_turn_members_outcome ON turn_members(outcome);
         INSERT INTO memories (id,key,content,content_hash,visibility,created_at) VALUES
          ('a','a','alpha','ha','public','2024-01-01T00:00:00Z'),
          ('b','b','beta','hb','public','2024-01-01T00:00:00Z'),
          ('c','c','gamma','hc','public','2024-01-01T00:00:00Z');
         INSERT INTO turn_events (occurrence_id,delivery_digest,policy,delivered_at,committed_at,session_id) VALUES
          ('one','d','p','2025-01-01','2025-12-31T20:00:00.1-04:00','past'),
          ('two','d','p','2025-01-01','2026-01-01 00:00:00.100000001','past'),
          ('old','d','p','2025-01-01','2026-01-01T00:00:00Z','past'),
          ('live','d','p','2025-01-01','2026-01-01T00:00:00.09+00:00','live');
         INSERT INTO turn_members (occurrence_id,rank,memory_id,memory_key,outcome,delivered_hash,scope_rank)
          SELECT occurrence_id,m.rowid,m.id,m.key,'used',
                 CASE WHEN occurrence_id!='old' THEN m.content_hash END,3
          FROM turn_events CROSS JOIN memories m;",
    )?;
    let cutoff = "2026-01-01T00:00:00.100000002Z".parse()?;
    let lookup = |store: &SqliteStore| {
        // Counting uses by their clock agrees with reading every delivery.
        let (keys, live) = (["a", "b", "c"], Some("live"));
        let all = store.ledger_outcomes_for_keys(&keys, Public, cutoff, live)?;
        let mut used = store.ledger_verdicts_for_keys(&keys, Public, cutoff, live, 9)?;
        for (key, summary) in all.iter().filter(|(_, summary)| summary.used_sessions > 0) {
            let found = used.remove(key).map(|found| found.used_sessions);
            assert_eq!(found, Some(summary.used_sessions), "{key}");
        }
        assert!(used.is_empty(), "{used:?}");
        store.used_together_in_context("a", Public, cutoff, live, 3)
    };
    let read_only = SqliteStoreConfig {
        read_only: true,
        ..Default::default()
    };
    let indexed = |name: &str| -> rusqlite::Result<bool> {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1)",
            [name],
            |row| row.get(0),
        )
    };
    let legacy = SqliteStore::open_with_config(&path, &read_only)?;
    let at_commit = "2026-01-01T00:00:00.100000001Z".parse()?;
    assert!(legacy
        .used_together_in_context("a", Public, at_commit, Some("live"), 3)?
        .is_empty());
    let expected = lookup(&legacy)?;
    assert_eq!(expected.len(), 2);
    assert!(expected.iter().all(|entry| entry.turns == 2));
    assert!(db.prepare("SELECT used_at_utc FROM turn_members").is_err());
    assert!(indexed("idx_turn_members_outcome")?);
    drop(legacy);
    // The first writable open drops the outcome index after its backfill.
    let stores = [
        SqliteStore::open(&path)?,
        SqliteStore::open_with_config(&path, &read_only)?,
        SqliteStore::open(&path)?,
    ];
    assert!(!indexed("idx_turn_members_outcome")?);
    assert!(indexed("idx_turn_members_memory_time")?);
    for store in stores {
        assert_eq!(lookup(&store)?, expected);
    }
    let reader = SqliteStore::open_with_config(&path, &read_only)?;
    db.execute_batch("UPDATE turn_events SET committed_at=NULL WHERE occurrence_id='two'")?;
    assert!(lookup(&reader)?.is_empty());
    db.execute_batch("UPDATE turn_events SET committed_at='2026-01-01T00:00:00.10Z' WHERE occurrence_id='two';
                      UPDATE turn_members SET outcome='ignored' WHERE memory_id='a' AND occurrence_id='one'")?;
    assert!(lookup(&reader)?.is_empty());
    db.execute_batch(
        "UPDATE turn_members SET outcome='used' WHERE memory_id='a' AND occurrence_id='one'",
    )?;
    assert_eq!(lookup(&reader)?, expected);
    db.execute_batch("UPDATE turn_events SET voided_at='2026-01-02' WHERE occurrence_id='one'")?;
    assert!(lookup(&reader)?.is_empty());
    Ok(())
}
