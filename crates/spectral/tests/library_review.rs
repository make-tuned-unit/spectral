//! The same records should inform recognition, review, and full-text search.
use chrono::{DateTime, Duration, Utc};
use rusqlite::Connection;
use spectral::{
    ArchivistConfig, Brain, RecallTopKConfig, RecognitionContext, RememberOpts,
    Visibility::{Private, Public},
};
use tempfile::TempDir;

fn clock() -> DateTime<Utc> {
    "2026-03-02T23:57:04.000000500Z".parse().unwrap()
}

#[test]
fn visible_review_matches_recognition_boundaries_and_survives_restart() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let config = ArchivistConfig::default();
    let now = clock();
    let ctx = RecognitionContext::empty()
        .with_session("active")
        .with_now(now);
    let same = "alpha bravo charlie delta echo foxtrot";
    let related = "alpha bravo charlie delta gamma theta";
    let write =
        |key: &str, content: &str, visibility, stamp, episode: &str, session: Option<&str>| {
            brain.remember_with(
                key,
                content,
                RememberOpts {
                    visibility,
                    wing: Some("optics".into()),
                    hall: Some("fact".into()),
                    created_at: Some(stamp),
                    episode_id: Some(episode.to_owned()),
                    session_id: session.map(String::from),
                    ..Default::default()
                },
            )
        };
    let old = now - Duration::nanoseconds(1);
    for (k, body) in [
        ("a", same),
        ("b", same),
        ("c", related),
        ("d", "lamp"),
        ("e", "light"),
    ] {
        write(k, body, Public, old, "past", None)?;
    }
    let expected = brain.maintenance_report(Public, &ctx, &config)?;
    assert_eq!(expected.timestamp, now);
    assert_eq!(expected.memory_count, 5);
    assert_eq!(expected.duplicates.len(), 1);
    assert_eq!(expected.consolidation_candidates.len(), 2);
    assert_eq!(expected.consolidation_candidates[0].overlap, 0.5);
    let bytes = serde_json::to_vec(&expected)?;
    write("private", same, Private, old, "past", None)?;
    write("at-clock", same, Public, now, "past", None)?;
    write("episode", same, Public, old, "active", None)?;
    write("session", related, Public, old, "past", Some("active"))?;
    write("expired", related, Public, old, "past", None)?;
    write("future", related, Public, old, "past", None)?;
    let db = Connection::open(dir.path().join("memory.db"))?;
    db.execute(
        "UPDATE memories SET valid_to = ?1 WHERE key = 'expired'",
        [now.to_rfc3339()],
    )?;
    db.execute(
        "UPDATE memories SET valid_from = ?1 WHERE key = 'future'",
        [(now + Duration::nanoseconds(1)).to_rfc3339()],
    )?;
    let unchanged = |b: &Brain| -> anyhow::Result<()> {
        assert_eq!(
            serde_json::to_vec(&b.maintenance_report(Public, &ctx, &config)?)?,
            bytes
        );
        let owner = b.maintenance_report(Private, &ctx, &config)?;
        assert_eq!(owner.memory_count, 6);
        assert_eq!(owner.duplicates.len(), 3);
        assert_eq!(owner.consolidation_candidates.len(), 2);
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM turn_events", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
        Ok(())
    };
    unchanged(&brain)?;
    drop(brain);
    let brain = Brain::open(dir.path())?;
    unchanged(&brain)?;
    brain.forget("a")?;
    let revised = brain.maintenance_report(Public, &ctx, &config)?;
    assert_eq!(revised.memory_count, 4);
    assert!(revised.duplicates.is_empty() && revised.consolidation_candidates.is_empty());
    Ok(())
}

