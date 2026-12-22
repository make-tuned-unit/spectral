//! Failure and contention checks for the deferred ledger.
use super::*;
use spectral_ingest::TurnDelivery;
use std::time::{Duration, Instant};

fn deferred() -> anyhow::Result<(tempfile::TempDir, Brain)> {
    let dir = tempfile::tempdir()?;
    let mut brain = Brain::open(BrainConfig {
        data_dir: dir.path().to_owned(),
        ontology_path: "tests/fixtures/brain_ontology.toml".into(),
        ..Default::default()
    })?;
    brain.set_async_turn_delivery(true);
    Ok((dir, brain))
}

fn delivery(id: &str) -> TurnDelivery {
    TurnDelivery {
        occurrence_id: id.to_owned(),
        delivery_digest: "unit-test".into(),
        query_hash: None,
        session_id: None,
        policy: "test".into(),
        delivered_at: Utc::now().to_rfc3339(),
        visibility: Visibility::Private,
        members: vec![],
    }
}

fn wait_for(mut ready: impl FnMut() -> bool) {
    let timeout = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < timeout, "deferred task timed out");
        std::thread::yield_now();
    }
}

#[test]
fn a_later_turn_cannot_hide_a_finished_failed_write() -> anyhow::Result<()> {
    let (dir, brain) = deferred()?;
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    db.execute_batch(
        "CREATE TRIGGER fail_test BEFORE INSERT ON turn_events
         WHEN NEW.occurrence_id='broken'
         BEGIN SELECT RAISE(ABORT, 'injected delivery fault'); END;",
    )?;
    brain.record_turn_delivery(&delivery("broken"))?;
    wait_for(|| brain.pending_turn_deliveries.finished("broken"));
    brain.record_turn_delivery(&delivery("valid"))?;
    let err = brain
        .flush_turn_deliveries()
        .expect_err("lost delivery failure");
    assert!(err.to_string().contains("injected delivery fault"), "{err}");
    assert_eq!(
        db.query_row("SELECT occurrence_id FROM turn_events", [], |row| row
            .get::<_, String>(0))?,
        "valid"
    );
    brain.flush_turn_deliveries()?;
    db.execute_batch("DROP TRIGGER fail_test")?;
    brain.record_turn_delivery(&delivery("broken"))?;
    brain.flush_turn_deliveries()?;
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM turn_events", [], |row| row
            .get::<_, i64>(0))?,
        2
    );
    Ok(())
}

#[test]
fn flush_and_a_targeted_wait_share_the_actual_failure() -> anyhow::Result<()> {
    let (_dir, brain) = deferred()?;
    let pending = &brain.pending_turn_deliveries;
    let rt = &brain.rt;
    let (release, ready) = tokio::sync::oneshot::channel::<()>();
    pending.submit(rt, "a", async move {
        ready.await?;
        anyhow::bail!("the original write failed")
    })?;
    std::thread::scope(move |scope| {
        let flushing = scope.spawn(|| pending.flush(rt));
        wait_for(|| pending.observers("a") == Some(1));
        let target = scope.spawn(|| pending.wait(rt, "a"));
        wait_for(|| pending.observers("a") == Some(2));
        // A duplicate ID cannot erase the pending write or execute a
        // second, conflicting body. Unrelated writes can still finish.
        let duplicate = scope.spawn(|| pending.submit(rt, "a", async { panic!("duplicate ran") }));
        wait_for(|| pending.observers("a") == Some(3));
        pending.submit(rt, "b", async { Ok(()) }).unwrap();
        wait_for(|| pending.observers("b").is_none());
        release.send(()).unwrap();
        for waiter in [flushing, target, duplicate] {
            let error = waiter.join().unwrap().unwrap_err();
            assert!(
                error.to_string().contains("the original write failed"),
                "{error}"
            );
        }
    });
    assert!(pending.observers("a").is_none());
    pending.flush(rt)?;
    Ok(())
}

#[test]
fn successful_writes_release_their_handles_without_an_extra_turn() -> anyhow::Result<()> {
    let (dir, brain) = deferred()?;
    for i in 0..64 {
        brain.record_turn_delivery(&delivery(&i.to_string()))?;
    }
    wait_for(|| {
        (0..64).all(|i| {
            brain
                .pending_turn_deliveries
                .observers(&i.to_string())
                .is_none()
        })
    });
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM turn_events", [], |r| r
            .get::<_, i64>(0))?,
        64
    );
    Ok(())
}

/// The setting covers every file of the brain, on both kinds of handle.
#[test]
fn an_explicit_memory_map_reaches_the_recognition_file() {
    let dir = tempfile::tempdir().unwrap();
    let ontology_path = dir.path().join("ontology.toml");
    std::fs::write(&ontology_path, "version = 1\n").unwrap();
    for read_only in [false, true] {
        for (setting, expected) in [(None, 256 << 20), (Some(0), 0), (Some(8 << 20), 8 << 20)] {
            let brain = Brain::open(BrainConfig {
                data_dir: dir.path().into(),
                ontology_path: ontology_path.clone(),
                sqlite_mmap_size: setting,
                read_only,
                ..Default::default()
            })
            .unwrap();
            let engine = brain.recognition.lock().unwrap();
            assert_eq!(engine.store().memory_map().unwrap(), expected);
        }
    }
}
