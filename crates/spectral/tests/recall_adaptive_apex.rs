//! End-to-end integration tests for Track B (unified recall features) and
//! Track C (durable ledger-backed adaptive outcome loop & canonical evidence pack).

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};

use chrono::{DateTime, Duration, Utc};
use rusqlite::Connection;
use spectral::{
    Brain, Embedder, HitConflictKind, MemoryOutcome, RecognitionConflict, RecognitionContext,
    RememberOpts, RenderOptions, TurnBudget, TurnPolicyVersion, TurnRequest,
    Visibility::{Private, Public},
};
use tempfile::TempDir;

struct CountingEmbedder {
    calls: AtomicUsize,
    seen: Mutex<Vec<String>>,
}

impl CountingEmbedder {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            seen: Mutex::new(Vec::new()),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn seen_texts(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

impl Embedder for CountingEmbedder {
    fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f32>>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut seen = self.seen.lock().unwrap();
        let mut out = Vec::with_capacity(texts.len());
        for &t in texts {
            seen.push(t.to_owned());
            out.push(Self::vec_for(t));
        }
        Ok(out)
    }

    fn embed_query(&self, query: &str) -> anyhow::Result<Vec<f32>> {
        Ok(Self::vec_for(query))
    }
}

impl CountingEmbedder {
    fn vec_for(t: &str) -> Vec<f32> {
        let lower = t.to_lowercase();
        vec![
            if lower.contains("ferry") || lower.contains("harbor") || lower.contains("boat") {
                1.0
            } else {
                0.1
            },
            if lower.contains("coffee") || lower.contains("espresso") {
                1.0
            } else {
                0.1
            },
            if lower.contains("secret") || lower.contains("vault") {
                1.0
            } else {
                0.1
            },
            0.2,
        ]
    }
}

#[test]
fn turn_budget_and_isolate_notes_handle_long_notes_and_mixed_corpora() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let start: DateTime<Utc> = "2026-04-01T10:00:00Z".parse()?;

    // Two long notes (>3,500 bytes each) exceed the 6,000-byte conversation preset together.
    let pad = "architecture details about connection pooling and retry backoff ".repeat(60);
    let note_a = format!("Postgres primary pool note: {pad}");
    let note_b = format!("Postgres replica pool note: {pad}");
    assert!(note_a.len() > 3_500 && note_b.len() > 3_500);

    brain.remember_with(
        "note-a",
        &note_a,
        RememberOpts {
            visibility: Public,
            created_at: Some(start),
            ..Default::default()
        },
    )?;
    brain.remember_with(
        "note-b",
        &note_b,
        RememberOpts {
            visibility: Public,
            created_at: Some(start + Duration::minutes(1)),
            ..Default::default()
        },
    )?;

    let ctx = RecognitionContext::empty().with_now(start + Duration::hours(1));
    let mut req = TurnRequest::query("postgres pool", Public).with_context(ctx.clone());
    req.policy = TurnPolicyVersion::ConversationsV2;

    // Default conversation budget (6,000 bytes) fits only one long note.
    let default_turn = brain.turn(&req)?;
    assert_eq!(default_turn.hits.len(), 1);

    // Explicit note budget (uncapped bytes) delivers both long notes.
    let notes_turn = brain.turn_with_budget(&req, TurnBudget::notes())?;
    assert_eq!(notes_turn.hits.len(), 2);