#[test]
fn a_content_edit_retires_description_search_and_stored_profile() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let text = "Decision to use an optical source.";
    let id = brain.remember("plan", text, Public)?.memory_id;
    brain.set_description(&id, "zephyrxylophone")?;
    let db = Connection::open(dir.path().join("memory.db"))?;
    db.execute(
        "INSERT OR REPLACE INTO memory_spectrogram(memory_id, decision_polarity) VALUES (?1,1.0)",
        [&id],
    )?;
    let count = || {
        db.query_row(
            "SELECT COUNT(*) FROM memory_spectrogram WHERE memory_id=?1",
            [&id],
            |r| r.get::<_, i64>(0),
        )
    };
    let search = || brain.recall_topk_fts("zephyrxylophone", &RecallTopKConfig::default(), Public);
    brain.remember("plan", text, Public)?;
    assert_eq!(count()?, 1);
    assert_eq!(
        brain.get_memory(&id)?.unwrap().description.as_deref(),
        Some("zephyrxylophone")
    );
    assert!(!search()?.is_empty());
    brain.remember("plan", "Replaced with acoustic hardware.", Public)?;
    let current = brain.get_memory(&id)?.unwrap();
    assert_eq!(
        (
            current.description,
            current.description_generated_at,
            count()?
        ),
        (None, None, 0)
    );
    assert!(search()?.is_empty());
    Ok(())
}

#[test]
#[cfg(feature = "spectrogram-legacy")]
fn stored_novelty_depends_only_on_the_permitted_wing() -> anyhow::Result<()> {
    let score = |scope| -> anyhow::Result<f64> {
        let dir = TempDir::new()?;
        let brain = Brain::builder()
            .data_dir(dir.path())
            .ontology_path("../spectral-graph/tests/fixtures/brain_ontology.toml")
            .spectrogram(true)
            .build()?;
        let write = |key: &str, visibility| {
            brain.remember_with(
                key,
                "celestial polarimeter circuit",
                RememberOpts {
                    wing: Some("devices".into()),
                    visibility,
                    ..Default::default()
                },
            )
        };
        if let Some(scope) = scope {
            write("other", scope)?;
        }
        let saved = write("origin", Public)?;
        assert!(
            saved.derivation_warnings.is_empty(),
            "{:?}",
            saved.derivation_warnings
        );
        let db = Connection::open(dir.path().join("memory.db"))?;
        Ok(db.query_row(
            "SELECT novelty FROM memory_spectrogram WHERE memory_id=?1",
            [&saved.memory_id],
            |r| r.get(0),
        )?)
    };
    assert_eq!(score(None)?, score(Some(Private))?);
    assert!(score(None)? > score(Some(Public))?);
    Ok(())
}

#[test]
fn a_delayed_analysis_cannot_restore_an_earlier_revision() -> anyhow::Result<()> {
    use spectral_ingest::{sqlite_store::SqliteStore, SpectrogramRow};
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let db = dir.path().join("memory.db");
    let other = SqliteStore::open(&db)?;
    let reader = Connection::open(&db)?;
    let first = "We chose the Tuesday window.";
    let key = "commitment";
    let id = brain.remember(key, first, Public)?.memory_id;
    let profile = SpectrogramRow {
        memory_id: id.clone(),
        wing: None,
        entity_density: 0.0,
        action_type: "decision".into(),
        decision_polarity: 0.85,
        causal_depth: 0.0,
        emotional_valence: 0.0,
        temporal_specificity: 1.0,
        novelty: 1.0,
        peak_dimensions: "[]".into(),
    };
    let count = || {
        reader.query_row("SELECT COUNT(*) FROM memory_spectrogram", [], |r| {
            r.get::<_, i64>(0)
        })
    };
    let start = brain.get_memory(&id)?.unwrap();
    other.write_analyzed_spectrogram(&start, &profile, false)?;
    brain.set_description(&id, "weekly")?;
    assert_eq!(count()?, 1);
    let described = brain.get_memory(&id)?.unwrap();
    other.write_analyzed_spectrogram(&described, &profile, true)?;
    brain.set_description(&id, "weekly")?;
    assert_eq!(count()?, 1);
    brain.set_description(&id, "monthly")?;
    assert_eq!(count()?, 0);
    assert!(other
        .write_analyzed_spectrogram(&described, &profile, true)
        .is_err());
    other.write_analyzed_spectrogram(&start, &profile, false)?;
    brain.remember(key, "We moved it to Wednesday.", Public)?;
    assert_eq!(count()?, 0);
    assert!(other
        .write_analyzed_spectrogram(&start, &profile, false)
        .is_err());
    let revised = brain.get_memory(&id)?.unwrap();
    other.write_analyzed_spectrogram(&revised, &profile, false)?;
    brain.forget(key)?;
    assert!(other
        .write_analyzed_spectrogram(&revised, &profile, false)
        .is_err());
    assert_eq!(count()?, 0);
    Ok(())
}
