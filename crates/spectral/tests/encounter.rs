//! Public contract for evidence, chronology, scope and recovery.
use rusqlite::Connection;
use spectral::{Brain, MatchBasis, RememberOpts, TurnRequest, Verdict, Visibility};
use tempfile::TempDir;
use Visibility::{Org, Private, Public, Team};

const ALERT: &str =
    "The export of ledger 88213 failed after 4471ms writing 219 rows to archive-west";
const OTHER: &str =
    "Orchids in the glasshouse require filtered afternoon sunlight and high humidity";

fn save(
    brain: &Brain,
    key: &str,
    content: &str,
    visibility: Visibility,
    episode: &str,
    minute: u32,
) -> String {
    brain
        .remember_with(
            key,
            content,
            RememberOpts {
                visibility,
                episode_id: Some(episode.into()),
                source: Some("observer".into()),
                created_at: Some(format!("2026-01-01T11:{minute:02}:00Z").parse().unwrap()),
                ..Default::default()
            },
        )
        .unwrap()
        .memory_id
}

fn reader(d: &TempDir) -> Brain {
    Brain::builder()
        .data_dir(d.path())
        .ontology_path(d.path().join("ontology.toml"))
        .read_only(true)
        .build()
        .unwrap()
}

#[test]
fn hidden_data_cannot_change_the_verdict_scores_or_evidence() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    let public = save(&b, "report", ALERT, Public, "public", 1);
    let expected = serde_json::to_string(&b.recognize(ALERT).unwrap()).unwrap();
    // More hidden twins than the default trace cap. Filtering after scoring
    // would change rarity, crowd out the winner and/or leak a feature label.
    for i in 0..9 {
        save(&b, &format!("hidden-{i}"), ALERT, Private, "hidden", i);
    }
    save(&b, "team", OTHER, Team, "team", 1);
    save(&b, "org", OTHER, Org, "org", 1);
    let result = b.recognize_scoped(ALERT, Public).unwrap();
    assert_eq!(result.verdict, Verdict::Recognized { memory_id: public });
    assert_eq!(serde_json::to_string(&result).unwrap(), expected);
    let turn = b
        .turn(&TurnRequest::query("ledger", Public).with_observations(&[ALERT, OTHER]))
        .unwrap();
    assert_eq!(
        serde_json::to_string(&turn.recognition[0]).unwrap(),
        expected
    );
    let novel = &turn.recognition[1];
    assert_eq!(novel.verdict, Verdict::Novel);
    assert!(novel.traces.is_empty() && novel.evidence.is_empty());
    assert_eq!(
        (novel.familiarity, novel.odds_of_old, novel.novelty),
        (0.0, 0.0, 1.0)
    );
    for (scope, copies) in [(Private, 2), (Team, 2), (Org, 1)] {
        assert_eq!(
            b.encounter(OTHER, scope, 0).unwrap().history.unwrap().basis,
            MatchBasis::Exact {
                occurrences: copies
            }
        );
    }
    assert!(b.encounter(OTHER, Public, 3).unwrap().history.is_none());
    assert_eq!(
        b.derivation_health(1).unwrap().orphaned_recognition_entries,
        0
    );
}

#[test]
fn latest_exact_copy_leads_to_strictly_later_visible_records_only() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    save(&b, "yesterday", ALERT, Public, "old", 0);
    save(&b, "before", "Earlier in the incident", Public, "latest", 1);
    let latest = save(&b, "today", ALERT, Public, "latest", 2);
    save(
        &b,
        "tie",
        "Timestamp tied with observation",
        Public,
        "latest",
        2,
    );
    save(&b, "private", "Private follow-up", Private, "latest", 3);
    save(&b, "unrelated", "An unrelated episode", Public, "other", 4);
    save(
        &b,
        "resolved",
        "Export completed successfully",
        Public,
        "latest",
        6,
    );
    save(
        &b,
        "action",
        "Restored the missing permission",
        Public,
        "latest",
        5,
    );
    save(&b, "newer-secret", ALERT, Private, "secret", 7);
    drop(b);
    let b = reader(&d);
    let result = b.encounter(ALERT, Public, 2).unwrap();
    assert_eq!(result.recognition.unwrap().verdict, Verdict::Familiar);
    let h = result.history.unwrap();
    assert_eq!(h.basis, MatchBasis::Exact { occurrences: 2 });
    assert_eq!(h.prior.id, latest);
    assert_eq!(h.prior.source.as_deref(), Some("observer"));
    assert_eq!(
        h.following
            .iter()
            .map(|m| m.key.as_str())
            .collect::<Vec<_>>(),
        ["action", "resolved"]
    );
    assert_eq!(
        b.encounter(ALERT, Public, 1)
            .unwrap()
            .history
            .unwrap()
            .following
            .len(),
        1
    );
    assert!(b
        .encounter(ALERT, Public, 0)
        .unwrap()
        .history
        .unwrap()
        .following
        .is_empty());
    assert_eq!(b.count_retrieval_events().unwrap(), 0);
    assert!(b.memory_outcome_evidence(1).unwrap().is_empty());
    assert!(b
        .get_memory(&latest)
        .unwrap()
        .unwrap()
        .last_reinforced_at
        .is_none());
}