    // Mixed corpus: two unrelated unlabeled notes saved in the same episode
    // alongside a labeled two-turn conversation.
    let dir2 = TempDir::new()?;
    let brain2 = Brain::open(dir2.path())?;
    brain2.remember_with(
        "unlabeled-match",
        "Quartz migration checklist requires draining the queue first.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("auto-notes".into()),
            created_at: Some(start),
            ..Default::default()
        },
    )?;
    brain2.remember_with(
        "unlabeled-unrelated",
        "Yoga workshop booked for Friday evening.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("auto-notes".into()),
            created_at: Some(start + Duration::minutes(1)),
            ..Default::default()
        },
    )?;
    brain2.remember_with(
        "chat-q",
        "Ana: Did we finish the quartz migration checklist?",
        RememberOpts {
            visibility: Public,
            episode_id: Some("chat-1".into()),
            created_at: Some(start + Duration::minutes(10)),
            ..Default::default()
        },
    )?;
    brain2.remember_with(
        "chat-a",
        "Ben: Yes, completely done.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("chat-1".into()),
            created_at: Some(start + Duration::minutes(11)),
            ..Default::default()
        },
    )?;

    let mut req2 = TurnRequest::query("quartz migration checklist", Public).with_context(ctx);
    req2.policy = TurnPolicyVersion::ConversationsV2;

    // Without isolate_notes, the unrelated note borrows neighbor score from unlabeled-match.
    let unisolated = brain2.prepare_turn(&req2).deliver()?;
    let keys_unisolated: Vec<&str> = unisolated
        .turn
        .hits
        .iter()
        .map(|h| h.key.as_str())
        .collect();
    assert!(keys_unisolated.contains(&"unlabeled-unrelated"));
    assert!(keys_unisolated.contains(&"chat-a"));

    // With isolate_notes, the unrelated unlabeled note gets zero bleed while
    // the labeled chat keeps its short reply neighbor ("chat-a").
    let isolated = brain2
        .prepare_turn(&req2)
        .with_isolate_notes(true)
        .deliver()?;
    let keys_isolated: Vec<&str> = isolated.turn.hits.iter().map(|h| h.key.as_str()).collect();
    assert!(keys_isolated.contains(&"unlabeled-match"));
    assert!(!keys_isolated.contains(&"unlabeled-unrelated"));
    assert!(keys_isolated.contains(&"chat-q"));
    assert!(keys_isolated.contains(&"chat-a"));
    Ok(())
}

#[test]
fn persistent_vector_cache_survives_restart_respects_visibility_edits_and_forget(
) -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let start: DateTime<Utc> = "2026-05-01T09:00:00Z".parse()?;
    let ctx = RecognitionContext::empty().with_now(start + Duration::hours(1));

    let first_scores;
    {
        let brain = Brain::open(dir.path())?;
        brain.remember_with(
            "pub1",
            "Ana: The morning ferry departs from pier four.",
            RememberOpts {
                visibility: Public,
                episode_id: Some("ep1".into()),
                created_at: Some(start),
                ..Default::default()
            },
        )?;
        brain.remember_with(
            "pub2",
            "Ben: Best espresso roaster near the market.",
            RememberOpts {
                visibility: Public,
                episode_id: Some("ep1".into()),
                created_at: Some(start + Duration::minutes(1)),
                ..Default::default()
            },
        )?;
        brain.remember_with(
            "priv1",
            "Ana: Secret vault combination is stored offline.",
            RememberOpts {
                visibility: Private,
                episode_id: Some("ep-priv".into()),
                created_at: Some(start + Duration::minutes(2)),
                ..Default::default()
            },
        )?;

        let emb = Arc::new(CountingEmbedder::new());
        let index = brain.conversation_index_cached(Public, &ctx, "demo-v1", emb.clone())?;
        assert_eq!(emb.call_count(), 1);
        let seen = emb.seen_texts();
        assert_eq!(seen.len(), 2);
        assert!(
            !seen.iter().any(|t| t.contains("vault")),
            "private memory must never be passed to embedder for a Public index"
        );
        first_scores = index.search("boat harbor", 10, 10_000)?;
        assert_eq!(first_scores[0].key, "pub1");
    }

    // Reopen the brain fresh: cached vectors must satisfy the index with ZERO embedder calls.
    {
        let brain = Brain::open(dir.path())?;
        let emb = Arc::new(CountingEmbedder::new());
        let mut index = brain.conversation_index_cached(Public, &ctx, "demo-v1", emb.clone())?;
        assert_eq!(
            emb.call_count(),
            0,
            "reopen must load unchanged vectors from memory_vectors without re-embedding"
        );
        let reopened_scores = index.search("boat harbor", 10, 10_000)?;
        assert_eq!(reopened_scores, first_scores);

        // Editing one message invalidates only that message and re-embeds only 1 text.
        brain.remember_with(
            "pub2",
            "Ben: Best espresso and cappuccino roaster near the harbor market.",
            RememberOpts {
                visibility: Public,
                episode_id: Some("ep1".into()),
                created_at: Some(start + Duration::minutes(1)),
                ..Default::default()
            },
        )?;
        brain.refresh_conversation_index(&mut index, &ctx)?;
        assert_eq!(emb.call_count(), 1);
        assert_eq!(emb.seen_texts().len(), 1);
        assert!(emb.seen_texts()[0].contains("cappuccino"));

        // A different model_id caches independently without colliding.
        let emb_v2 = Arc::new(CountingEmbedder::new());
        let _idx_v2 = brain.conversation_index_cached(Public, &ctx, "demo-v2", emb_v2.clone())?;
        assert_eq!(emb_v2.call_count(), 1);
        assert_eq!(emb_v2.seen_texts().len(), 2);

        // Read-only open reads cached vectors with zero embedder calls and no writes.
        let ro_brain = Brain::builder()
            .data_dir(dir.path())
            .ontology_path(dir.path().join("ontology.toml"))
            .read_only(true)
            .build()?;
        let emb_ro = Arc::new(CountingEmbedder::new());
        let ro_idx = ro_brain.conversation_index_cached(Public, &ctx, "demo-v1", emb_ro.clone())?;
        assert_eq!(emb_ro.call_count(), 0);
        assert!(!ro_idx.search("boat harbor", 5, 10_000)?.is_empty());
        drop(ro_brain);

        // Forget must purge cached vectors across all model_ids.
        brain.forget("pub1")?;
    }

    let raw = Connection::open(dir.path().join("memory.db"))?;
    let remaining_for_pub1: i64 = raw.query_row(
        "SELECT COUNT(*) FROM memory_vectors mv
         LEFT JOIN memories m ON m.id = mv.memory_id
         WHERE m.key IS NULL OR m.key = 'pub1'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(remaining_for_pub1, 0);
    let remaining_total: i64 =
        raw.query_row("SELECT COUNT(*) FROM memory_vectors", [], |r| r.get(0))?;
    // pub2 still has entries for demo-v1 and demo-v2.
    assert_eq!(remaining_total, 2);
    Ok(())
}

