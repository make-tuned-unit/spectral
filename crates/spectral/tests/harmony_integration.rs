//! Interactions among retained indexes, agent context, feedback and delivery.
//! Every assertion is on the public path, including the receipt.
use chrono::{DateTime, Duration, Utc};
use spectral::{
    Brain, HarmonyConfig, MemoryOutcome, RecognitionContext, RememberOpts, TurnPolicyVersion,
    TurnRequest, Visibility::Public,
};

fn at() -> DateTime<Utc> {
    "2024-05-17T07:32:00Z".parse().unwrap()
}

fn save(brain: &Brain, key: &str, episode: &str, text: &str, step: i64) -> anyhow::Result<()> {
    brain.remember_with(
        key,
        text,
        RememberOpts {
            visibility: Public,
            episode_id: Some(episode.into()),
            created_at: Some(at() + Duration::minutes(step)),
            wing: Some("operations".into()),
            ..Default::default()
        },
    )?;
    Ok(())
}

#[test]
fn an_earlier_policy_cannot_change_a_kept_harmony_search() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    save(&brain, "a", "u", "Ana: I packed cedar boxes in May.", 0)?;
    save(&brain, "b", "u", "Ben: I packed cedar boxes in May.", 1)?;
    let q = "Who packed cedar boxes with Ana?";
    let ctx = RecognitionContext::empty().with_session("current");
    let index = brain.conversation_index(Public, &ctx)?;
    let cfg = HarmonyConfig::full();
    let fresh = brain.harmony_search(Some(&index), q, Public, &ctx, &cfg, 6, 6000)?;
    assert_eq!(fresh.matches[0].key, "a");
    let request = TurnRequest::query(q, Public).with_context(ctx.clone());
    let mut other = request.clone();
    other.policy = TurnPolicyVersion::ConversationsDatesV1;
    brain
        .prepare_turn(&other)
        .with_isolate_notes(true)
        .with_event_date_cue(true)
        .deliver()?;
    let kept = brain
        .prepare_turn(&request)
        .with_harmony_kept(cfg.clone(), 6, 6000)
        .deliver()?;
    assert_eq!(kept.harmony, fresh.matches);
    assert_eq!(
        brain
            .harmony_search(None, q, Public, &ctx, &cfg, 6, 6000)?
            .matches,
        fresh.matches
    );
    Ok(())
}

#[test]
fn isolation_is_a_per_turn_choice_for_kept_harmony() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    save(
        &brain,
        "first",
        "notes",
        "Cedar boxes moved into the vault.",
        0,
    )?;
    save(
        &brain,
        "neighbor",
        "notes",
        "Send the invitations tomorrow.",
        1,
    )?;
    let q = "Where are the cedar boxes?";
    let request = TurnRequest::query(q, Public);
    for isolated in [true, false, true] {
        let got = brain
            .prepare_turn(&request)
            .with_harmony_kept(HarmonyConfig::full(), 10, 6000)
            .with_isolate_notes(isolated)
            .deliver()?;
        assert!(got.turn.receipt.delivered_key("first"));
        assert_eq!(got.turn.receipt.delivered_key("neighbor"), !isolated);
        let mut index = brain.conversation_index(Public, &request.context)?;
        index.set_isolate_notes(isolated);
        let fresh = brain
            .prepare_turn(&request)
            .with_harmony(&index, HarmonyConfig::full(), 10, 6000)
            .deliver()?;
        assert_eq!(got.harmony, fresh.harmony);
    }
    Ok(())
}

const SEARCH: &str = "Cobalt gateway recovery runbook";
fn seed(brain: &Brain) -> anyhow::Result<()> {
    for (i, key) in ["first", "second", "third"].iter().enumerate() {
        save(
            brain,
            key,
            key,
            "Cobalt gateway recovery runbook instructions.",
            i as i64,
        )?;
    }
    Ok(())
}

fn report(brain: &Brain, session: &str, entries: &[(&str, MemoryOutcome)]) -> anyhow::Result<()> {
    let mut request = TurnRequest::query(SEARCH, Public)
        .with_context(RecognitionContext::empty().with_session(session));
    request.policy = TurnPolicyVersion::ConversationsV2;
    let t = brain.turn(&request)?;
    brain.record_turn_outcome(&t.receipt, entries)?;
    Ok(())
}

