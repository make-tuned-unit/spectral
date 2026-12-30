//! Brain-level recognition integration: memories enrolled at write time are
//! recognizable through the public API, with verdicts carrying evidence.

use spectral_core::visibility::Visibility;
use spectral_graph::brain::{Brain, BrainConfig, EntityPolicy};
use spectral_recognition::Verdict;

fn test_brain() -> (Brain, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let ontology_path = dir.path().join("ontology.toml");
    std::fs::write(&ontology_path, "version = 1\n").unwrap();
    let brain = Brain::open(BrainConfig {
        data_dir: dir.path().to_path_buf(),
        ontology_path,
        memory_db_path: None,
        llm_client: None,
        wing_rules: None,
        hall_rules: None,
        device_id: None,
        enable_spectrogram: false,
        entity_policy: EntityPolicy::Strict,
        sqlite_mmap_size: None,
        fts_tokenizer: None,
        read_only: false,
        activity_wing: "activity".into(),
        redaction_policy: None,
        tact_config: None,
        ..Default::default()
    })
    .unwrap();
    (brain, dir)
}

#[test]
fn remembered_content_is_recognized() {
    let (brain, _dir) = test_brain();
    brain
        .remember(
            "deploy-incident",
            "The staging deploy failed with exit code 137 because the pod was OOMKilled during migration",
            Visibility::Private,
        )
        .unwrap();
    brain
        .remember(
            "grocery-note",
            "Weekly grocery run planned for Costco with bulk items split among neighbors",
            Visibility::Private,
        )
        .unwrap();

    let r = brain
        .recognize("the deploy failed again — exit 137, pod OOMKilled")
        .unwrap();
    assert_ne!(
        r.verdict,
        Verdict::Novel,
        "re-encounter of a remembered incident must not be novel (familiarity {})",
        r.familiarity
    );
    assert!(!r.evidence.is_empty(), "verdict must carry evidence");
}

#[test]
fn unseen_content_is_novel() {
    let (brain, _dir) = test_brain();
    brain
        .remember(
            "deploy-incident",
            "The staging deploy failed with exit code 137 because the pod was OOMKilled during migration",
            Visibility::Private,
        )
        .unwrap();

    let r = brain
        .recognize("Booked a pottery class for Saturday afternoon in the harbor district")
        .unwrap();
    assert_eq!(r.verdict, Verdict::Novel);
    assert!(r.novelty > 0.8);
}

#[test]
fn recognition_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let ontology_path = dir.path().join("ontology.toml");
    std::fs::write(&ontology_path, "version = 1\n").unwrap();
    let config = || BrainConfig {
        data_dir: dir.path().to_path_buf(),
        ontology_path: dir.path().join("ontology.toml"),
        memory_db_path: None,
        llm_client: None,
        wing_rules: None,
        hall_rules: None,
        device_id: None,
        enable_spectrogram: false,
        entity_policy: EntityPolicy::Strict,
        sqlite_mmap_size: None,
        fts_tokenizer: None,
        read_only: false,
        activity_wing: "activity".into(),
        redaction_policy: None,
        tact_config: None,
        ..Default::default()
    };
    {
        let brain = Brain::open(config()).unwrap();
        brain
            .remember(
                "unique-fact",
                "Registered domain wealthie-bonds.example with registrar code XR-2291",
                Visibility::Private,
            )
            .unwrap();
    }
    let brain = Brain::open(config()).unwrap();
    let r = brain
        .recognize("domain wealthie-bonds.example registrar XR-2291")
        .unwrap();
    assert_ne!(
        r.verdict,
        Verdict::Novel,
        "recognition index must persist across reopen"
    );
}

