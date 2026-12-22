//! Integration tests for the unified Spectral Harmony Engine:
//! Spectrography v2 (asymmetric cognitive resonance + symmetric structural
//! analogies), Temporal-Landmark Constellation Fingerprinting v2, Resonance-
//! Gated ACR bridging, Ambient Context, and Outcome Ledger vetoes.

use chrono::{DateTime, Duration, Utc};
use spectral::{
    Brain, HarmonyConfig, HarmonyLayer, MemoryOutcome, RecognitionContext, RememberOpts,
    RenderOptions, TurnRequest,
    Visibility::{Private, Public},
};
use tempfile::TempDir;

#[test]
fn packing_preserves_attribution_under_tight_and_unlimited_budgets() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let base: DateTime<Utc> = "2026-01-01T10:00:00Z".parse()?;
    for i in 0..18 {
        brain.remember_with(
            &format!("note-{i}"),
            &format!("Ana: I packed picnic supplies for trip {i} in Montréal."),
            RememberOpts {
                visibility: if i == 17 { Private } else { Public },
                wing: Some(if i % 2 == 0 { "travel" } else { "home" }.into()),
                episode_id: Some(format!("trip-{}", i / 4)),
                created_at: Some(base + Duration::minutes(i)),
                ..Default::default()
            },
        )?;
    }
    let ctx = RecognitionContext::empty()
        .with_now(base + Duration::days(1))
        .with_focus_wing("travel");
    let idx = brain.conversation_index(Public, &ctx)?;
    let q = "How many picnic trips did Ana pack supplies for?";
    let lexical = idx.lexical_pool(q, usize::MAX)?;
    assert_eq!(lexical.len(), 17);
    for (limit, budget) in [(6, 180), (40, 700), (usize::MAX, usize::MAX)] {
        let run = |index| {
            brain.harmony_search(
                index,
                q,
                Public,
                &ctx,
                &HarmonyConfig::full(),
                limit,
                budget,
            )
        };
        let result = run(Some(&idx))?;
        assert_eq!(result.matches, run(None)?.matches);
        assert_eq!(result.hits.len(), result.matches.len());
        assert!(!result.hits.is_empty() && result.hits.len() <= limit);
        assert!(result.matches.iter().any(|m| m.ambient_score > 0.0));
        let mut cost = 0;
        for (i, (hit, m)) in result.hits.iter().zip(&result.matches).enumerate() {
            assert_ne!(hit.key, "note-17");
            assert_eq!(hit.key, m.key);
            assert_eq!(m.final_rank, i);
            let original = &lexical[m.lexical_rank.unwrap()];
            assert_eq!(original.key, hit.key);
            assert_eq!(original.score(), m.lexical_score);
            cost += idx.byte_cost(&hit.key).unwrap();
        }
        assert!(cost <= budget);
        if limit == usize::MAX {
            assert_eq!(result.hits.len(), lexical.len());
            assert_eq!(result.telemetry.rescued_count, 0);
        }
    }
    Ok(())
}

#[test]
fn spectrogram_v2_promotes_declarative_causal_decision_over_chatter() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let base: DateTime<Utc> = "2026-01-01T10:00:00Z".parse()?;

    // Several generic mentions of Postgres (high lexical match on "Postgres" / "billing")
    for i in 0..4 {
        brain.remember_with(
            &format!("chatter-{i}"),
            &format!("Ben: Postgres billing cluster mention number {i} on the status dashboard."),
            RememberOpts {
                visibility: Public,
                episode_id: Some(format!("ep-chat-{i}")),
                created_at: Some(base + Duration::hours(i)),
                ..Default::default()
            },
        )?;
    }
    // The actual causal decision turn (slightly longer, shares fewer repeated tokens,
    // but has Decision + negative polarity + high causal_depth!).
    brain.remember_with(
        "real-decision",
        "Ana: We decided against Postgres for billing because connection pooling starved background workers under load.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("ep-dec".into()),
            created_at: Some(base + Duration::hours(10)),
            ..Default::default()
        },
    )?;

    let ctx = RecognitionContext::empty().with_now(base + Duration::days(1));
    let idx = brain.conversation_index(Public, &ctx)?;
    let q = "Why did we decide not to use Postgres for billing?";

    let spec = brain.harmony_search(
        Some(&idx),
        q,
        Public,
        &ctx,
        &HarmonyConfig::spectrogram_only(),
        2,
        6_000,
    )?;
    assert!(spec.telemetry.spectral_target_active);
    assert_eq!(spec.hits[0].key, "real-decision");
    assert!(spec.matches[0].spectrogram_score > 0.35);
    assert!(spec.matches[0]
        .matched_cognitive_dims
        .contains(&"causal_depth"));
    Ok(())
}