#[test]
fn event_date_cue_retrieves_forward_plans_and_relative_dates() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;

    let jan: DateTime<Utc> = "2024-01-10T10:00:00Z".parse()?;
    let feb: DateTime<Utc> = "2024-02-12T10:00:00Z".parse()?;
    let mar10: DateTime<Utc> = "2025-03-10T10:00:00Z".parse()?;
    let mar12: DateTime<Utc> = "2025-03-12T10:00:00Z".parse()?;

    // Forward-planned event saved in January mentioning "this coming February".
    brain.remember_with(
        "plan-jan",
        "User: Let's pick Lisbon for the summit this coming February.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("ep-jan".into()),
            created_at: Some(jan),
            ..Default::default()
        },
    )?;
    brain.remember_with(
        "chatter-feb",
        "User: Which city should host the summit? We should finalize the city soon.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("ep-feb".into()),
            created_at: Some(feb),
            ..Default::default()
        },
    )?;

    // Relative-date mention: saved March 10, saying "Yesterday" -> March 9, 2025.
    brain.remember_with(
        "rel-mar10",
        "Ana: Yesterday I booked the ferry tickets to Porto.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("ep-mar1".into()),
            created_at: Some(mar10),
            ..Default::default()
        },
    )?;
    brain.remember_with(
        "rel-mar12",
        "Ana: I reviewed ferry tickets and boarding gates.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("ep-mar2".into()),
            created_at: Some(mar12),
            ..Default::default()
        },
    )?;

    let ctx = RecognitionContext::empty().with_now("2025-04-01T00:00:00Z".parse()?);

    // Observation-time date cue alone favors chatter-feb (saved in February)
    // and gives zero date credit to plan-jan (saved in January).
    let mut obs_idx = brain.conversation_index(Public, &ctx)?;
    obs_idx.set_date_cue(true);
    let obs_res = obs_idx.search(
        "Which city will host the summit this coming February?",
        5,
        6_000,
    )?;
    assert_eq!(obs_res[0].key, "chatter-feb");
    assert!(obs_res[0].date > 0.0);
    assert_eq!(
        obs_res.iter().find(|m| m.key == "plan-jan").unwrap().date,
        0.0
    );

    // Event-date cue favors plan-jan because its text mentions February,
    // and gives zero date credit to chatter-feb.
    let mut ev_idx = brain.conversation_index(Public, &ctx)?;
    ev_idx.set_event_date_cue(true);
    let ev_res = ev_idx.search(
        "Which city will host the summit this coming February?",
        5,
        6_000,
    )?;
    assert_eq!(ev_res[0].key, "plan-jan");
    assert!(ev_res[0].date > 0.0);
    assert_eq!(
        ev_res.iter().find(|m| m.key == "chatter-feb").unwrap().date,
        0.0
    );

    // Relative date "Yesterday" on March 10 resolves to 9 March 2025.
    let rel_res = ev_idx.search("What ferry tickets did Ana book on 9 March 2025?", 5, 6_000)?;
    assert_eq!(rel_res[0].key, "rel-mar10");
    assert!(rel_res[0].date > 0.0);
    Ok(())
}