#[test]
fn post_delivery_reranking_keeps_harmony_witnesses_and_keys_aligned() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    seed(&brain)?;
    let cfg = HarmonyConfig {
        enable_ledger_veto: false,
        ..HarmonyConfig::full()
    };
    let initial = brain.harmony_search(
        None,
        SEARCH,
        Public,
        &RecognitionContext::empty(),
        &cfg,
        3,
        6000,
    )?;
    let first = initial.hits[0].key.as_str();
    let last = initial.hits[2].key.as_str();
    report(
        &brain,
        "past",
        &[(first, MemoryOutcome::Wrong), (last, MemoryOutcome::Used)],
    )?;
    let request = TurnRequest::query(SEARCH, Public)
        .with_context(RecognitionContext::empty().with_session("live"));
    let turn = brain
        .prepare_turn(&request)
        .with_harmony_kept(cfg, 3, 6000)
        .with_ledger_outcomes()
        .with_conflict_check()
        .with_dialogue(6, 3000)
        .with_graph()
        .deliver()?;
    assert_ne!(turn.turn.hits[0].key, first);
    assert_eq!(turn.harmony.len(), 3);
    for (rank, (hit, audit)) in turn.turn.hits.iter().zip(&turn.harmony).enumerate() {
        assert_eq!(audit.key, hit.key);
        assert_eq!(audit.final_rank, rank);
        assert!(turn.turn.receipt.delivered_key(&audit.key));
        let old = initial.matches.iter().find(|m| m.key == hit.key).unwrap();
        assert_eq!(audit.lexical_rank, old.lexical_rank);
        assert_eq!(audit.fused_score, old.fused_score);
    }
    assert!(turn.graph.is_some());
    assert!(turn
        .outcome_adjustments
        .iter()
        .any(|a| a.key == first && a.flagged_dispute));
    Ok(())
}

#[test]
fn a_mixed_session_cannot_fuel_harmony_or_the_ambient_layer() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    seed(&brain)?;
    for (session, action) in [
        ("old", MemoryOutcome::Used),
        ("split", MemoryOutcome::Used),
        ("split", MemoryOutcome::Wrong),
    ] {
        report(&brain, session, &[("first", action)])?;
    }
    let ctx = RecognitionContext::empty()
        .with_session("new")
        .with_focus_wing("operations");
    let counts = brain.ledger_outcomes_for_keys(&["first"], Public, &ctx)?;
    assert_eq!(counts["first"].mixed_sessions, 1);
    let search =
        brain.harmony_search(None, SEARCH, Public, &ctx, &HarmonyConfig::full(), 3, 6000)?;
    assert_eq!(search.telemetry.ledger_vetoed, 1);
    let prior = search.matches.iter().find(|m| m.key == "first").unwrap();
    assert_eq!(prior.ambient_score, 0.0);
    assert!(prior.fused_score <= prior.lexical_score);
    assert!(prior.rescued_by.is_empty());
    Ok(())
}