#[test]
fn fingerprints_can_locate_an_episode_but_familiarity_alone_cannot() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    save(&b, "one", ALERT, Team, "first", 1);
    save(&b, "fix", "Retried the export", Team, "first", 2);
    let variant = format!("{ALERT}!");
    let h = b.encounter(&variant, Team, 4).unwrap().history.unwrap();
    assert_eq!(h.basis, MatchBasis::Fingerprint);
    assert_eq!(h.following[0].key, "fix");
    save(&b, "two", ALERT, Team, "second", 3);
    let amb = b.encounter(&variant, Team, 4).unwrap();
    assert_eq!(amb.recognition.unwrap().verdict, Verdict::Familiar);
    assert!(amb.history.is_none());
    assert!(b.encounter("  ", Private, 3).unwrap().history.is_none());
}

#[test]
fn byte_proof_survives_a_missing_index_without_inventing_novelty() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    let text = "明日は東京駅の北口で打ち合わせです";
    save(&b, "short", text, Private, "one", 1);
    assert_eq!(
        b.encounter(text, Private, 0)
            .unwrap()
            .history
            .unwrap()
            .prior
            .key,
        "short"
    );
    drop(b);
    let path = d.path().join("recognition.db");
    std::fs::remove_file(&path).unwrap();
    let b = reader(&d);
    assert!(b.recognition_degraded());
    let seen = b.encounter(text, Private, 0).unwrap();
    assert!(seen.recognition.is_none());
    assert_eq!(
        seen.history.unwrap().basis,
        MatchBasis::Exact { occurrences: 1 }
    );
    let unknown = b.encounter(OTHER, Private, 0).unwrap();
    assert!(unknown.recognition.is_none() && unknown.history.is_none());
    assert!(!path.exists());
}

#[test]
fn replacement_is_atomic_across_channels_and_repairs_a_torn_update() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    let id = save(&b, "current", ALERT, Private, "one", 1);
    let db = Connection::open(d.path().join("recognition.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_band BEFORE INSERT ON recognition_minhash_bands
        BEGIN SELECT RAISE(ABORT, 'fail last channel'); END;",
    )
    .unwrap();
    let changed = b.remember("current", OTHER, Private).unwrap();
    assert!(!changed.has_no_reported_derivation_error());
    assert_eq!(
        b.derivation_health(2)
            .unwrap()
            .missing_recognition_enrollment,
        1
    );
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM recognition_pending", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    // Old enrollment rolled back intact, but cannot identify the replacement.
    assert!(b.recognize(ALERT).unwrap().traces.is_empty());
    let partial = b.encounter(ALERT, Private, 2).unwrap();
    assert!(partial.recognition.is_none() && partial.history.is_none());
    assert_eq!(
        b.encounter(OTHER, Private, 2)
            .unwrap()
            .history
            .unwrap()
            .prior
            .id,
        id
    );
    db.execute_batch("DROP TRIGGER fail_band").unwrap();
    b.repair_derivations(10).unwrap();
    assert!(b.derivation_health(10).unwrap().is_healthy());
    assert_eq!(
        b.recognize(OTHER).unwrap().verdict,
        Verdict::Recognized {
            memory_id: id.clone()
        }
    );
    assert_eq!(b.recognize(ALERT).unwrap().verdict, Verdict::Novel);
    assert!(b
        .remember("current", ALERT, Private)
        .unwrap()
        .has_no_reported_derivation_error());
    assert_eq!(b.recognize(OTHER).unwrap().verdict, Verdict::Novel);
    assert_eq!(
        b.recognize(ALERT).unwrap().verdict,
        Verdict::Recognized {
            memory_id: id.clone()
        }
    );
    assert!(b.forget("current").unwrap().fully_forgotten());
    assert!(!b.recognition_residue(&id).unwrap());
    assert!(b.encounter(ALERT, Private, 1).unwrap().history.is_none());
}

#[test]
fn residue_is_detectable_even_without_a_marker_or_winning_verdict() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    let id = save(&b, "one", ALERT, Private, "first", 1);
    let conn = Connection::open(d.path().join("recognition.db")).unwrap();
    conn.execute_batch(
        "DELETE FROM recognition_enrolled; DELETE FROM recognition_pairs;
        DELETE FROM recognition_grams; DELETE FROM recognition_minhash_sig",
    )
    .unwrap();
    assert!(b.recognition_residue(&id).unwrap());
    assert!(b.forget("one").unwrap().fully_forgotten());
    assert!(!b.recognition_residue(&id).unwrap());
}

#[test]
fn legacy_index_can_be_read_without_migration_then_upgraded_from_primary_bytes() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    let id = save(&b, "old", ALERT, Public, "one", 1);
    drop(b);
    let db = Connection::open(d.path().join("recognition.db")).unwrap();
    db.execute_batch("ALTER TABLE recognition_enrolled DROP COLUMN content_hash")
        .unwrap();
    let ro = reader(&d);
    assert_eq!(
        ro.recognize(ALERT).unwrap().verdict,
        Verdict::Recognized {
            memory_id: id.clone()
        }
    );
    assert!(ro.recognize_scoped(ALERT, Public).is_err());
    let seen = ro.encounter(ALERT, Public, 1).unwrap();
    assert!(seen.recognition.is_none());
    assert_eq!(seen.history.unwrap().prior.id, id);
    assert!(db
        .prepare("SELECT content_hash FROM recognition_enrolled")
        .is_err());
    drop(ro);
    let b = Brain::open(d.path()).unwrap();
    assert!(!b.derivation_health(10).unwrap().is_healthy());
    b.repair_derivations(10).unwrap();
    assert!(b.derivation_health(10).unwrap().is_healthy());
    assert_eq!(
        b.recognize_scoped(ALERT, Public).unwrap().verdict,
        Verdict::Recognized { memory_id: id }
    );
}