#[test]
fn constellation_v2_bridges_split_evidence_beyond_nearby_window() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let base: DateTime<Utc> = "2026-02-01T10:00:00Z".parse()?;

    // Episode 1: Turn 0 mentions "Mochi" (golden retriever), Turns 1..5 are unrelated
    // filler (pushing Turn 6 well past ±2 nearby!), Turn 6 mentions "Tamalpais" hiking.
    let turns = [
        ("ep1-0", "Ana: I finally adopted a golden retriever named Mochi!"),
        ("ep1-1", "Ben: Congratulations, puppies bring so much joy."),
        ("ep1-2", "Ana: We spent Sunday organizing the garage shelves."),
        ("ep1-3", "Ben: I still need to paint my kitchen cabinets."),
        ("ep1-4", "Ana: Did you finish reading that novel about astronomy?"),
        ("ep1-5", "Ben: Almost, two chapters left before Friday."),
        (
            "ep1-6",
            "Ana: Yesterday we went hiking at Mount Tamalpais all afternoon and he loved the trail.",
        ),
    ];
    for (i, (key, text)) in turns.iter().enumerate() {
        brain.remember_with(
            key,
            text,
            RememberOpts {
                visibility: Public,
                episode_id: Some("ep1".into()),
                created_at: Some(base + Duration::minutes(i as i64)),
                ..Default::default()
            },
        )?;
    }

    // Distractor episodes mentioning hiking or dogs generically.
    for i in 0..5 {
        brain.remember_with(
            &format!("dist-{i}"),
            &format!("Ben: Hiking trails in the hills near town {i} are steep."),
            RememberOpts {
                visibility: Public,
                episode_id: Some(format!("ep-d-{i}")),
                created_at: Some(base + Duration::days(i + 1)),
                ..Default::default()
            },
        )?;
    }

    let ctx = RecognitionContext::empty().with_now(base + Duration::days(20));
    let idx = brain.conversation_index(Public, &ctx)?;
    let q = "Where did Ana take Mochi hiking?";

    let const_hits = idx.constellation_probe(q, 12, 10)?;
    assert!(
        const_hits.iter().any(|c| c.key == "ep1-6" && c.partner_key == "ep1-0" && c.turn_gap == 6),
        "constellation must pair ep1-0 (mochi) and ep1-6 (hiking) across 6-turn gap: {const_hits:?}"
    );

    let lex_only = brain.harmony_search(
        Some(&idx),
        q,
        Public,
        &ctx,
        &HarmonyConfig::lexical_only(),
        10,
        6_000,
    )?;
    let res = brain.harmony_search(
        Some(&idx),
        q,
        Public,
        &ctx,
        &HarmonyConfig::constellation_only(),
        6,
        6_000,
    )?;
    let lex_rank_6 = lex_only
        .hits
        .iter()
        .position(|h| h.key == "ep1-6")
        .expect("ep1-6 in lexical pool");
    let const_rank_6 = res
        .hits
        .iter()
        .position(|h| h.key == "ep1-6")
        .expect("ep1-6 promoted into top-6 by constellation");
    assert!(
        const_rank_6 <= lex_rank_6,
        "constellation must promote or preserve split-evidence turn ep1-6 ({const_rank_6} vs {lex_rank_6})"
    );
    assert!(
        res.matches[const_rank_6].constellation_score > 0.0
            && res.matches[const_rank_6].fused_score > res.matches[const_rank_6].lexical_score,
        "ep1-6 must receive positive constellation boost"
    );
    Ok(())
}