#[test]
fn analogies_keep_old_precedents_but_exclude_live_and_expired_evidence() -> anyhow::Result<()> {
    use rusqlite::{params, Connection};
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    let prior = "We decided against Redis replication because failover caused data loss.";
    let observed = "We decided against Stripe webhooks because retries caused duplicate charges.";
    let mut db = Connection::open(dir.path().join("memory.db"))?;
    let tx = db.transaction()?;
    for (key, episode, visible, content, minute) in [
        ("prior", "old", "public", prior, 0),
        ("hidden", "also-old", "private", prior, 1),
        ("expired", "old", "public", prior, 2),
        ("same", "previous", "public", observed, 3),
        ("live-id", "live", "public", prior, 4),
        ("live-link", "another", "public", prior, 5),
        ("cutoff", "future", "public", prior, 4000),
    ] {
        tx.execute(
            "INSERT INTO memories (id,key,episode_id,visibility,content,created_at)
                    VALUES (?1,?1,?2,?3,?4,?5)",
            params![
                key,
                episode,
                visible,
                content,
                (at() + Duration::minutes(minute)).to_rfc3339()
            ],
        )?;
    }
    tx.execute(
        "UPDATE memories SET valid_to=?1 WHERE key='expired'",
        [(at() + Duration::minutes(6)).to_rfc3339()],
    )?;
    tx.execute(
        "INSERT INTO memory_sessions(memory_id,session_id) VALUES('live-link','live')",
        [],
    )?;
    for i in 10..=2030 {
        tx.execute(
            "INSERT INTO memories (id,key,episode_id,visibility,content,created_at)
                    VALUES (?1,?1,'noise','public','Warehouse shelf inspected.',?2)",
            params![
                format!("shelf-{i}"),
                (at() + Duration::minutes(i)).to_rfc3339()
            ],
        )?;
    }
    tx.commit()?;
    let ctx = RecognitionContext::empty()
        .with_session("live")
        .with_now(at() + Duration::minutes(4000));
    let got = brain.structural_analogies(observed, Public, &ctx, 5)?;
    assert_eq!(
        got.iter()
            .map(|a| a.memory.key.as_str())
            .collect::<Vec<_>>(),
        ["prior"]
    );
    assert_eq!(got[0].memory.content, prior);
    let other = ctx.clone().with_session("fresh");
    let more = brain.structural_analogies(observed, Public, &other, 5)?;
    assert_eq!(
        more.iter()
            .map(|a| a.memory.key.as_str())
            .collect::<Vec<_>>(),
        ["live-id", "live-link", "prior"]
    );
    db.execute(
        "UPDATE memories SET content='Unrelated shipping note.' WHERE key='prior'",
        [],
    )?;
    assert!(brain
        .structural_analogies(observed, Public, &ctx, 5)?
        .is_empty());
    db.execute("DELETE FROM memory_sessions WHERE session_id='live'", [])?;
    let restored = brain.structural_analogies(observed, Public, &ctx, 1)?;
    assert_eq!(restored[0].memory.key, "live-link");
    Ok(())
}

#[test]
fn disputed_questions_and_replies_cannot_transfer_support() -> anyhow::Result<()> {
    for disputed in ["prompt", "answer"] {
        let dir = tempfile::tempdir()?;
        let brain = Brain::open(dir.path())?;
        save(
            &brain,
            "prompt",
            "past",
            "Ana: When did we open the cobalt gateway?",
            0,
        )?;
        save(
            &brain,
            "answer",
            "past",
            "Ben: We opened the cobalt gateway in May.",
            1,
        )?;
        let cfg = HarmonyConfig {
            enable_spectrogram: true,
            enable_ledger_veto: true,
            ..HarmonyConfig::lexical_only()
        };
        let ask = |session: &str| {
            let req = TurnRequest::query("cobalt gateway", Public)
                .with_context(RecognitionContext::empty().with_session(session));
            brain
                .prepare_turn(&req)
                .with_harmony_kept(cfg.clone(), 2, 6000)
                .deliver()
        };
        let before = ask("feedback")?;
        let reply = before.harmony.iter().find(|m| m.key == "answer").unwrap();
        assert!(
            reply.matched_cognitive_dims.contains(&"qa_transfer"),
            "{reply:?}"
        );
        brain.record_turn_outcome(&before.turn.receipt, &[(disputed, MemoryOutcome::Wrong)])?;
        let after = ask("live")?;
        let reply = after.harmony.iter().find(|m| m.key == "answer").unwrap();
        assert!(
            !reply.matched_cognitive_dims.contains(&"qa_transfer"),
            "{disputed}: {reply:?}"
        );
        if disputed == "answer" {
            assert_eq!(reply.spectrogram_score, 0.0);
        }
    }
    Ok(())
}

#[test]
fn graph_support_follows_document_content_not_a_reused_source_name() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::builder()
        .data_dir(dir.path())
        .ontology_path("../spectral-graph/tests/fixtures/brain_ontology.toml")
        .build()?;
    let text = "Mark recorded sample times for the laboratory.";
    save(&brain, "actual", "a", text, 0)?;
    save(
        &brain,
        "reused-name",
        "b",
        "Mark packed the conference handouts.",
        1,
    )?;
    brain.ingest_document("reused-name", text, Public)?;
    let ask = || {
        let req = TurnRequest::query("Mark", Public);
        brain
            .prepare_turn(&req)
            .with_graph()
            .with_harmony_kept(HarmonyConfig::full(), 6, 6000)
            .deliver()
    };
    let initial = ask()?;
    assert!(initial
        .graph
        .as_ref()
        .unwrap()
        .neighborhood
        .documents
        .iter()
        .any(|d| d.source == "reused-name"));
    let linked = |m: &spectral::HarmonyMatch| {
        m.acr_witness.as_ref().is_some_and(|w| {
            w.kind == spectral::AcrBridgeKind::GraphDocument
                && w.seed_key.is_empty()
                && w.bridge_terms.iter().any(|term| term == "knowledge_graph")
        })
    };
    assert!(linked(
        initial.harmony.iter().find(|m| m.key == "actual").unwrap()
    ));
    assert!(!linked(
        initial
            .harmony
            .iter()
            .find(|m| m.key == "reused-name")
            .unwrap()
    ));
    save(&brain, "actual", "a", "Mark prepared a new schedule.", 2)?;
    let updated = ask()?;
    assert!(!updated.harmony.iter().any(linked));
    Ok(())
}