#[test]
fn exact_history_verifies_bytes_and_old_rows_without_hashes() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    save(&b, "right", ALERT, Public, "one", 1);
    save(&b, "wrong", OTHER, Public, "two", 2);
    let db = Connection::open(d.path().join("memory.db")).unwrap();
    db.execute_batch("UPDATE memories SET content_hash=(SELECT content_hash FROM memories WHERE key='right') WHERE key='wrong';
                      UPDATE memories SET content_hash=NULL WHERE key='right'").unwrap();
    let h = b.encounter(ALERT, Public, 0).unwrap().history.unwrap();
    assert_eq!(h.prior.key, "right");
    assert_eq!(h.basis, MatchBasis::Exact { occurrences: 1 });
}

#[test]
fn a_hidden_orphan_cannot_disclose_content_or_dilute_a_public_match() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    save(&b, "public", ALERT, Public, "one", 1);
    let original = serde_json::to_string(&b.recognize_scoped(ALERT, Public).unwrap()).unwrap();
    save(&b, "lost", ALERT, Public, "two", 2);
    let db = Connection::open(d.path().join("memory.db")).unwrap();
    db.execute("DELETE FROM memories WHERE key='lost'", [])
        .unwrap();
    assert_eq!(
        original,
        serde_json::to_string(&b.recognize_scoped(ALERT, Public).unwrap()).unwrap()
    );
    assert_eq!(
        b.derivation_health(1).unwrap().orphaned_recognition_entries,
        1
    );
}

#[test]
fn a_repaired_import_is_forgotten_under_its_stored_id() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    let db = Connection::open(d.path().join("memory.db")).unwrap();
    db.execute(
        "INSERT INTO memories (id, key, content) VALUES ('import-id', 'import-key', ?1)",
        [ALERT],
    )
    .unwrap();
    b.repair_derivations(10).unwrap();
    assert!(b.recognition_residue("import-id").unwrap());
    let history = b.encounter(ALERT, Private, 0).unwrap().history.unwrap();
    assert_eq!(history.prior.id, "import-id");
    assert!(b.forget("import-key").unwrap().fully_forgotten());
    assert!(!b.recognition_residue("import-id").unwrap());
}

#[test]
fn an_incomplete_observation_cannot_claim_novelty_or_log_a_delivery() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    save(&b, "visible", ALERT, Public, "one", 1);
    let hidden = save(&b, "private", OTHER, Private, "two", 2);
    let db = Connection::open(d.path().join("recognition.db")).unwrap();
    db.execute(
        "DELETE FROM recognition_enrolled WHERE memory_id=?1",
        [&hidden],
    )
    .unwrap();
    assert!(b
        .turn(&TurnRequest::query("export", Private).with_observations(&[OTHER]))
        .is_err());
    assert!(b.memory_outcome_evidence(10).unwrap().is_empty());
    assert!(b.turn(&TurnRequest::query("export", Private)).is_ok());
    assert!(b
        .turn(&TurnRequest::query("export", Public).with_observations(&[ALERT]))
        .is_ok());
}

#[test]
fn encounter_respects_submillisecond_order_and_equivalent_offsets() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    for (key, text, fraction) in [
        ("older", ALERT, "000000001"),
        ("latest", ALERT, "000000002"),
        ("tie", "Same instant", "000000002"),
        ("second", "Later", "000000004"),
        ("first", "Next", "000000003"),
    ] {
        b.remember_with(
            key,
            text,
            RememberOpts {
                visibility: Public,
                episode_id: Some("precise".into()),
                created_at: Some(format!("2026-01-01T11:00:00.{fraction}Z").parse().unwrap()),
                ..Default::default()
            },
        )
        .unwrap();
    }
    // Imported times can carry an offset or use SQLite's UTC notation.
    let db = Connection::open(d.path().join("memory.db")).unwrap();
    db.execute_batch(
        "UPDATE memories SET created_at='2026-01-01T07:00:00.000000002-04:00' WHERE key='tie';
                      UPDATE memories SET created_at='2026-01-01 11:00:01' WHERE key='second'",
    )
    .unwrap();
    let h = b.encounter(ALERT, Public, 2).unwrap().history.unwrap();
    assert_eq!(h.basis, MatchBasis::Exact { occurrences: 2 });
    assert_eq!(h.prior.key, "latest");
    assert_eq!(
        h.following
            .iter()
            .map(|m| m.key.as_str())
            .collect::<Vec<_>>(),
        ["first", "second"]
    );
}