#[test]
fn acr_v2_hops_across_sessions_via_rare_bridge_and_respects_visibility_and_veto(
) -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let base: DateTime<Utc> = "2026-03-01T10:00:00Z".parse()?;

    // Session 1: establishes rare proper-noun bridge "Seraphina" -> sister's birthday.
    brain.remember_with(
        "s1-bridge",
        "Jon: My sister Seraphina is celebrating her thirtieth birthday next weekend!",
        RememberOpts {
            visibility: Public,
            episode_id: Some("ep-s1".into()),
            created_at: Some(base),
            ..Default::default()
        },
    )?;

    // Session 2 (days later): mentions ONLY "Seraphina" and the gift ("porcelain teapot") —
    // ZERO words in common with "sister" or "birthday" or "gift"!
    brain.remember_with(
        "s2-answer",
        "Jon: I bought a handmade Japanese porcelain teapot for Seraphina today.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("ep-s2".into()),
            created_at: Some(base + Duration::days(5)),
            ..Default::default()
        },
    )?;

    // Private session also mentioning Seraphina — MUST NEVER leak into Public ACR!
    brain.remember_with(
        "s3-private",
        "Jon: Secret private note about Seraphina's bank account.",
        RememberOpts {
            visibility: Private,
            episode_id: Some("ep-s3".into()),
            created_at: Some(base + Duration::days(6)),
            ..Default::default()
        },
    )?;

    let ctx = RecognitionContext::empty().with_now(base + Duration::days(10));
    let idx = brain.conversation_index(Public, &ctx)?;
    let q = "What did Jon buy for his sister's birthday?";

    // Full Harmony through TurnPlan + EvidencePack rendering.
    let req = TurnRequest::query(q, Public).with_context(ctx.clone());
    let mut cfg = HarmonyConfig::full();
    cfg.acr_weight = 0.80;
    let ev = brain
        .prepare_turn(&req)
        .with_harmony(&idx, cfg.clone(), 5, 6_000)
        .deliver()?;

    let keys: Vec<&str> = ev.turn.hits.iter().map(|h| h.key.as_str()).collect();
    assert!(keys.contains(&"s1-bridge"));
    assert!(
        keys.contains(&"s2-answer"),
        "ACR v2 must recover cross-session answer via rare bridge 'Seraphina': {keys:?}"
    );
    assert!(
        !keys.contains(&"s3-private"),
        "private memory must never leak through ACR bridge"
    );
    let tel = ev.harmony_telemetry.as_ref().expect("harmony telemetry");
    assert!(tel.acr_cross_candidates >= 1);

    let pack = ev.render_evidence_pack(&RenderOptions::published());
    assert!(pack.contains("[Harmony Layer Attribution (inspect-only)]"));

    // Ledger veto: mark s2-answer Wrong in a prior session -> vetoed from ACR amplification.
    brain.record_turn_outcome(&ev.turn.receipt, &[("s2-answer", MemoryOutcome::Wrong)])?;
    let ctx2 = RecognitionContext::empty().with_session("later-session");
    let after_veto = brain.harmony_search(Some(&idx), q, Public, &ctx2, &cfg, 5, 6_000)?;
    assert!(after_veto.telemetry.ledger_vetoed >= 1);
    let s2 = after_veto.matches.iter().find(|m| m.key == "s2-answer");
    if let Some(m) = s2 {
        assert_eq!(
            m.acr_score, 0.0,
            "vetoed memory must get zero ACR amplification"
        );
        assert!(
            !m.rescued_by.contains(&HarmonyLayer::AcrBridge),
            "vetoed memory must not be rescued by ACR"
        );
    }
    Ok(())
}