#[test]
fn a_disputed_partner_cannot_lift_the_other_half_of_a_pair() -> anyhow::Result<()> {
    use spectral::EvidenceSelection;
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    save(
        &brain,
        "anchor",
        "ep",
        "Ana: I adjusted the cobalt pressure regulator.",
        0,
    )?;
    save(
        &brain,
        "other",
        "ep",
        "User: I then tested the quartz switch.",
        1,
    )?;
    let ask = |session: &str| {
        let cfg = HarmonyConfig {
            selection: EvidenceSelection::UserMessages,
            enable_constellation: true,
            enable_ledger_veto: true,
            ..HarmonyConfig::lexical_only()
        };
        brain.harmony_search(
            None,
            "cobalt quartz",
            Public,
            &RecognitionContext::empty().with_session(session),
            &cfg,
            1,
            6000,
        )
    };
    let before = ask("live")?;
    assert_eq!(before.matches[0].key, "other");
    assert!(before.matches[0].constellation_score > 0.0);
    assert_eq!(
        before.matches[0]
            .constellation_witness
            .as_ref()
            .unwrap()
            .partner_key,
        "anchor"
    );
    let old = TurnRequest::query("cobalt", Public)
        .with_context(RecognitionContext::empty().with_session("past"));
    let receipt = brain.turn(&old)?.receipt;
    brain.record_turn_outcome(&receipt, &[("anchor", MemoryOutcome::Wrong)])?;
    assert_eq!(ask("live")?.matches[0].constellation_score, 0.0);
    assert_eq!(ask("past")?.matches, before.matches);
    Ok(())
}

#[test]
fn disputed_secondary_seed_cannot_boost_a_clean_bridge() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let brain = Brain::open(root.path())?;
    for (key, text) in [
        (
            "seed-a",
            "Ana: I scheduled the cobalt festival with Harriet.",
        ),
        ("seed-b", "Ana: I bought the cobalt ticket for Lucilla."),
        ("answer", "Ben: Harriet and Lucilla both asked for tea."),
        ("filler", "Mia: I prefer hiking through the mountains."),
    ] {
        save(&brain, key, key, text, 0)?;
    }
    let config = HarmonyConfig {
        enable_acr: true,
        enable_ledger_veto: true,
        acr_seeds: 2,
        ..HarmonyConfig::lexical_only()
    };
    let ask = |session: &str| {
        let req = TurnRequest::query("cobalt festival", Public)
            .with_context(RecognitionContext::empty().with_session(session));
        brain
            .prepare_turn(&req)
            .with_harmony_kept(config.clone(), 8, 6000)
            .deliver()
    };
    let original = ask("feedback")?;
    let witness = |turn: &spectral::EvidenceTurn| {
        turn.harmony
            .iter()
            .find(|m| m.key == "answer")
            .and_then(|m| m.acr_witness.clone())
            .unwrap()
    };
    let before = witness(&original);
    assert_eq!(before.bridge_terms.len(), 2, "{before:?}");
    let disputed = if before.seed_key == "seed-a" {
        "seed-b"
    } else {
        "seed-a"
    };
    brain.record_turn_outcome(&original.turn.receipt, &[(disputed, MemoryOutcome::Wrong)])?;
    let after = witness(&ask("check")?);
    assert_eq!(after.seed_key, before.seed_key);
    assert_eq!(after.bridge_terms.len(), 1, "{after:?}");
    assert!(after.score < before.score);
    Ok(())
}