#[test]
fn a_rivals_shingles_never_identify_the_winner() {
    let words = "amber birch cedar dawn elm frost grape hazel iris jade kelp lime maple nutmeg oak pine quartz rose sage thyme";
    let ids = (1..=32)
        .map(|i| format!("ID{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let rival = format!(
        "{ids} grape hazel iris jade kelp lime maple nutmeg oak pine quartz rose sage thyme"
    );
    for reverse in [false, true] {
        let d = TempDir::new().unwrap();
        let b = Brain::open(d.path()).unwrap();
        let mut items = [
            (
                "A",
                "amber birch cedar dawn elm frost grape hazel iris jade kelp",
            ),
            ("B", rival.as_str()),
        ];
        if reverse {
            items.reverse();
        }
        for (key, line) in items {
            save(&b, key, line, Public, key, 1);
        }
        let encounter = b.encounter(words, Public, 2).unwrap();
        let r = encounter.recognition.unwrap();
        assert!(r.familiarity >= 0.60);
        assert_eq!(r.verdict, Verdict::Familiar);
        assert!(encounter.history.is_none());
    }
}

#[test]
fn conflict_keeps_the_evidence_but_cannot_select_history() {
    use spectral::RecognitionConflict::*;
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    let prior = "We decided to approve the nightly ledger export from Robin to Jesse after the finance review of 140 transfers";
    save(&b, "prior", prior, Public, "first", 1);
    for (probe, reason) in [
        (prior.replace("to approve", "not to approve"), Polarity),
        (prior.replace("140", "141"), Value),
        (prior.replace("Robin to Jesse", "Jesse to Robin"), Direction),
    ] {
        let encounter = b.encounter(&probe, Public, 1).unwrap();
        let signal = encounter.recognition.unwrap();
        assert_eq!(signal.verdict, Verdict::Familiar);
        assert_eq!(signal.conflict, Some(reason));
        assert!(!signal.evidence.is_empty());
        assert_eq!(b.recognize(&probe).unwrap().conflict, Some(reason));
        assert!(encounter.history.is_none());
    }
}

#[test]
fn revising_content_moves_the_observation_without_moving_row_creation() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    save(&b, "edited", ALERT, Public, "old", 2);
    save(&b, "old-next", "Earlier result", Public, "old", 3);
    save(&b, "edited", OTHER, Public, "new", 10);
    save(&b, "new-next", "Later result", Public, "new", 12);
    let h = b.encounter(OTHER, Public, 2).unwrap().history.unwrap();
    assert!(h.prior.created_at.unwrap().contains("11:10:00"));
    assert_eq!(h.following.len(), 1);
    assert_eq!(h.following[0].key, "new-next");
    assert!(b
        .get_memory(&h.prior.id)
        .unwrap()
        .unwrap()
        .created_at
        .unwrap()
        .contains("11:02:00"));
    assert!(b.encounter(ALERT, Public, 1).unwrap().history.is_none());
}

#[test]
fn cached_visibility_and_enrollment_follow_external_commits() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    save(&b, "one", ALERT, Public, "first", 1);
    let db = Connection::open(d.path().join("memory.db")).unwrap();
    for _ in 0..2 {
        assert!(matches!(
            b.recognize_scoped(ALERT, Public).unwrap().verdict,
            Verdict::Recognized { .. }
        ));
    }
    db.execute_batch("UPDATE memories SET visibility='private'")
        .unwrap();
    assert_eq!(
        b.recognize_scoped(ALERT, Public).unwrap().verdict,
        Verdict::Novel
    );
    db.execute_batch("UPDATE memories SET visibility='public'")
        .unwrap();
    assert!(b.recognize_scoped(ALERT, Public).is_ok());
    Connection::open(d.path().join("recognition.db"))
        .unwrap()
        .execute_batch("DELETE FROM recognition_enrolled")
        .unwrap();
    assert!(b.recognize_scoped(ALERT, Public).is_err());
    assert!(b.encounter(ALERT, Public, 0).unwrap().recognition.is_none());
}