#[test]
fn conflict_check_surfaces_supersessions_and_reversals_without_suppressing_hits(
) -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;

    brain.remember_with(
        "ed-old",
        "User: My editor is Vim for daily coding.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("ep1".into()),
            created_at: Some("2026-01-01T09:00:00Z".parse()?),
            ..Default::default()
        },
    )?;
    brain.remember_with(
        "ed-new",
        "User: My editor is Helix for daily coding.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("ep2".into()),
            created_at: Some("2026-02-01T09:00:00Z".parse()?),
            ..Default::default()
        },
    )?;
    brain.remember_with(
        "tls-on",
        "User: We enabled strict TLS validation for checkout.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("ep3".into()),
            created_at: Some("2026-01-15T09:00:00Z".parse()?),
            ..Default::default()
        },
    )?;
    brain.remember_with(
        "tls-off",
        "User: We disabled strict TLS validation for checkout.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("ep4".into()),
            created_at: Some("2026-02-15T09:00:00Z".parse()?),
            ..Default::default()
        },
    )?;

    let ctx = RecognitionContext::empty().with_now("2026-03-01T00:00:00Z".parse()?);
    let mut req =
        TurnRequest::query("editor strict TLS validation checkout", Public).with_context(ctx);
    req.policy = TurnPolicyVersion::ConversationsV2;

    let evidence = brain.prepare_turn(&req).with_conflict_check().deliver()?;
    // Non-destructive: all four hits remain delivered.
    assert_eq!(evidence.turn.hits.len(), 4);
    assert!(evidence.hit_conflicts.iter().any(|c| {
        c.older_key == "ed-old"
            && c.newer_key == "ed-new"
            && c.kind
                == HitConflictKind::Superseded {
                    topic: "editor".into(),
                }
    }));
    assert!(evidence.hit_conflicts.iter().any(|c| {
        c.older_key == "tls-on"
            && c.newer_key == "tls-off"
            && c.kind == HitConflictKind::Reversed(RecognitionConflict::Polarity)
    }));
    Ok(())
}