#[test]
fn structural_analogies_finds_cross_domain_precedents_for_observations() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let base: DateTime<Utc> = "2026-01-01T10:00:00Z".parse()?;

    // Domain A (infra): negative-polarity causal architectural reversal.
    brain.remember_with(
        "infra-rev",
        "We decided against Redis cluster because split-brain failover caused silent data loss.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("ep-infra".into()),
            session_id: Some("s-infra".into()),
            created_at: Some(base),
            ..Default::default()
        },
    )?;
    // Unrelated casual observation.
    brain.remember_with(
        "casual",
        "Lunch was noodles downstairs.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("ep-casual".into()),
            session_id: Some("s-casual".into()),
            created_at: Some(base + Duration::hours(1)),
            ..Default::default()
        },
    )?;

    // New observation in Domain B (billing) with ZERO overlapping domain terms:
    let obs = "We decided against Stripe webhooks alone because retries caused duplicate invoices.";
    let ctx = RecognitionContext::empty()
        .with_session("s-billing")
        .with_now(base + Duration::days(2));
    let analogies = brain.structural_analogies(obs, Public, &ctx, 3)?;
    assert!(!analogies.is_empty());
    assert_eq!(analogies[0].memory.key, "infra-rev");
    assert!(analogies[0].similarity >= 0.72);

    // Also verify TurnPlan::with_structural_analogies surfaces analogies inside
    // EvidenceTurn + render_evidence_pack cleanly as inspect-only.
    let obs_slice = [obs];
    let req = TurnRequest::query("billing retries", Public)
        .with_observations(&obs_slice)
        .with_context(ctx.clone());
    let ev = brain
        .prepare_turn(&req)
        .with_structural_analogies(3)
        .deliver()?;
    assert!(!ev.analogies.is_empty());
    assert_eq!(ev.analogies[0].memory.key, "infra-rev");
    let pack = ev.render_evidence_pack(&RenderOptions::published());
    assert!(pack.contains("[Structural Analogies (inspect-only, non-receipt)]"));
    assert!(pack.contains("infra-rev"));
    Ok(())
}

#[test]
fn persisted_landmark_constellations_survive_restart_and_purge_on_forget() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let base: DateTime<Utc> = "2026-03-01T10:00:00Z".parse()?;
    {
        let brain = Brain::open(dir.path())?;
        let turns = [
            (
                "t1",
                "Ana: We scheduled the Citus shard rebalancing for next quarter.",
            ),
            ("t2", "Ben: Sounds good."),
            ("t3", "Ana: Let's review staging latency metrics."),
            ("t4", "Ben: Staging latency looks stable today."),
            (
                "t5",
                "Ana: Confirmed the billing ledger migration passed dry run.",
            ),
        ];
        for (i, (k, txt)) in turns.iter().enumerate() {
            brain.remember_with(
                k,
                txt,
                RememberOpts {
                    visibility: Public,
                    episode_id: Some("ep-mig".into()),
                    created_at: Some(base + Duration::minutes(i as i64)),
                    ..Default::default()
                },
            )?;
        }
        let ctx = RecognitionContext::empty().with_now(base + Duration::hours(1));
        let persisted = brain.persist_landmark_constellations(Public, &ctx, 12, 32)?;
        assert!(
            persisted >= 1,
            "expected persisted landmark constellation rows"
        );
    }

    // Reopen from disk and confirm persisted constellations survive restart and cascade on forget.
    let brain = Brain::open(dir.path())?;
    let ctx = RecognitionContext::empty().with_now(base + Duration::hours(2));
    let res = brain.harmony_search(
        None,
        "Citus billing ledger migration",
        Public,
        &ctx,
        &HarmonyConfig::constellation_only(),
        5,
        6_000,
    )?;
    assert!(res.telemetry.constellation_candidates >= 1);

    // Forget t1 -> ON DELETE CASCADE must purge its constellation rows cleanly.
    brain.forget("t1")?;
    let ctx2 = RecognitionContext::empty().with_now(base + Duration::hours(3));
    let after = brain.harmony_search(
        None,
        "Citus billing ledger migration",
        Public,
        &ctx2,
        &HarmonyConfig::full(),
        5,
        6_000,
    )?;
    assert!(
        after.hits.iter().all(|h| h.key != "t1"),
        "forgotten memory must never reappear via persisted constellations"
    );
    Ok(())
}