#[test]
fn skipping_a_disputed_intermediate_question_cannot_transfer_credit() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    save(
        &brain,
        "first",
        "run",
        "Ana: When did the cobalt gateway open?",
        0,
    )?;
    save(
        &brain,
        "second",
        "run",
        "Chris: Was that the eastern gateway?",
        1,
    )?;
    save(
        &brain,
        "answer",
        "run",
        "Ben: We opened the cobalt gateway in May.",
        2,
    )?;
    let cfg = HarmonyConfig {
        enable_spectrogram: true,
        enable_ledger_veto: true,
        ..HarmonyConfig::lexical_only()
    };
    let ask = |session: &str| {
        let req = TurnRequest::query("cobalt gateway", Public)
            .with_context(RecognitionContext::empty().with_session(session));
        brain
            .prepare_turn(&req)
            .with_harmony_kept(cfg.clone(), 3, 6000)
            .deliver()
    };
    let before = ask("feedback")?;
    let transferred = |turn: &spectral::EvidenceTurn| {
        turn.harmony
            .iter()
            .find(|m| m.key == "answer")
            .unwrap()
            .matched_cognitive_dims
            .contains(&"qa_transfer")
    };
    assert!(transferred(&before));
    let witness = before
        .harmony
        .iter()
        .find(|m| m.key == "answer")
        .unwrap()
        .reply_witness
        .as_ref()
        .unwrap();
    assert_eq!(witness.question_key, "first");
    assert_eq!(witness.via_key.as_deref(), Some("second"));
    assert!(before
        .render_evidence_pack(&spectral::RenderOptions::default())
        .contains("through \"second\""));
    brain.record_turn_outcome(&before.turn.receipt, &[("second", MemoryOutcome::Wrong)])?;
    assert!(!transferred(&ask("check")?));
    Ok(())
}

#[test]
fn a_cross_session_reply_requires_an_undisputed_intermediate_record() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    save(
        &brain,
        "graph",
        "one",
        "Ana: We reserved the cobalt concert for Harriet Lucilla.",
        0,
    )?;
    save(
        &brain,
        "prompt",
        "two",
        "Ana: Where are Harriet Lucilla?",
        1,
    )?;
    save(
        &brain,
        "reply",
        "two",
        "Ben: They moved to Lisbon in May.",
        2,
    )?;
    for i in 0..5 {
        let key = format!("noise{i}");
        save(&brain, &key, &key, "Ben: The desk was brown.", i)?;
    }
    let cfg = HarmonyConfig {
        enable_acr: true,
        enable_ledger_veto: true,
        acr_weight: 1.25,
        acr_seeds: 1,
        ..HarmonyConfig::lexical_only()
    };
    let inspect = || {
        brain.harmony_search(
            None,
            "cobalt concert",
            Public,
            &RecognitionContext::empty().with_session("live"),
            &cfg,
            8,
            6000,
        )
    };
    let before = inspect()?;
    let reply = before
        .matches
        .iter()
        .find(|m| m.key == "reply")
        .expect("cross-session reply");
    let link = reply.acr_witness.as_ref().unwrap();
    assert_eq!(link.seed_key, "graph");
    assert_eq!(link.via_key.as_deref(), Some("prompt"));
    assert_eq!(link.kind, spectral::AcrBridgeKind::CrossSessionBridge);
    let req = TurnRequest::query("Harriet Lucilla", Public)
        .with_context(RecognitionContext::empty().with_session("review"));
    let review = brain
        .prepare_turn(&req)
        .with_harmony_kept(HarmonyConfig::lexical_only(), 8, 6000)
        .deliver()?;
    assert!(review.turn.receipt.delivered_key("prompt"));
    brain.record_turn_outcome(&review.turn.receipt, &[("prompt", MemoryOutcome::Wrong)])?;
    let after = inspect()?;
    assert!(!after
        .matches
        .iter()
        .any(|m| m.key == "reply" && m.acr_score > 0.0));
    Ok(())
}