#[test]
fn ledger_outcomes_rerank_demote_wrong_lift_used_and_respect_scope_and_edits() -> anyhow::Result<()>
{
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;

    // Two notes with identical lexical match strength on "cobalt gateway recovery".
    brain.remember_with(
        "doc-a",
        "Cobalt gateway recovery runbook alpha procedure checklist",
        RememberOpts {
            visibility: Public,
            episode_id: Some("ep-doc-a".into()),
            ..Default::default()
        },
    )?;
    brain.remember_with(
        "doc-b",
        "Cobalt gateway recovery runbook beta procedure checklist",
        RememberOpts {
            visibility: Public,
            episode_id: Some("ep-doc-b".into()),
            ..Default::default()
        },
    )?;

    // Baseline order with ConversationsV2.
    let mut base_req = TurnRequest::query("cobalt gateway recovery runbook", Public)
        .with_context(RecognitionContext::empty().with_session("s-base"));
    base_req.policy = TurnPolicyVersion::ConversationsV2;
    let base = brain.prepare_turn(&base_req).deliver()?;
    assert_eq!(base.turn.hits.len(), 2);
    let first_key = base.turn.hits[0].key.clone();
    let second_key = base.turn.hits[1].key.clone();

    // Commit outcomes in two prior sessions: first_key is Wrong, second_key is Used.
    for sid in ["s1", "s2"] {
        let mut r = TurnRequest::query("cobalt gateway recovery runbook", Public)
            .with_context(RecognitionContext::empty().with_session(sid));
        r.policy = TurnPolicyVersion::ConversationsV2;
        let t = brain.turn(&r)?;
        brain.record_turn_outcome(
            &t.receipt,
            &[
                (first_key.as_str(), MemoryOutcome::Wrong),
                (second_key.as_str(), MemoryOutcome::Used),
            ],
        )?;
    }

    // Uncommitted exposure (s3) and voided turn (s4) must not affect ledger summaries.
    {
        let mut r3 = TurnRequest::query("cobalt gateway recovery runbook", Public)
            .with_context(RecognitionContext::empty().with_session("s3"));
        r3.policy = TurnPolicyVersion::ConversationsV2;
        let _uncommitted = brain.turn(&r3)?;

        let mut r4 = TurnRequest::query("cobalt gateway recovery runbook", Public)
            .with_context(RecognitionContext::empty().with_session("s4"));
        r4.policy = TurnPolicyVersion::ConversationsV2;
        let to_void = brain.turn(&r4)?;
        assert!(brain.void_turn(&to_void.receipt)?);
    }

    // Default turn WITHOUT with_ledger_outcomes preserves exact baseline order.
    let mut plain_req = TurnRequest::query("cobalt gateway recovery runbook", Public)
        .with_context(RecognitionContext::empty().with_session("s5"));
    plain_req.policy = TurnPolicyVersion::ConversationsV2;
    let plain = brain.prepare_turn(&plain_req).deliver()?;
    assert_eq!(plain.turn.hits[0].key, first_key);
    assert!(plain.outcome_adjustments.is_empty());

    // Opt-in adaptive turn WITH with_ledger_outcomes lifts second_key above first_key
    // while keeping first_key delivered and flagged disputed.
    let conv_idx = brain.conversation_index(Public, &RecognitionContext::empty())?;
    let adaptive = brain
        .prepare_turn(&plain_req)
        .with_conversations(&conv_idx, 10, 6_000)
        .with_ledger_outcomes()
        .deliver()?;
    assert_eq!(adaptive.turn.hits.len(), 2);
    assert_eq!(adaptive.turn.hits[0].key, second_key);
    assert_eq!(adaptive.turn.hits[1].key, first_key);
    assert_eq!(adaptive.conversation[0].key, second_key);
    assert_eq!(adaptive.conversation[1].key, first_key);

    let bad_adj = adaptive
        .outcome_adjustments
        .iter()
        .find(|a| a.key == first_key)
        .expect("demoted hit recorded in adjustments");
    assert!(bad_adj.flagged_dispute);
    assert_eq!(bad_adj.wrong_sessions, 2);
    assert!((bad_adj.multiplier - 0.35).abs() < 1e-9);

    let good_adj = adaptive
        .outcome_adjustments
        .iter()
        .find(|a| a.key == second_key)
        .expect("lifted hit recorded in adjustments");
    assert!(!good_adj.flagged_dispute);
    assert_eq!(good_adj.used_sessions, 2);
    assert!(good_adj.multiplier > 1.3);

    // Also works on default cascade policy (not only conversation turns).
    let cascade_req = TurnRequest::query("cobalt gateway recovery runbook", Public)
        .with_context(RecognitionContext::empty().with_session("s6"));
    let cascade_adaptive = brain
        .prepare_turn(&cascade_req)
        .with_ledger_outcomes()
        .deliver()?;
    assert_eq!(cascade_adaptive.turn.hits[0].key, second_key);

    // Editing first_key clears its stale Wrong penalty (version binding).
    brain.remember_with(
        &first_key,
        "Cobalt gateway recovery runbook revised verified procedure checklist",
        RememberOpts {
            visibility: Public,
            episode_id: Some("ep-doc-a".into()),
            ..Default::default()
        },
    )?;
    let after_edit = brain.ledger_outcomes_for_keys(
        &[first_key.as_str(), second_key.as_str()],
        Public,
        &RecognitionContext::empty().with_session("s7"),
    )?;
    assert!(!after_edit.contains_key(&first_key));
    assert_eq!(after_edit[&second_key].used_sessions, 2);

    // Visibility isolation: a Private Wrong report on second_key must NOT
    // leak into a Public ledger summary or Public turn.
    let priv_req = TurnRequest::query("cobalt gateway recovery runbook", Private)
        .with_context(RecognitionContext::empty().with_session("s-priv"));
    let priv_turn = brain.turn(&priv_req)?;
    brain.record_turn_outcome(
        &priv_turn.receipt,
        &[(second_key.as_str(), MemoryOutcome::Wrong)],
    )?;
    let pub_summary = brain.ledger_outcomes_for_keys(
        &[second_key.as_str()],
        Public,
        &RecognitionContext::empty().with_session("s8"),
    )?;
    assert_eq!(pub_summary[&second_key].wrong_sessions, 0);
    assert_eq!(pub_summary[&second_key].used_sessions, 2);
    let priv_summary = brain.ledger_outcomes_for_keys(
        &[second_key.as_str()],
        Private,
        &RecognitionContext::empty().with_session("s8"),
    )?;
    assert_eq!(priv_summary[&second_key].wrong_sessions, 1);
    Ok(())
}