#[test]
fn a_public_recurrence_can_only_credit_a_visible_prior() {
    let dir = tempfile::tempdir().unwrap();
    let ontology_path = dir.path().join("ontology.toml");
    std::fs::write(&ontology_path, "version = 1\n").unwrap();
    let b = Brain::open(BrainConfig {
        data_dir: dir.path().to_path_buf(),
        ontology_path,
        recurrence_feedback: true,
        ..Default::default()
    })
    .unwrap();
    let text = "The staging deploy failed with exit code 137 because the pod was OOMKilled during migration";
    let hidden = b.remember("hidden", text, Visibility::Private).unwrap();
    let first = b.remember("first", text, Visibility::Public).unwrap();
    assert!(first.recurrence.is_none());
    let again = b.remember("again", text, Visibility::Public).unwrap();
    assert_eq!(again.recurrence.unwrap().matched_memory_id, first.memory_id);
    assert!(b
        .get_memory(&first.memory_id)
        .unwrap()
        .unwrap()
        .last_reinforced_at
        .is_some());
    assert!(b
        .get_memory(&hidden.memory_id)
        .unwrap()
        .unwrap()
        .last_reinforced_at
        .is_none());
}

#[test]
fn a_reversal_never_credits_the_original() {
    let dir = tempfile::tempdir().unwrap();
    let ontology_path = dir.path().join("ontology.toml");
    std::fs::write(&ontology_path, "version = 1\n").unwrap();
    let b = Brain::open(BrainConfig {
        data_dir: dir.path().to_owned(),
        ontology_path,
        recurrence_feedback: true,
        ..Default::default()
    })
    .unwrap();
    let text = "We decided to approve the nightly ledger export to the backup volume after the finance review";
    let first = b.remember("approval", text, Visibility::Public).unwrap();
    let changed = b
        .remember(
            "reversal",
            &text.replace("to approve", "not to approve"),
            Visibility::Public,
        )
        .unwrap();
    assert!(changed.recurrence.is_none());
    assert!(b
        .get_memory(&first.memory_id)
        .unwrap()
        .unwrap()
        .last_reinforced_at
        .is_none());
}

#[test]
fn a_private_recurrence_reports_the_match_without_reinforcing_the_public_note() {
    let dir = tempfile::tempdir().unwrap();
    let ontology_path = dir.path().join("ontology.toml");
    std::fs::write(&ontology_path, "version = 1\n").unwrap();
    let brain = Brain::open(BrainConfig {
        data_dir: dir.path().to_owned(),
        ontology_path,
        recurrence_feedback: true,
        ..Default::default()
    })
    .unwrap();
    let text="The staging deploy failed with exit code 137 because the pod was OOMKilled during migration";
    let first = brain.remember("first", text, Visibility::Public).unwrap();
    let before = brain.get_memory(&first.memory_id).unwrap().unwrap();
    let again = brain.remember("again", text, Visibility::Private).unwrap();
    assert_eq!(again.recurrence.unwrap().matched_memory_id, first.memory_id);
    let after = brain.get_memory(&first.memory_id).unwrap().unwrap();
    assert_eq!(before.signal_score, after.signal_score);
    assert_eq!(before.last_reinforced_at, after.last_reinforced_at);
}

#[test]
fn unlabelled_outcomes_cannot_raise_a_shared_score() -> anyhow::Result<()> {
    let (b, _dir) = test_brain();
    let saved = b.remember("manual", "Cobalt spindle", Visibility::Public)?;
    let score = || {
        b.get_memory(&saved.memory_id)
            .unwrap()
            .unwrap()
            .signal_score
    };
    let before = score();
    let event = spectral_ingest::RetrievalEvent {
        query_hash: "test".into(),
        timestamp: "2026-12-29T11:00:00Z".into(),
        memory_ids_json: format!("[\"{}\"]", saved.memory_id),
        method: "probe".into(),
        wing: None,
        question_type: None,
        session_id: Some("one".into()),
    };
    b.commit_outcome(vec!["manual".into()], event.clone(), 0.05)?;
    assert_eq!(score(), before);
    b.commit_outcome_scoped(vec!["manual".into()], event, 0.05, Visibility::Public)?;
    assert!(score() > before);
    Ok(())
}