#[test]
fn combined_turn_preserves_the_observed_fingerprint_and_each_source() -> anyhow::Result<()> {
    use spectral::{Verdict, Visibility::Private};
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    let alert = "The export of ledger 88213 failed after 4471ms writing 219 rows to archive-west";
    save(&brain, "alert", "live-log", alert, 0)?;
    save(&brain, "decision", "incident", "Ana: We decided against Postgres because Harriet Lucilla found that pooling starved background workers under load.", 1)?;
    save(
        &brain,
        "service",
        "incident",
        "Ben: We need a safer option for billing.",
        2,
    )?;
    save(
        &brain,
        "report",
        "investigation",
        "Ben: Harriet Lucilla measured severe latency in the worker queue.",
        3,
    )?;
    for i in 0..5 {
        let key = format!("noise{i}");
        save(&brain, &key, &key, "Ben: The desk was brown.", i)?;
    }
    let observed = brain.recognize_scoped(alert, Public)?;
    assert!(matches!(observed.verdict, Verdict::Recognized { .. }));
    let steps = [
        alert,
        "Orchids in the glasshouse require filtered afternoon sunlight and high humidity",
    ];
    let request = TurnRequest::query("Why did we decide against Postgres for billing?", Public)
        .with_context(RecognitionContext::empty().with_session("resuming"))
        .with_observations(&steps);
    let read = || {
        brain
            .prepare_turn(&request)
            .with_situated_harmony(None, HarmonyConfig::full(), 6, 6000)
            .with_graph()
            .with_ledger_outcomes()
            .deliver()
    };
    let initial = read()?;
    let decision = initial
        .harmony
        .iter()
        .find(|m| m.key == "decision")
        .unwrap();
    assert!(decision.spectrogram_score > 0.0 && decision.constellation_score > 0.0);
    assert_eq!(
        decision.constellation_witness.as_ref().unwrap().partner_key,
        "service"
    );
    let report = initial.harmony.iter().find(|m| m.key == "report").unwrap();
    assert!(report.acr_score > 0.0);
    assert_eq!(report.acr_witness.as_ref().unwrap().seed_key, "decision");

    // A private twin must neither dilute the known signal nor make the
    // second observation familiar. A conflicting hint must stay out of ranking.
    brain.remember("hidden", steps[1], Private)?;
    brain.remember("twin", alert, Private)?;
    brain.remember(
        "hint",
        "Ana: Harriet Lucilla approved Postgres for billing.",
        Private,
    )?;
    let after = read()?;
    assert_eq!(initial.harmony, after.harmony);
    for evidence in [initial, after] {
        assert_eq!(evidence.turn.recognition.len(), 2);
        assert_eq!(evidence.turn.recognition[1].verdict, Verdict::Novel);
        assert_eq!(
            serde_json::to_value(&evidence.turn.recognition[0])?,
            serde_json::to_value(&observed)?
        );
        assert!(evidence.graph.is_some());
        for m in &evidence.harmony {
            assert!(evidence.turn.receipt.delivered_key(&m.key));
        }
    }
    Ok(())
}

#[test]
fn tool_argument_profile_cites_the_user_and_keeps_clarification_out_of_the_receipt(
) -> anyhow::Result<()> {
    let config = HarmonyConfig::user_tool_arguments();
    assert_eq!(
        config,
        HarmonyConfig {
            exchange_share: 1.0,
            prefer_tool_followups: true,
            prefer_exchange_bm25: true,
            align_exchange_fusion: true,
            vector_debias_components: 1,
            ..HarmonyConfig::user_clarifications()
        }
    );
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    save(
        &brain,
        "start",
        "weather",
        "User: Give me the 10-day weather forecast.",
        1,
    )?;
    save(
        &brain,
        "ask",
        "weather",
        "Assistant: Please provide latitude and longitude?",
        2,
    )?;
    save(
        &brain,
        "place",
        "weather",
        "User: My latitude is 34.0522 and longitude is -118.2437.",
        3,
    )?;
    let cue = spectral::OperationCue::new("Daily Forecast", &["latitude", "longitude"]).unwrap();
    let req = TurnRequest::query("10-day weather forecast", Public).with_context(
        RecognitionContext::empty()
            .with_session("next")
            .with_operation(cue),
    );
    let evidence = brain
        .prepare_turn(&req)
        .with_harmony_kept(config, 6, 6000)
        .deliver()?;
    let place = evidence
        .harmony
        .iter()
        .find(|hit| hit.key == "place")
        .unwrap();
    let clarification = place
        .exchange_witness
        .as_ref()
        .unwrap()
        .clarification
        .as_ref()
        .unwrap();
    assert_eq!(clarification.question_key, "start");
    assert_eq!(clarification.clarification_key, "ask");
    assert!(evidence.turn.receipt.delivered_key("place"));
    assert!(!evidence.turn.receipt.delivered_key("ask"));
    assert!(evidence.turn.recognition.is_empty());
    assert!(brain
        .record_turn_outcome(&evidence.turn.receipt, &[("ask", MemoryOutcome::Used)])
        .is_err());
    Ok(())
}