#[test]
fn ordered_observations_disambiguate_twins_and_abstain_on_a_second_alignment() {
    use spectral::RecognitionContext;
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    let steps = [
        "Checked archive manifests",
        "Copied the nightly backup",
        ALERT,
    ];
    for (episode, offset, order, outcome) in [
        ("A", 1, [0, 1, 2], "Removed old archives"),
        ("B", 6, [1, 0, 2], "Increased the volume quota"),
        ("secret", 11, [0, 1, 2], "Hidden result"),
    ] {
        for (i, line) in order
            .map(|j| steps[j])
            .into_iter()
            .chain([outcome])
            .enumerate()
        {
            save(
                &b,
                &format!("{episode}-{i}"),
                line,
                if episode == "secret" { Private } else { Public },
                episode,
                offset + i as u32,
            );
        }
    }
    save(&b, "private-step", "Secret follow-up", Private, "A", 5);
    let ctx = RecognitionContext::empty();
    let lookup = |obs: &[&str]| b.recognize_sequence(obs, Public, &ctx, 2).unwrap();
    let m = lookup(&steps).unwrap();
    assert_eq!(m.following.len(), 1);
    assert_eq!(m.following[0].key, "A-3");
    assert_eq!(m.matched[0].key, "A-0");
    assert_eq!(m.variant, None);
    assert_eq!(
        b.encounter(ALERT, Public, 1)
            .unwrap()
            .history
            .unwrap()
            .following[0]
            .key,
        "B-3"
    );
    let alternate = lookup(&[steps[1], steps[0], steps[2]]).unwrap();
    assert_eq!(alternate.following[0].key, "B-3");
    let turn = b
        .turn(&TurnRequest::query("backup", Public).with_observations(&steps))
        .unwrap();
    assert_eq!(turn.sequence, Some(m));
    assert!(turn
        .recognition
        .iter()
        .all(|r| r.verdict == Verdict::Familiar));
    assert!(b
        .turn(&TurnRequest::query(ALERT, Public))
        .unwrap()
        .sequence
        .is_none());
    assert_eq!(
        lookup(&["CHECKED  archive manifests", steps[1], ALERT])
            .unwrap()
            .variant,
        Some(0)
    );
    assert!(lookup(&[steps[0], ALERT, steps[1]]).is_none());
    assert!(lookup(&[steps[0], steps[0], steps[0]]).is_none());
    assert!(lookup(&steps[..2]).is_none());
    assert!(b
        .recognize_sequence(&steps, Private, &ctx, 2)
        .unwrap()
        .is_none());
    assert!(b
        .recognize_sequence(&steps, Public, &ctx.clone().with_session("A"), 2)
        .unwrap()
        .is_none());
    assert!(b
        .recognize_sequence(
            &steps,
            Public,
            &ctx.clone()
                .with_now("2026-01-01T11:03:00Z".parse().unwrap()),
            2
        )
        .unwrap()
        .is_none());
    for (i, &step) in steps.iter().enumerate() {
        save(
            &b,
            &format!("copy-{i}"),
            step,
            Public,
            "copy",
            20 + i as u32,
        );
    }
    assert!(lookup(&steps).is_none());
    b.forget("copy-1").unwrap();
    assert!(lookup(&steps).is_some());
    b.forget("A-1").unwrap();
    assert!(lookup(&steps).is_none());
}

#[test]
fn common_openings_do_not_hide_a_unique_run_or_its_competitor() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    let steps = [
        "Left home",
        "Caught the 83 ferry",
        "Walked to the music school",
    ];
    let lookup = |obs: &[&str]| {
        b.recognize_sequence(obs, Public, &spectral::RecognitionContext::empty(), 1)
            .unwrap()
    };
    for (i, line) in steps.iter().chain([&"Picked up violin"]).enumerate() {
        save(&b, &format!("music-{i}"), line, Public, "music", i as u32);
    }
    // The first two lists fit individually but their union exceeds 64.
    for i in 0..70 {
        let ep = format!("trip-{i}");
        save(&b, &ep, steps[i % 2], Public, &ep, 0);
    }
    let hit = lookup(&steps).unwrap();
    assert_eq!(hit.following[0].content, "Picked up violin");
    // Now the first list alone exceeds the budget. Either of the two
    // remaining steps may be the formatting variant.
    for i in 0..35 {
        let ep = format!("walk-{i}");
        save(&b, &ep, steps[0], Public, &ep, 0);
    }
    assert_eq!(lookup(&steps), Some(hit));
    for i in [1, 2] {
        let mut obs = steps;
        let changed = steps[i].to_uppercase();
        obs[i] = &changed;
        assert_eq!(lookup(&obs).unwrap().variant, Some(i));
    }
    for (i, line) in [steps[0], "Caught  the 83 ferry", steps[2]]
        .iter()
        .enumerate()
    {
        save(&b, &format!("other-{i}"), line, Public, "other", i as u32);
    }
    assert!(lookup(&steps).is_none());
}

#[test]
fn sequence_reads_legacy_steps_and_verifies_their_bytes() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    let steps = [
        "Opened the studio",
        "Set up the microphones",
        "Recorded the recital",
    ];
    for (i, line) in steps.iter().enumerate() {
        save(&b, &format!("studio-{i}"), line, Public, "studio", i as u32);
    }
    let lookup = || {
        b.recognize_sequence(&steps, Public, &spectral::RecognitionContext::empty(), 0)
            .unwrap()
    };
    let db = Connection::open(d.path().join("memory.db")).unwrap();
    db.execute_batch("UPDATE memories SET content_hash=NULL WHERE key != 'studio-2'")
        .unwrap();
    assert_eq!(lookup().unwrap().matched[2].content, steps[2]);
    // A stale matching hash on a later step cannot prove byte equality.
    db.execute_batch("UPDATE memories SET content='Cancelled the recording' WHERE key='studio-2'")
        .unwrap();
    assert!(lookup().is_none());
}

