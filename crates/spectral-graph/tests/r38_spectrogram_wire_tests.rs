//! R38 — the spectrogram wire: fingerprints computed over content+description,
//! and resonance used as a lookup.
//!
//! Both exist to make a hypothesis testable that had never been tested:
//! `SpectrogramAnalyzer::analyze` never read `Memory::description`, so every
//! spectrogram ever measured was content-only even on a 96.6%-enriched brain.
//! The measured verdict was that enrichment does NOT rescue the spectrogram
//! (docs/internal/r38-resonance-enriched-result-2026-08-18.md) — but the code
//! ships behind `spectrogram-legacy`, and shipping code gets tests.
#![cfg(feature = "spectrogram-legacy")]

use spectral_core::visibility::Visibility;
use spectral_graph::brain::{Brain, BrainConfig, EntityPolicy, RememberOpts};
use tempfile::TempDir;

fn brain(tmp: &TempDir) -> Brain {
    let onto = tmp.path().join("ontology.toml");
    std::fs::write(&onto, "version = 1\n").unwrap();
    Brain::open(BrainConfig {
        data_dir: tmp.path().to_path_buf(),
        ontology_path: onto,
        memory_db_path: None,
        llm_client: None,
        wing_rules: None,
        hall_rules: None,
        device_id: None,
        enable_spectrogram: true,
        entity_policy: EntityPolicy::Strict,
        sqlite_mmap_size: None,
        fts_tokenizer: None,
        read_only: false,
        activity_wing: "activity".into(),
        redaction_policy: None,
        tact_config: None,
        ..Default::default()
    })
    .unwrap()
}

fn remember(b: &Brain, key: &str, content: &str) -> String {
    b.remember_with(
        key,
        content,
        RememberOpts {
            visibility: Visibility::Private,
            wing: Some("ops".into()),
            ..Default::default()
        },
    )
    .unwrap()
    .memory_id
}

/// The count returned must be the number of memories actually re-fingerprinted
/// — described ones only, and every one of them.
///
/// A caller uses this number to decide whether the enrichment reached the
/// analyzer at all; a wrong count is indistinguishable from a wire that did
/// not fire, which is the exact failure R35 spent an experiment discovering.
#[test]
fn refingerprint_counts_exactly_the_described_memories() {
    let tmp = TempDir::new().unwrap();
    let b = brain(&tmp);
    let a = remember(
        &b,
        "k-a",
        "The ledger export finished in 4471ms writing 219 rows",
    );
    let c = remember(
        &b,
        "k-c",
        "The vault archive was verified overnight without errors",
    );
    let _undescribed = remember(&b, "k-u", "A third memory that never gets a description");

    assert_eq!(
        b.refingerprint_from_descriptions(1000).unwrap(),
        0,
        "nothing is described yet, so nothing is re-fingerprinted"
    );

    b.set_description(&a, "ledger export: 4471ms, 219 rows, archive-west")
        .unwrap();
    assert_eq!(
        b.refingerprint_from_descriptions(1000).unwrap(),
        1,
        "exactly the one described memory"
    );

    b.set_description(&c, "vault archive verified, no errors, overnight run")
        .unwrap();
    assert_eq!(
        b.refingerprint_from_descriptions(1000).unwrap(),
        2,
        "both described memories — the undescribed one is never counted"
    );
}

/// Resonance must actually return the other memory, exclude the seed itself,
/// and honour the result cap.
#[test]
fn resonant_memory_ids_returns_neighbours_excludes_the_seed_and_honours_the_cap() {
    let tmp = TempDir::new().unwrap();
    let b = brain(&tmp);
    // Same shape of statement, so their fingerprints land close together.
    let seed = remember(
        &b,
        "k1",
        "Decided to move the deploy window to Tuesday evening",
    );
    remember(
        &b,
        "k2",
        "Decided to move the backup window to Thursday evening",
    );
    remember(
        &b,
        "k3",
        "Decided to move the review window to Monday evening",
    );

    let tol = spectral_spectrogram::matching::MatchTolerances::default();
    let all = b
        .resonant_memory_ids(std::slice::from_ref(&seed), 10, &tol)
        .unwrap();
    assert!(
        !all.is_empty(),
        "similar decisions should resonate; got nothing"
    );
    assert!(
        !all.iter().any(|(id, _)| id == &seed),
        "the seed must never be returned as its own neighbour"
    );
    assert!(
        all.iter().all(|(_, score)| *score > 0.0),
        "every returned match carries a resonance score"
    );

    let capped = b
        .resonant_memory_ids(std::slice::from_ref(&seed), 1, &tol)
        .unwrap();
    assert!(capped.len() <= 1, "max_results must cap the result set");

    // Degenerate inputs answer emptily rather than erroring.
    assert!(b.resonant_memory_ids(&[], 10, &tol).unwrap().is_empty());
    assert!(b
        .resonant_memory_ids(std::slice::from_ref(&seed), 0, &tol)
        .unwrap()
        .is_empty());
}