#[test]
fn render_evidence_pack_delineates_delivered_conflicts_outcomes_episodes_and_graph(
) -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    std::fs::write(
        dir.path().join("ontology.toml"),
        "version = 1\n\n[[entity]]\ntype = \"system\"\ncanonical = \"checkout\"\naliases = [\"Checkout\"]\nvisibility = \"public\"\n\n[[entity]]\ntype = \"system\"\ncanonical = \"strict-tls\"\naliases = [\"StrictTLS\"]\nvisibility = \"public\"\n\n[[predicate]]\nname = \"requires\"\ndomain = [\"system\"]\nrange = [\"system\"]\n",
    )?;
    let brain = Brain::open(dir.path())?;
    let base: DateTime<Utc> = "2026-01-01T08:00:00Z".parse()?;

    // Graph fact.
    brain.assert("Checkout", "requires", "StrictTLS", 0.95, Public)?;

    // Conflicting memories + an outcome-vetoed one.
    brain.remember_with(
        "tls-v1",
        "User: We enabled strict TLS validation for checkout.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("ep-tls-1".into()),
            created_at: Some(base),
            ..Default::default()
        },
    )?;
    brain.remember_with(
        "tls-v2",
        "User: We disabled strict TLS validation for checkout.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("ep-tls-2".into()),
            created_at: Some(base + Duration::days(10)),
            ..Default::default()
        },
    )?;

    // Two historical operational episodes matching a structural template.
    for (ep, host) in [("run-1", "prod-1"), ("run-2", "prod-2")] {
        let ep_start =
            base + Duration::days(20) + Duration::hours(if ep == "run-1" { 0 } else { 4 });
        for (i, text) in [
            format!("TLS alert on {host}"),
            format!("Check cert rotation on {host}"),
            format!("Reloaded ingress on {host}"),
        ]
        .iter()
        .enumerate()
        {
            brain.remember_with(
                &format!("{ep}-{i}"),
                text,
                RememberOpts {
                    visibility: Public,
                    episode_id: Some(ep.into()),
                    session_id: Some(ep.into()),
                    created_at: Some(ep_start + Duration::minutes(i as i64)),
                    ..Default::default()
                },
            )?;
        }
    }

    // Prior session marked tls-v1 Wrong in a matching template situation.
    let prior_obs = ["TLS alert on prod-3", "Check cert rotation on prod-3"];
    let mut prior_req = TurnRequest::query("strict TLS validation checkout", Public)
        .with_observations(&prior_obs)
        .with_context(RecognitionContext::empty().with_session("s-prior"));
    prior_req.policy = TurnPolicyVersion::ConversationsV2;
    let prior_turn = brain.turn_in_situation(&prior_req)?;
    brain.record_turn_outcome(
        &prior_turn.receipt,
        &[
            ("tls-v1", MemoryOutcome::Wrong),
            ("tls-v2", MemoryOutcome::Used),
        ],
    )?;

    // Current turn with new host index prod-9 combining all channels.
    let live_obs = ["TLS alert on prod-9", "Check cert rotation on prod-9"];
    let mut live_req = TurnRequest::query("Checkout strict TLS validation", Public)
        .with_observations(&live_obs)
        .with_context(RecognitionContext::empty().with_session("s-live"));
    live_req.policy = TurnPolicyVersion::ConversationsV2;

    let evidence = brain
        .prepare_turn(&live_req)
        .with_pattern_history()
        .with_ledger_outcomes()
        .with_conflict_check()
        .with_graph()
        .deliver()?;

    let pack = evidence.render_evidence_pack(&RenderOptions::published());

    assert!(pack.contains("[Delivered Sources (receipt-attributable)]"));
    assert!(pack.contains("[DISPUTED: prior Wrong/Contested outcome]"));
    assert!(pack.contains("[Contradictions & Supersessions]"));
    assert!(pack.contains("Polarity reversal between `tls-v1` and `tls-v2`"));
    assert!(pack.contains("[Prior Source Outcomes]"));
    assert!(pack.contains("[pattern]"));
    assert!(pack.contains("[ledger]"));
    assert!(pack.contains("[Episode Precedents (inspect-only, non-receipt)]"));
    assert!(pack.contains("[template]"));
    assert!(pack.contains("diffs:"));
    assert!(pack.contains("[Graph Facts (inspect-only, non-receipt)]"));
    assert!(pack.contains("requires"));
    Ok(())
}