#[test]
fn common_origin_is_not_credited_use() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    for (key, text) in [("one", ALERT), ("two", OTHER)] {
        b.remember_with(
            key,
            text,
            RememberOpts {
                session_id: Some("one-session".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    }
    assert_eq!(b.count_retrieval_events().unwrap(), 0);
    assert_eq!(b.rebuild_co_retrieval_index().unwrap(), 1);
    assert_eq!(
        b.rebuild_co_retrieval_index_for_methods(&["turn:".into()])
            .unwrap(),
        0
    );
}

#[test]
fn rapid_observations_without_supplied_dates_preserve_order() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    let lines = [
        "Booked the ferry",
        "Checked the forecast",
        "Packed the bicycle",
        "Caught the early crossing",
    ];
    for (i, text) in lines.iter().enumerate() {
        b.remember_with(
            &format!("ferry-{i}"),
            text,
            RememberOpts {
                visibility: Public,
                episode_id: Some("commute".into()),
                ..Default::default()
            },
        )
        .unwrap();
    }
    let observed = b
        .recognize_sequence(
            &lines[..3],
            Public,
            &spectral::RecognitionContext::empty(),
            1,
        )
        .unwrap()
        .unwrap();
    assert_eq!(observed.following[0].content, lines[3]);
}

#[test]
fn rotating_views_track_single_writes_batches_and_missing_hidden_versions() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    let levels = [Public, Org, Team, Private];
    let public_id = save(&b, "public", ALERT, Public, "morning", 1);
    let expected = serde_json::to_vec(&b.recognize_scoped(ALERT, Public).unwrap()).unwrap();
    let compare_with_reader = || {
        let fresh = reader(&d);
        for level in levels {
            for line in [ALERT, OTHER] {
                let actual = b.recognize_scoped(line, level).unwrap();
                let clean = fresh.recognize_scoped(line, level).unwrap();
                assert_eq!(
                    serde_json::to_vec(&actual).unwrap(),
                    serde_json::to_vec(&clean).unwrap()
                );
            }
        }
    };
    compare_with_reader();
    let hidden = save(&b, "hidden", ALERT, Team, "private", 2);
    compare_with_reader();
    // Editing an existing key preserves its stored visibility even when the
    // caller requests Public. The cache must use the persisted row.
    save(&b, "hidden", OTHER, Public, "edit", 3);
    compare_with_reader();
    assert_eq!(
        b.recognize_scoped(OTHER, Org).unwrap().verdict,
        Verdict::Novel
    );
    assert_eq!(
        b.recognize_scoped(OTHER, Team).unwrap().verdict,
        Verdict::Recognized {
            memory_id: hidden.clone()
        }
    );
    assert_eq!(
        serde_json::to_vec(&b.recognize_scoped(ALERT, Public).unwrap()).unwrap(),
        expected
    );

    let sidecar = Connection::open(d.path().join("recognition.db")).unwrap();
    sidecar
        .execute(
            "DELETE FROM recognition_enrolled WHERE memory_id=?1",
            [&hidden],
        )
        .unwrap();
    for level in [Private, Team] {
        assert!(b.recognize_scoped(OTHER, level).is_err());
    }
    for level in [Public, Org] {
        assert_eq!(
            b.recognize_scoped(ALERT, level).unwrap().verdict,
            Verdict::Recognized {
                memory_id: public_id.clone()
            }
        );
    }
    // An unrelated single edit cannot heal, or conceal, a missing marker.
    save(&b, "new", OTHER, Org, "meeting", 4);
    assert!(b.recognize_scoped(OTHER, Team).is_err());
    assert!(b.recognize_scoped(OTHER, Org).is_ok());
    save(&b, "hidden", ALERT, Team, "repair", 5);
    compare_with_reader();
    save(&b, "public", OTHER, Public, "late", 6);
    save(&b, "fourth", ALERT, Private, "late", 7);
    compare_with_reader();
    b.forget("public").unwrap();
    compare_with_reader();
    assert_eq!(
        b.recognize_scoped(OTHER, Public).unwrap().verdict,
        Verdict::Novel
    );
}

#[test]
fn partial_replay_recovers_one_internal_step_without_promoting_it_to_an_observation() {
    use spectral::RecognitionContext;
    let d = TempDir::new().unwrap();
    let brain = Brain::open(d.path()).unwrap();
    let lines = [
        "Picked Juniper up from the sitter",
        "Collected the ferry tickets at the terminal",
        "Packed the carrier in the van",
        "Arrived at the veterinary clinic",
        "Asked the vet about the missing vaccination record",
    ];
    for (i, line) in lines.iter().enumerate() {
        save(
            &brain,
            &format!("visit-{i}"),
            line,
            Public,
            "visit",
            i as u32 * 2,
        );
    }
    save(&brain, "private", "Secret destination", Private, "visit", 3);
    let ctx = RecognitionContext::empty();
    let read = reader(&d);
    let lookup = |obs: &[&str], scope, ctx: &RecognitionContext| {
        read.recognize_situation(obs, scope, ctx, 1).unwrap()
    };
    for gap in 1..=2 {
        let mut observed = lines[..4].to_vec();
        observed.remove(gap);
        assert!(read
            .recognize_sequence(&observed, Public, &ctx, 1)
            .unwrap()
            .is_none());
        let r = lookup(&observed, Public, &ctx);
        assert_eq!(r.recognition.len(), 3);
        assert!(r.sequence.is_none());
        let c = r.completion.unwrap();
        assert_eq!(c.before_observation, gap);
        assert_eq!(c.missing.key, format!("visit-{gap}"));
        assert_eq!(c.missing.source.as_deref(), Some("observer"));
        assert_eq!(
            c.matched
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>(),
            observed
        );
        assert_eq!(c.following[0].key, "visit-4");
        assert!(
            lookup(&observed, Private, &ctx).completion.is_none(),
            "two gaps"
        );
        assert!(
            lookup(&observed, Public, &ctx.clone().with_session("visit"))
                .completion
                .is_none()
        );
        assert!(lookup(
            &observed,
            Public,
            &ctx.clone()
                .with_now("2026-01-01T11:07:00Z".parse().unwrap())
        )
        .completion
        .is_none());
        let turn = brain
            .turn(&TurnRequest::query("veterinary", Public).with_observations(&observed))
            .unwrap();
        assert_eq!(turn.completion, Some(c));
    }
    let observed = [lines[0], lines[2], lines[3]];
    let mut changed = observed;
    changed[1] = "Did not pack the carrier in the van";
    assert!(lookup(&changed, Public, &ctx).completion.is_none());
    let mut reversed = observed;
    reversed.swap(0, 1);
    assert!(lookup(&reversed, Public, &ctx).completion.is_none());
    assert!(lookup(&observed[..2], Public, &ctx).completion.is_none());
    assert!(lookup(&[lines[0], lines[1], lines[1]], Public, &ctx)
        .completion
        .is_none());
    // A second possible gap cannot be broken by recency.
    for (i, line) in [lines[0], lines[2], "Stopped to buy groceries", lines[3]]
        .iter()
        .enumerate()
    {
        save(
            &brain,
            &format!("other-{i}"),
            line,
            Public,
            "other",
            10 + i as u32,
        );
    }
    assert!(lookup(&observed, Public, &ctx).completion.is_none());
    // A true consecutive run still wins over either partial explanation.
    for (i, line) in observed.iter().enumerate() {
        save(
            &brain,
            &format!("exact-{i}"),
            line,
            Public,
            "exact",
            20 + i as u32,
        );
    }
    let exact = lookup(&observed, Public, &ctx);
    assert!(exact.completion.is_none());
    assert_eq!(exact.sequence.unwrap().matched[0].key, "exact-0");
}