#[test]
fn bitemporal_belief_update_and_episode_consolidation_work_end_to_end() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let base: DateTime<Utc> = "2026-01-10T09:00:00Z".parse()?;

    brain.remember_with(
        "old-db",
        "Ana: We use Postgres for the analytics warehouse.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("s1".into()),
            created_at: Some(base),
            ..Default::default()
        },
    )?;
    brain.remember_with(
        "chatter",
        "Ben: When did we plan the warehouse check-in?",
        RememberOpts {
            visibility: Public,
            episode_id: Some("s2".into()),
            created_at: Some(base + Duration::days(30)),
            ..Default::default()
        },
    )?;
    brain.remember_with(
        "new-db",
        "Ana: Actually we switched from Postgres and now I run the analytics warehouse on DuckDB instead of Postgres because queries are 10x faster.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("s2".into()),
            created_at: Some(base + Duration::days(30) + Duration::seconds(20)),
            ..Default::default()
        },
    )?;

    let ctx = RecognitionContext::empty().with_now(base + Duration::days(40));
    let res = brain.harmony_search(
        None,
        "What database are we currently using for the analytics warehouse?",
        Public,
        &ctx,
        &HarmonyConfig::full(),
        5,
        6_000,
    )?;
    assert!(!res.hits.is_empty());
    assert_eq!(
        res.hits[0].key, "new-db",
        "belief-update supersession must rank the newer state transition #1"
    );
    assert!(
        res.matches[0]
            .matched_cognitive_dims
            .contains(&"belief_update"),
        "expected belief_update attribution: {:?}",
        res.matches[0].matched_cognitive_dims
    );

    // Deterministic provenance-bound consolidation skips pure questions and extracts the decision/update.
    let cons = brain.consolidate_episode("s2", Public, &ctx, 5)?;
    assert_eq!(cons.source_count, 2);
    assert_eq!(cons.distilled.len(), 1);
    assert_eq!(cons.distilled[0].source_key, "new-db");
    assert!(cons.distilled[0].cognitive_tags.contains(&"belief_update"));
    assert!(cons.distilled[0].cognitive_tags.contains(&"causal"));
    Ok(())
}

#[test]
fn concept_bridge_rescues_zero_overlap_paraphrases_with_speaker_and_visibility_scope(
) -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let base: DateTime<Utc> = "2026-02-01T10:00:00Z".parse()?;

    let public_turns = [
        (
            "m1",
            "ep1",
            "Maria: I adopted a golden retriever puppy from the local shelter last week!",
        ),
        ("m2", "ep1", "Leo: That is wonderful news, congrats!"),
        ("m3", "ep2", "Leo: I have two tabby cats at home."),
        (
            "m4",
            "ep3",
            "Maria: Yesterday I bought a handcrafted stoneware kiln for the studio.",
        ),
        (
            "m5",
            "ep4",
            "Leo: Let's catch up next Tuesday about the budget.",
        ),
    ];
    for (i, (k, ep, txt)) in public_turns.iter().enumerate() {
        brain.remember_with(
            k,
            txt,
            RememberOpts {
                visibility: Public,
                episode_id: Some((*ep).into()),
                created_at: Some(base + Duration::days(i as i64)),
                ..Default::default()
            },
        )?;
    }
    // Private turn must never leak into Public concept-bridge recall.
    brain.remember_with(
        "m-priv",
        "Maria: My secret parrot is named Pico.",
        RememberOpts {
            visibility: Private,
            episode_id: Some("ep-priv".into()),
            created_at: Some(base + Duration::days(6)),
            ..Default::default()
        },
    )?;

    let ctx = RecognitionContext::empty().with_now(base + Duration::days(10));

    // Zero-overlap directional concept bridge: "pet" -> "puppy"/"shelter"/"adopt",
    // speaker-gated toward Maria over Leo's cats.
    let pet_res = brain.harmony_search(
        None,
        "What pet does Maria own?",
        Public,
        &ctx,
        &HarmonyConfig::concept_only(),
        3,
        6_000,
    )?;
    assert!(!pet_res.hits.is_empty());
    assert_eq!(pet_res.hits[0].key, "m1", "Maria's puppy turn must rank #1");
    assert!(pet_res.hits.iter().all(|h| h.key != "m-priv"));
    assert!(pet_res.matches[0].concept_witness.is_some());

    // Irregular morphology bridge: "buy" <-> "bought"
    let buy_res = brain.harmony_search(
        None,
        "What did Maria buy for the studio?",
        Public,
        &ctx,
        &HarmonyConfig::concept_only(),
        3,
        6_000,
    )?;
    assert_eq!(buy_res.hits[0].key, "m4");
    assert!(buy_res.matches[0]
        .concept_witness
        .as_ref()
        .is_some_and(|w| w.is_morphology));
    Ok(())
}