/// When a candidate resonates with more than one seed it must be scored by its
/// BEST match, not its worst.
///
/// Asserted against the per-seed answers rather than against a hardcoded
/// number, so the test states the property (`max`) instead of re-deriving the
/// implementation: a comparison flipped to `<` yields the minimum and fails
/// here, while remaining invisible to any single-seed test.
#[test]
fn a_candidate_matched_by_two_seeds_is_scored_by_its_best_match() {
    let tmp = TempDir::new().unwrap();
    let b = brain(&tmp);
    // Same action type across all four: resonance requires a matching
    // action_type before any dimension is compared, so seeds of different
    // types share no candidates and the max could never be observed.
    let seed_a = remember(
        &b,
        "k1",
        "Decided to move the deploy window to Tuesday evening",
    );
    let seed_b = remember(
        &b,
        "k2",
        "Decided to move the backup schedule to Thursday morning",
    );
    remember(
        &b,
        "k3",
        "Decided to move the review window to Monday evening",
    );
    remember(
        &b,
        "k4",
        "Decided to move the release checklist to Friday afternoon",
    );

    let tol = spectral_spectrogram::matching::MatchTolerances::default();
    let score_map = |ids: &[String]| -> std::collections::HashMap<String, f64> {
        b.resonant_memory_ids(ids, 50, &tol)
            .unwrap()
            .into_iter()
            .collect()
    };
    let from_a = score_map(std::slice::from_ref(&seed_a));
    let from_b = score_map(std::slice::from_ref(&seed_b));
    let from_both = score_map(&[seed_a.clone(), seed_b.clone()]);

    let shared: Vec<&String> = from_both
        .keys()
        .filter(|id| from_a.contains_key(*id) && from_b.contains_key(*id))
        .collect();
    assert!(
        !shared.is_empty(),
        "precondition: at least one candidate must resonate with BOTH seeds,          otherwise this test cannot observe the max"
    );
    for id in shared {
        let expected = from_a[id].max(from_b[id]);
        assert!(
            (from_both[id] - expected).abs() < 1e-9,
            "candidate {id} scored {} but its best single-seed score is {expected}",
            from_both[id]
        );
    }
}

#[test]
fn scoped_profile_matches_check_both_sides_and_ignore_stored_novelty() -> anyhow::Result<()> {
    use chrono::{Duration, Utc};
    use spectral_cascade::RecognitionContext;
    use spectral_spectrogram::matching::MatchTolerances;

    let tmp = TempDir::new()?;
    let b = brain(&tmp);
    let now = Utc::now() + Duration::days(1);
    let ctx = RecognitionContext::empty()
        .with_now(now)
        .with_session("active");
    let save = |k: &str, v, at| {
        b.remember_with(
            k,
            &format!("We decided to move the window on Friday for {k}"),
            RememberOpts {
                visibility: v,
                created_at: Some(at),
                episode_id: Some(if k == "same" { "active" } else { k }.into()),
                session_id: (k == "linked").then(|| "active".into()),
                ..Default::default()
            },
        )
        .map(|r| r.memory_id)
    };
    let then = now - Duration::hours(4);
    let visible = |k| save(k, Visibility::Public, then);
    let seed = visible("seed")?;
    let mut expected = [visible("north")?, visible("south")?];
    expected.sort();
    let excluded = [
        save("private", Visibility::Private, then)?,
        save("future", Visibility::Public, now + Duration::days(1))?,
        save("at_cutoff", Visibility::Public, now)?,
        visible("expired")?,
        visible("same")?,
        visible("linked")?,
    ];
    let db = rusqlite::Connection::open(tmp.path().join("memory.db"))?;
    db.execute(
        "UPDATE memories SET valid_to=?1 WHERE key='expired'",
        [now.to_rfc3339()],
    )?;
    db.execute(
        "UPDATE memory_spectrogram SET novelty = (memory_id=?1)",
        [&seed],
    )?;
    let tol = MatchTolerances {
        min_matching_dimensions: 5,
        entity_density: 1.0,
        decision_polarity: 2.0,
        causal_depth: 1.0,
        emotional_valence: 2.0,
        temporal_specificity: 1.0,
        novelty: 0.0,
    };
    let neighbors = |seeds: &[String], k| {
        b.resonant_memory_ids_in_context(seeds, Visibility::Public, &ctx, k, &tol)
    };
    for id in &excluded {
        assert!(
            neighbors(std::slice::from_ref(id), 10)?.is_empty(),
            "excluded seed {id}"
        );
    }
    let all = neighbors(std::slice::from_ref(&seed), usize::MAX)?;
    assert_eq!(all, expected.clone().map(|id| (id, 1.0)));
    assert_eq!(
        neighbors(&[seed.clone(), seed.clone(), excluded[0].clone()], 1)?,
        all[..1]
    );
    let unscoped = b.resonant_memory_ids(std::slice::from_ref(&seed), 12, &tol)?;
    assert_eq!(unscoped.len(), 8);
    assert!(unscoped.iter().all(|(_, score)| *score == 5.0 / 6.0));
    b.forget("seed")?;
    assert!(neighbors(&[seed], 4)?.is_empty());
    Ok(())
}