#[test]
fn a_repeated_or_time_tied_step_cannot_fix_the_position_of_a_gap() {
    let d = TempDir::new().unwrap();
    let b = Brain::open(d.path()).unwrap();
    let steps = ["Ferry terminal", "Booking reference", "Piano lesson"];
    let lookup = || {
        b.recognize_situation(&steps, Public, &spectral::RecognitionContext::empty(), 1)
            .unwrap()
    };
    for (i, line) in [steps[0], steps[1], steps[1], steps[2]].iter().enumerate() {
        save(&b, &format!("s{i}"), line, Public, "same", i as u32);
    }
    assert!(lookup().completion.is_none());
    b.forget("s2").unwrap();
    save(&b, "tied", "Call instructor", Public, "same", 1);
    assert!(lookup().completion.is_none());
    b.forget("tied").unwrap();
    save(&b, "unique", "Call instructor", Public, "same", 2);
    assert_eq!(lookup().completion.unwrap().missing.key, "unique");
}

#[test]
fn only_observed_positions_can_connect_an_ambiguous_replay_to_a_companion() {
    use spectral::{MemoryOutcome, RecognitionContext};
    let d = TempDir::new().unwrap();
    let brain = Brain::open(d.path()).unwrap();
    let steps = [
        "Picked Juniper up from the sitter",
        "Checked in for the Dartmouth crossing",
        "Boarded the early ferry with Juniper",
        "Arrived at the veterinary clinic",
    ];
    for (trip, order) in [("first", [0, 1, 2, 3]), ("second", [2, 1, 0, 3])] {
        for (i, j) in order.into_iter().enumerate() {
            save(
                &brain,
                &format!("{trip}-{i}"),
                steps[j],
                Public,
                trip,
                i as u32,
            );
        }
    }
    brain
        .remember(
            "packing",
            "The blue carrier is under the basement stairs",
            Public,
        )
        .unwrap();
    let use_pair = |anchor: &str, query: &str| {
        for _ in 0..2 {
            let turn = brain.turn(&TurnRequest::query(query, Public)).unwrap();
            brain
                .record_turn_outcome(
                    &turn.receipt,
                    &[
                        (anchor, MemoryOutcome::Used),
                        ("packing", MemoryOutcome::Used),
                    ],
                )
                .unwrap();
        }
    };
    let observed = [steps[0], steps[2], steps[3]];
    let lookup = || {
        brain
            .recognize_situation(&observed, Public, &RecognitionContext::empty(), 1)
            .unwrap()
    };
    use_pair("first-0", "sitter carrier");
    use_pair("first-1", "Dartmouth carrier");
    let report = lookup();
    assert!(report
        .recognition
        .iter()
        .all(|r| r.verdict == Verdict::Familiar));
    assert_eq!(report.completion.unwrap().missing.key, "first-1");
    assert!(
        report.connections.is_empty(),
        "a completion cannot cast a vote"
    );
    use_pair("first-2", "ferry carrier");
    let report = lookup();
    assert!(report.used_together.is_empty(), "the final cue had no pair");
    let run = report.completion.unwrap();
    let link = &report.connections[0];
    assert_eq!(link.memory.key, "packing");
    assert_eq!(link.via.len(), 2);
    for (index, support) in link.via.iter().enumerate() {
        assert_eq!(support.observation, index);
        assert_eq!(support.anchor_id, run.matched[index].id);
        assert_eq!(support.turns, 2);
    }
    // A competing alignment withdraws all ambiguous anchors at once.
    for (i, text) in steps.into_iter().enumerate() {
        save(
            &brain,
            &format!("third-{i}"),
            text,
            Public,
            "third",
            20 + i as u32,
        );
    }
    let report = lookup();
    assert!(report.completion.is_none() && report.connections.is_empty());
}