#[test]
fn distributional_acr_v4_bridges_rare_bigrams_and_episodic_pmi_cooccurrence() -> anyhow::Result<()>
{
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let base: DateTime<Utc> = "2026-03-01T09:00:00Z".parse()?;

    // Cross-session rare bigram bridge ("home country"):
    // s1 matches query ("moved", "years"), s2 has zero query words except "home country".
    let rows = [
        (
            "b1",
            "s1",
            "Ana: I have known these friends for four years since I moved from my home country.",
        ),
        (
            "b2",
            "s2",
            "Ana: This silver pendant came from my grandma back in my home country, Sweden.",
        ),
        // Brain-local episodic PMI cluster: "camping" repeatedly co-occurs with
        // "trail" across sessions s3..s7 (df ~ 14% when combined with a few chatter mentions
        // would be above ultra-rare unigram df_max=3.5%, while PMI inside camping seeds
        // is still high), rescuing c6 which mentions "trail" WITHOUT "camping"!
        (
            "c1",
            "s3",
            "Ana: We went camping by the ridge and followed the wooded trail.",
        ),
        (
            "c2",
            "s4",
            "Ana: Another camping trip in the forest along the steep trail.",
        ),
        (
            "c3",
            "s5",
            "Ana: Last autumn camping weekend had a quiet riverside trail.",
        ),
        (
            "c4",
            "s6",
            "Ana: Our spring camping outing started early on the mountain trail.",
        ),
        (
            "c5",
            "s7",
            "Ana: Packing boots for our next camping getaway near the pine trail.",
        ),
        (
            "c6",
            "s8",
            "Ana: On June 12 we explored the valley and hiked the scenic trail at dusk.",
        ),
    ];
    for (i, (k, ep, txt)) in rows.iter().enumerate() {
        brain.remember_with(
            k,
            txt,
            RememberOpts {
                visibility: Public,
                episode_id: Some((*ep).into()),
                created_at: Some(base + Duration::days(i as i64)),
                ..Default::default()
            },
        )?;
    }
    // Add 200 background sessions (plus 8 unrelated mentions of "trail" so
    // df("trail") = 14 > df_max=12 blocks ultra-rare unigram ACR, leaving
    // Brain-Local Episodic PMI as the sole channel that learns camping <-> trail!).
    for i in 0..200 {
        let txt = if i < 8 {
            format!("Ben: Checking audit trail log number {i} for the quarterly compliance report.")
        } else {
            format!("Ben: Routine operations update #{i} on deployment schedules and invoices.")
        };
        brain.remember_with(
            &format!("bg-{i}"),
            &txt,
            RememberOpts {
                visibility: Public,
                episode_id: Some(format!("bg-ep-{i}")),
                created_at: Some(base + Duration::days(10 + i as i64)),
                ..Default::default()
            },
        )?;
    }

    let ctx = RecognitionContext::empty().with_now(base + Duration::days(240));

    // 1. Rare cross-session bigram bridge rescues b2 ("Sweden") via "countri+home".
    let bi_res = brain.harmony_search(
        None,
        "Where did Ana move from four years ago?",
        Public,
        &ctx,
        &HarmonyConfig::acr_only(),
        6,
        6_000,
    )?;
    assert!(
        bi_res.hits.iter().any(|h| h.key == "b2"),
        "expected rare bigram ACR bridge to rescue b2; got: {:?}",
        bi_res.hits.iter().map(|h| &h.key).collect::<Vec<_>>()
    );

    // 2. Brain-local episodic PMI rescues c6 (zero word "camping", and df("trail")=18 > df_max)
    //    via pmi:trail, speaker-gated toward Ana over Ben's audit trails!
    let pmi_res = brain.harmony_search(
        None,
        "When did Ana go camping?",
        Public,
        &ctx,
        &HarmonyConfig::acr_only(),
        8,
        6_000,
    )?;
    assert!(
        pmi_res.hits.iter().any(|h| h.key == "c6"),
        "expected brain-local PMI ACR bridge to rescue c6; got: {:?}",
        pmi_res.hits.iter().map(|h| &h.key).collect::<Vec<_>>()
    );
    let c6_match = pmi_res.matches.iter().find(|m| m.key == "c6").unwrap();
    assert!(
        c6_match
            .acr_witness
            .as_ref()
            .is_some_and(|w| w.kind == spectral::AcrBridgeKind::DistributionalPmi),
        "expected DistributionalPmi witness on c6, got {:?}",
        c6_match.acr_witness
    );

    // 3. D1-D5 deletion safety: forgetting c6 removes it cleanly with zero stale PMI residue.
    brain.forget("c6")?;
    let after = brain.harmony_search(
        None,
        "When did Ana go camping?",
        Public,
        &ctx,
        &HarmonyConfig::full(),
        8,
        6_000,
    )?;
    assert!(after.hits.iter().all(|h| h.key != "c6"));
    Ok(())
}

#[test]
fn qa_transfer_never_inverts_fact_bearing_user_prompt_into_assistant_essay() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let base: DateTime<Utc> = "2026-04-01T10:00:00Z".parse()?;

    let long_assistant = format!(
        "Assistant: Certainly! Prioritizing your April 5, 2024 sprint deadline is essential. {}",
        "Here is a detailed project timeline breakdown with milestones and checklists. ".repeat(40)
    );
    brain.remember_with(
        "user-fact",
        "User: I'm updating my project timeline to reflect the new sprint deadline of April 5, 2024, can you help me organize my tasks?",
        RememberOpts {
            visibility: Public,
            episode_id: Some("s1".into()),
            created_at: Some(base),
            ..Default::default()
        },
    )?;
    brain.remember_with(
        "asst-essay",
        &long_assistant,
        RememberOpts {
            visibility: Public,
            episode_id: Some("s1".into()),
            created_at: Some(base + Duration::seconds(15)),
            ..Default::default()
        },
    )?;

    let ctx = RecognitionContext::empty().with_now(base + Duration::days(10));
    let res = brain.harmony_search(
        None,
        "What is my new sprint deadline?",
        Public,
        &ctx,
        &HarmonyConfig::full(),
        6,
        6_000,
    )?;
    assert!(!res.hits.is_empty());
    assert_eq!(
        res.hits[0].key, "user-fact",
        "fact-bearing User prompt ending in ? must stay #1 over verbose Assistant essay"
    );
    Ok(())
}

#[test]
fn spectrogram_v4_preference_and_standing_instruction_lift_over_narrative_chatter(
) -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let base: DateTime<Utc> = "2026-05-01T10:00:00Z".parse()?;

    brain.remember_with(
        "rule",
        "User: Always include narrator details when I ask for audiobook recommendations.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("s1".into()),
            created_at: Some(base),
            ..Default::default()
        },
    )?;
    brain.remember_with(
        "chatter",
        "User: I started hearing an audiobook on December 12 during my long flight.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("s2".into()),
            created_at: Some(base + Duration::days(3)),
            ..Default::default()
        },
    )?;

    let ctx = RecognitionContext::empty().with_now(base + Duration::days(10));
    let res = brain.harmony_search(
        None,
        "Can you suggest a good audiobook for me?",
        Public,
        &ctx,
        &HarmonyConfig::full(),
        4,
        6_000,
    )?;
    assert!(!res.hits.is_empty());
    assert_eq!(
        res.hits[0].key, "rule",
        "standing user instruction must outrank narrative chatter on recommendation queries"
    );
    assert!(
        res.matches[0]
            .matched_cognitive_dims
            .contains(&"preference"),
        "expected preference attribution, got {:?}",
        res.matches[0].matched_cognitive_dims
    );
    Ok(())
}