#[test]
fn dialogue_is_scoped_bounded_and_does_not_credit_exposure() {
    let dir = TempDir::new().unwrap();
    let brain = Brain::open(dir.path()).unwrap();
    let topic = "Where did we put the saxophone?";
    let answer = "Café shelf";
    let budget = topic.len() + answer.len() + 2;
    save(
        &brain,
        "other",
        "Other conversation",
        Public,
        "elsewhere",
        1,
    );
    let id = save(&brain, "question", topic, Public, "lesson", 2);
    save(&brain, "secret", "Private answer", Private, "lesson", 3);
    save(&brain, "answer", answer, Public, "lesson", 4);
    let ctx =
        spectral::RecognitionContext::empty().with_now("2026-01-01T11:04:00Z".parse().unwrap());
    let read = |b: &Brain, scope, n, bytes| {
        b.recall_dialogue("saxophone", scope, &ctx, n, bytes)
            .unwrap()
    };
    let db = Connection::open(dir.path().join("memory.db")).unwrap();
    let state =
        || {
            db.query_row(
        "SELECT (SELECT count(*) FROM retrieval_events), (SELECT count(*) FROM turn_events),
                sum(signal_score) FROM memories", [],
        |r| Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,f64>(2)?))
    ).unwrap()
        };
    let before = state();
    let turns = read(&brain, Public, 40, budget);
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].memory.id, id);
    assert_eq!(turns[0].via, None);
    assert_eq!(turns[1].memory.key, "answer");
    assert_eq!(turns[1].via.as_deref(), Some(id.as_str()));
    assert_eq!(read(&reader(&dir), Public, 40, budget), turns);
    assert_eq!(read(&brain, Public, 40, budget - 1), turns[..1]);
    assert_eq!(read(&brain, Public, 1, budget), turns[..1]);
    assert!(read(&brain, Public, 0, budget).is_empty());
    assert!(read(&brain, Public, 40, 0).is_empty());
    assert_eq!(read(&brain, Private, 40, 1000)[1].memory.key, "secret");
    assert_eq!(state(), before);
}

#[test]
fn dialogue_budgets_count_valid_pairs_and_expand_the_final_odd_hit() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    for (n, key) in ["a", "b", "c", "d", "e"].iter().enumerate() {
        let minute = 3 * n as u32;
        let text = if n == 0 {
            format!("cobalt {}", "long ".repeat(40))
        } else {
            format!("cobalt {key}")
        };
        save(&brain, &format!("{key}0"), "é", Public, key, minute);
        save(&brain, key, &text, Public, key, minute + 1);
        save(&brain, &format!("{key}2"), "ok", Public, key, minute + 2);
    }
    let mut hits = brain
        .prepare_turn(&TurnRequest::query("cobalt", Public))
        .with_reviews(&[], 5)
        .deliver()?
        .turn
        .hits;
    hits.sort_by(|a, b| a.key.cmp(&b.key));
    assert_eq!(hits.len(), 5);
    let mut stale = hits[4].clone();
    stale.content.clear();
    hits.insert(1, stale);
    let store = spectral_ingest::sqlite_store::SqliteStore::open(&dir.path().join("memory.db"))?;
    let cutoff = "2026-01-02T00:00:00Z".parse()?;
    let expected = ["a", "b", "a0", "a2", "c", "d", "b0", "b2", "e", "c0", "c2"];
    for limit in 1..=expected.len() {
        let got = store.dialogue_context(&hits, Public, cutoff, limit, 6000)?;
        let keys: Vec<_> = got.iter().map(|t| t.memory.key.as_str()).collect();
        assert_eq!(keys, expected[..limit]);
    }
    // An oversized direct hit still anchors its two short neighbors.
    let tight = store.dialogue_context(&hits, Public, cutoff, 6, 15)?;
    let keys: Vec<_> = tight.iter().map(|t| t.memory.key.as_str()).collect();
    assert_eq!(keys, ["b", "a0", "a2"]);
    assert_eq!(tight[1].via.as_deref(), Some(hits[0].id.as_str()));
    Ok(())
}

#[test]
fn dialogue_refuses_ambiguous_order_and_unavailable_records() {
    let dir = TempDir::new().unwrap();
    let brain = Brain::open(dir.path()).unwrap();
    save(&brain, "anchor", "One bronze sundial", Public, "museum", 2);
    save(
        &brain,
        "future",
        "Later at the entrance",
        Public,
        "museum",
        5,
    );
    let ctx =
        spectral::RecognitionContext::empty().with_now("2026-01-01T11:04:00Z".parse().unwrap());
    let read = || {
        brain
            .recall_dialogue("sundial", Public, &ctx, 40, 6000)
            .unwrap()
    };
    assert_eq!(read().len(), 1);
    save(&brain, "first", "Before the tour", Public, "museum", 1);
    save(&brain, "tied", "At the doorway", Public, "museum", 1);
    assert_eq!(read().len(), 1);
    brain.forget("tied").unwrap();
    assert_eq!(read()[1].memory.key, "first");
    save(
        &brain,
        "first",
        "A subsequent correction",
        Public,
        "museum",
        6,
    );
    assert_eq!(read().len(), 1);
    brain.forget("anchor").unwrap();
    assert!(read().is_empty());
}