#[test]
fn submodular_facet_coverage_lifts_uncovered_second_event_into_top_results() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let base: DateTime<Utc> = "2026-04-01T10:00:00Z".parse()?;

    // Several sessions mention the high-IDF first entity ("Reykjavik ophthalmology"),
    // plus enough filler sessions so IDF is realistic; only one session holds the
    // second entity ("canoe").
    for i in 0..8 {
        brain.remember_with(
            &format!("filler_{i}"),
            &format!("User: Today we reviewed routine sprint notes and grocery errands batch {i}."),
            RememberOpts {
                visibility: Public,
                episode_id: Some(format!("f{i}")),
                created_at: Some(base + Duration::days(i as i64)),
                ..Default::default()
            },
        )?;
    }
    for i in 0..3 {
        brain.remember_with(
            &format!("reyk_{i}"),
            &format!(
                "User: My ophthalmology clinic appointment in Reykjavik was scheduled for slot {i}."
            ),
            RememberOpts {
                visibility: Public,
                episode_id: Some(format!("r{i}")),
                created_at: Some(base + Duration::days(20 + i as i64)),
                ..Default::default()
            },
        )?;
    }
    brain.remember_with(
        "canoe_evt",
        "User: I bought a lightweight cedar canoe for lake paddling last weekend.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("canoe_ep".into()),
            created_at: Some(base + Duration::days(30)),
            ..Default::default()
        },
    )?;

    let ctx = RecognitionContext::empty().with_now(base + Duration::days(40));
    let res = brain.harmony_search(
        None,
        "How many days passed between my Reykjavik ophthalmology visit and when I bought my canoe?",
        Public,
        &ctx,
        &HarmonyConfig::full(),
        3,
        6_000,
    )?;
    let keys: Vec<&str> = res.hits.iter().map(|h| h.key.as_str()).collect();
    assert!(
        keys.iter().any(|k| k.starts_with("reyk_")),
        "expected first event in top-3, got {keys:?}"
    );
    assert!(
        keys.contains(&"canoe_evt"),
        "submodular multi-facet coverage must surface the uncovered second event in top-3, got {keys:?}"
    );
    Ok(())
}

#[test]
fn relative_time_window_grounds_past_two_weeks_against_clock() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let now: DateTime<Utc> = "2026-06-15T12:00:00Z".parse()?;

    brain.remember_with(
        "old_bake",
        "User: I baked a rustic sourdough loaf in my Dutch oven for visiting guests.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("s_old".into()),
            created_at: Some(now - Duration::days(75)),
            ..Default::default()
        },
    )?;
    brain.remember_with(
        "recent_bake",
        "User: I baked a rustic sourdough loaf in my Dutch oven for family dinner.",
        RememberOpts {
            visibility: Public,
            episode_id: Some("s_new".into()),
            created_at: Some(now - Duration::days(5)),
            ..Default::default()
        },
    )?;

    let ctx = RecognitionContext::empty().with_now(now);
    let res = brain.harmony_search(
        None,
        "What did I bake in the past two weeks?",
        Public,
        &ctx,
        &HarmonyConfig::full(),
        4,
        6_000,
    )?;
    assert!(!res.hits.is_empty());
    assert_eq!(
        res.hits[0].key, "recent_bake",
        "relative temporal window must elevate the turn observed within the past two weeks"
    );
    assert!(
        res.matches[0]
            .matched_cognitive_dims
            .contains(&"relative_time"),
        "expected relative_time attribution, got {:?}",
        res.matches[0].matched_cognitive_dims
    );
    Ok(())
}
