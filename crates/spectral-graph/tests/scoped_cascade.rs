//! Compare a restricted reader against a store which never held the
//! excluded records. Preserve the origin of a signed federated result.
use chrono::{DateTime, Duration, Utc};
use spectral_cascade::RecognitionContext;
use spectral_core::visibility::Visibility::{Private, Public};
use spectral_graph::{
    brain::{Brain, BrainConfig, RememberOpts},
    cascade_layers::CascadePipelineConfig,
    federation::{FederationCoordinator, MergePolicy, DEFAULT_RRF_K},
};
use tempfile::TempDir;

fn open(dir: &TempDir, read_only: bool, fusion: bool) -> anyhow::Result<Brain> {
    Ok(Brain::open(BrainConfig {
        data_dir: dir.path().into(),
        ontology_path: "tests/fixtures/brain_ontology.toml".into(),
        read_only,
        fts_fusion: fusion,
        ..Default::default()
    })?)
}
fn base() -> DateTime<Utc> {
    "2024-02-03T00:00:00Z".parse().unwrap()
}
fn opts(n: i64) -> RememberOpts {
    RememberOpts {
        visibility: Public,
        wing: Some("catalog".into()),
        hall: Some("fact".into()),
        created_at: Some(base() + Duration::seconds(n)),
        episode_id: Some(format!("ep-{n}")),
        ..Default::default()
    }
}
fn plain(k: usize) -> CascadePipelineConfig {
    CascadePipelineConfig {
        k,
        fetch_mult: 1,
        apply_ambient_boost: false,
        apply_declarative_boost: false,
        apply_signal_reranking: false,
        apply_recency: false,
        apply_episode_diversity: false,
        apply_context_dedup: false,
        apply_proximity: false,
        write_back: false,
        ..Default::default()
    }
}
fn keys(b: &Brain, q: &str, c: &RecognitionContext, k: usize) -> anyhow::Result<Vec<String>> {
    Ok(b.recall_cascade_scoped(q, c, &plain(k), Public)?
        .merged_hits
        .into_iter()
        .map(|h| h.key)
        .collect())
}

#[test]
fn hidden_documents_cannot_change_public_word_rarity() -> anyhow::Result<()> {
    for fusion in [false, true] {
        let dir = TempDir::new()?;
        let b = open(&dir, false, fusion)?;
        let c = RecognitionContext::empty();
        let q = "zircon anemone";
        b.remember_with("a", "zircon", opts(1))?;
        b.remember_with("b", "anemone", opts(2))?;
        for n in 3..14 {
            b.remember_with(&format!("spare-{n}"), "driftwood", opts(n))?;
        }
        let before = keys(&b, q, &c, 2)?;
        assert_eq!(before.len(), 2);
        let common = if before[0] == "a" {
            "zircon"
        } else {
            "anemone"
        };
        for n in 14..23 {
            b.remember_with(
                &format!("extra-{n}"),
                common,
                RememberOpts {
                    visibility: Private,
                    ..opts(n)
                },
            )?;
        }
        assert_eq!(keys(&b, q, &c, 2)?, before);
        drop(b);
        let b = open(&dir, true, fusion)?;
        assert_eq!(keys(&b, q, &c, 1)?, before[..1]);
    }
    Ok(())
}

#[test]
fn clock_and_active_session_are_applied_before_each_tier_and_limit() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let b = open(&dir, false, true)?;
    b.remember_with("prior", "lens catalog sample", opts(1))?;
    b.remember_with("not-yet", "zircon", opts(5))?;
    b.remember_with(
        "same-episode",
        "zircon",
        RememberOpts {
            episode_id: Some("active".into()),
            ..opts(2)
        },
    )?;
    b.remember_with(
        "same-session",
        "zircon",
        RememberOpts {
            session_id: Some("active".into()),
            ..opts(3)
        },
    )?;
    b.remember_with("expired", "zircon", opts(4))?;
    let now = base() + Duration::seconds(5);
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    db.execute(
        "UPDATE memories SET valid_to=?1 WHERE key='expired'",
        [now.to_rfc3339()],
    )?;
    let c = RecognitionContext::empty()
        .with_now(now)
        .with_session("active");
    for ctx in [&c, &c.clone().with_focus_wing("catalog")] {
        for k in [1, 8] {
            assert_eq!(keys(&b, "zircon lens", ctx, k)?, ["prior"]);
            assert_eq!(
                keys(&b, "recall this zircon lens record", ctx, k)?,
                ["prior"]
            );
        }
    }
    let earlier = c.clone().with_now(now - Duration::nanoseconds(1));
    let later = c.clone().with_now(now + Duration::nanoseconds(1));
    assert_eq!(keys(&b, "zircon", &earlier, 8)?, ["expired"]);
    assert_eq!(keys(&b, "zircon", &later, 8)?, ["not-yet"]);
    assert!(keys(&b, "zircon", &c, 8)?.is_empty());
    // Another connection can invalidate a kept view without changing the clock.
    db.execute("DELETE FROM memory_sessions WHERE session_id='active'", [])?;
    assert_eq!(keys(&b, "zircon", &c, 8)?, ["same-session"]);
    Ok(())
}

#[test]
fn one_author_returned_by_two_read_only_members_supplies_one_vote() -> anyhow::Result<()> {
    let a = TempDir::new()?;
    let b = TempDir::new()?;
    let c = TempDir::new()?;
    let text = "Zircon anemone field catalog.";
    open(&a, false, false)?.remember_with("shared", text, opts(1))?;
    drop(open(&b, false, false)?);
    open(&c, false, false)?.remember_with("independent", text, opts(1))?;
    // A faithful copy of the signed primary row on a second serving brain.
    let db = rusqlite::Connection::open(b.path().join("memory.db"))?;
    db.execute(
        "ATTACH DATABASE ?1 AS replica",
        [a.path().join("memory.db").to_str().unwrap()],
    )?;
    db.execute(
        "INSERT INTO main.memories SELECT * FROM replica.memories",
        [],
    )?;
    db.execute_batch("DETACH DATABASE replica")?;
    let mut coord = FederationCoordinator::new();
    let mut grants = std::collections::HashMap::new();
    for dir in [&a, &b, &c] {
        let peer = open(dir, true, false)?;
        grants.insert(*peer.brain_id().as_bytes(), *peer.verifying_key());
        coord.add_brain(peer, dir.path());
    }
    let policy = MergePolicy {
        grants: Some(grants),
        ..Default::default()
    };
    let result = coord.fan_out_recall_with_policy(
        "zircon anemone",
        &RecognitionContext::empty(),
        &Default::default(),
        Public,
        &policy,
    )?;
    assert!(result.is_complete(), "{:?}", result.failed);
    assert_eq!(result.recognition_token_cost, 0);
    assert_eq!(result.unverified, 0);
    assert_eq!(result.ranked.len(), 3);
    for item in result.ranked {
        assert_eq!(item.effective_score, 2.0 / DEFAULT_RRF_K);
    }
    for dir in [&a, &b, &c] {
        assert_eq!(open(dir, true, false)?.count_retrieval_events()?, 0);
    }
    Ok(())
}

#[test]
fn episode_and_cross_session_expansion_are_prior_and_read_only() -> anyhow::Result<()> {
    use spectral_graph::spreading::{AssocSpreadConfig, SpreadMode};
    let dir = TempDir::new()?;
    let b = open(&dir, false, false)?;
    let episode = |n| RememberOpts {
        episode_id: Some("one".into()),
        ..opts(n)
    };
    b.remember_with("seed", "zircon and lacquer markers", episode(1))?;
    b.remember_with("nearby", "artist supply inventory", episode(2))?;
    b.remember_with("linked", "lacquer instructions", opts(3))?;
    b.remember_with(
        "self",
        "lacquer marker request",
        RememberOpts {
            session_id: Some("writer".into()),
            ..episode(4)
        },
    )?;
    b.remember_with("late", "lacquer marker prescription", episode(5))?;
    let context = RecognitionContext::empty()
        .with_now(base() + Duration::seconds(5))
        .with_session("writer");
    for mode in [
        SpreadMode::Episode,
        SpreadMode::CrossSession,
        SpreadMode::Combined,
        SpreadMode::Rerank,
    ] {
        let conf = CascadePipelineConfig {
            spread: AssocSpreadConfig {
                mode,
                seeds: 1,
                cross_n: 8,
                episode_budget: 4096,
                cross_budget: 4096,
                rerank_b: 2,
                ..Default::default()
            },
            ..plain(1)
        };
        let result = b.recall_cascade_scoped("zircon", &context, &conf, Public)?;
        let found: Vec<_> = result.merged_hits.iter().map(|h| h.key.as_str()).collect();
        assert!(found.contains(&"seed"));
        assert!(
            !found.contains(&"self") && !found.contains(&"late"),
            "{mode:?} got {found:?}"
        );
        if matches!(mode, SpreadMode::Episode | SpreadMode::Combined) {
            assert!(found.contains(&"nearby"));
        }
        if matches!(mode, SpreadMode::CrossSession | SpreadMode::Combined) {
            assert!(found.contains(&"linked"));
        }
        if mode == SpreadMode::Rerank {
            assert_eq!(found.len(), 1);
        }
        assert_eq!(
            b.count_retrieval_events()?,
            0,
            "{mode:?} wrote during inspection"
        );
    }
    Ok(())
}

#[test]
fn fingerprint_votes_require_two_admissible_sources_in_both_tact_paths() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let b = open(&dir, false, true)?;
    b.remember_with("manual", "lighthouse runbook", opts(1))?;
    b.remember_with("decoy", "botanical specimen", opts(2))?;
    b.remember_with(
        "other",
        "sealed archive",
        RememberOpts {
            visibility: Private,
            ..opts(3)
        },
    )?;
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    db.execute_batch("DELETE FROM constellation_fingerprints")?;
    let q = "decided lighthouse runbook";
    let first = || -> anyhow::Result<_> {
        Ok(
            b.tact_retrieve_with_k_scoped(q, 1, Some("catalog"), Public)?
                .into_iter()
                .map(|m| m.key)
                .collect::<Vec<_>>(),
        )
    };
    let c = RecognitionContext::empty().with_focus_wing("catalog");
    assert_eq!(first()?, ["manual"]);
    db.execute_batch(
        "INSERT INTO constellation_fingerprints
           (id, fingerprint_hash, anchor_memory_id, target_memory_id, wing, anchor_hall, target_hall)
         SELECT 'edge', 'legacy', a.id, b.id, 'catalog', 'fact', 'fact'
         FROM memories a CROSS JOIN memories b WHERE a.key='decoy' AND b.key='other';"
    )?;
    assert_eq!(first()?, ["manual"]);
    assert_eq!(keys(&b, q, &c, 1)?, ["manual"]);
    // The same pair must count when its other end is authorized.
    let both = b.tact_retrieve_with_k_scoped(q, 2, Some("catalog"), Private)?;
    let mut names: Vec<_> = both.iter().map(|h| h.key.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["decoy", "other"]);
    Ok(())
}

#[test]
fn ineligible_aliases_cannot_consume_the_last_query_term() -> anyhow::Result<()> {
    use spectral_graph::brain::RecallTopKConfig;
    for fusion in [false, true] {
        let dir = TempDir::new()?;
        let aliases = dir.path().join("aliases.json");
        std::fs::write(&aliases, r#"{"waypoint": ["zircon", "obelisk"]}"#)?;
        let b = Brain::open(BrainConfig {
            data_dir: dir.path().into(),
            ontology_path: "tests/fixtures/brain_ontology.toml".into(),
            query_aliases_path: Some(aliases),
            fts_fusion: fusion,
            ..Default::default()
        })?;
        let config = RecallTopKConfig {
            k: 1,
            ..Default::default()
        };
        let query =
            "gossamer ".repeat(spectral_ingest::sqlite_store::MAX_FTS_TERMS - 2) + "waypoint";
        let ctx = RecognitionContext::empty()
            .with_now(base() + Duration::seconds(5))
            .with_session("here");
        b.remember_with("public", "obelisk", opts(1))?;
        let check = || -> anyhow::Result<()> {
            assert_eq!(keys(&b, &query, &ctx, 1)?, ["public"]);
            let top = b.topk_candidates_in_context(&query, &config, Public, &ctx)?;
            assert_eq!(
                top.iter().map(|h| h.key.as_str()).collect::<Vec<_>>(),
                ["public"]
            );
            Ok(())
        };
        check()?;
        b.remember_with(
            "hidden",
            "zircon",
            RememberOpts {
                visibility: Private,
                ..opts(2)
            },
        )?;
        check()?;
        assert_eq!(b.topk_candidates(&query, &config, Public)?[0].key, "public");
        b.remember_with("later", "zircon", opts(6))?;
        b.remember_with(
            "active",
            "zircon",
            RememberOpts {
                session_id: Some("here".into()),
                ..opts(3)
            },
        )?;
        check()?;
    }
    Ok(())
}

#[test]
fn a_hidden_cohort_cannot_dilute_a_visible_association() -> anyhow::Result<()> {
    use spectral_graph::brain::RecallTopKConfig;
    let dir = TempDir::new()?;
    let b = Brain::open(BrainConfig {
        data_dir: dir.path().into(),
        ontology_path: "tests/fixtures/brain_ontology.toml".into(),
        anticipatory_recall: true,
        ..Default::default()
    })?;
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    b.remember_with("seed", "cedar", opts(1))?;
    b.remember_with("guide", "visitor rules", opts(2))?;
    let cfg = RecallTopKConfig {
        k: 1,
        ..Default::default()
    };
    let ctx = RecognitionContext::empty()
        .with_now(base() + Duration::seconds(9))
        .with_session("busy");
    let notes = || -> anyhow::Result<_> {
        Ok(b.topk_candidates_in_context("cedar", &cfg, Public, &ctx)?
            .into_iter()
            .map(|h| h.key)
            .collect::<Vec<_>>())
    };
    for from_sessions in [true, false] {
        let pairs = || -> anyhow::Result<()> {
            db.execute_batch("DELETE FROM memory_sessions; DELETE FROM co_retrieval_pairs;")?;
            if from_sessions {
                db.execute_batch(
                    "INSERT INTO memory_sessions(memory_id,session_id,created_at)
                     SELECT id,'first','2024-02-03T00:00:07Z' FROM memories
                     UNION ALL SELECT id,'second','2024-02-03T00:00:08Z' FROM memories",
                )?;
            } else {
                db.execute_batch(
                    "INSERT INTO co_retrieval_pairs(memory_id_a,memory_id_b,co_count,last_updated)
                     SELECT a.id,b.id,2,'2024-02-03T00:00:08Z'
                     FROM memories a JOIN memories b ON a.id<b.id",
                )?;
            }
            db.execute_batch(
                "INSERT INTO memory_sessions(memory_id,session_id)
                 SELECT id,'busy' FROM memories WHERE key='busy-note'",
            )?;
            Ok(())
        };
        pairs()?;
        assert_eq!(notes()?, ["seed", "guide"]);
        if from_sessions {
            b.remember_with(
                "hidden",
                "private",
                RememberOpts {
                    visibility: Private,
                    ..opts(3)
                },
            )?;
            b.remember_with("later", "not yet", opts(12))?;
            b.remember_with("busy-note", "still recording", opts(4))?;
            pairs()?;
        }
        assert_eq!(notes()?, ["seed", "guide"]);
        // All five have identical support when the full cohort is eligible.
        // The posterior association is consequently below the lift threshold.
        assert_eq!(b.topk_candidates("cedar", &cfg, Private)?.len(), 1);
        let too_early = ctx.clone().with_now(base() + Duration::seconds(8));
        assert_eq!(
            b.topk_candidates_in_context("cedar", &cfg, Public, &too_early)?
                .len(),
            1
        );
    }
    Ok(())
}

#[test]
fn a_hidden_anchor_neighbor_cannot_set_the_public_normalization() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let b = open(&dir, false, false)?;
    for i in 1..=3 {
        b.remember_with(&format!("note-{i}"), "cedar", opts(i))?;
    }
    let c = RecognitionContext::empty().with_now(base() + Duration::seconds(10));
    let mut cfg = plain(3);
    cfg.co_retrieval_weight = 1.0;
    let result = || -> anyhow::Result<Vec<String>> {
        Ok(b.recall_cascade_scoped("cedar", &c, &cfg, Public)?
            .merged_hits
            .into_iter()
            .map(|h| h.key)
            .collect())
    };
    let order = result()?;
    assert_eq!(order.len(), 3);
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    let link = |a: &str, b: &str, count: i64| {
        db.execute(
            "INSERT INTO co_retrieval_pairs(memory_id_a,memory_id_b,co_count,last_updated)
         SELECT min(a.id,b.id),max(a.id,b.id),?3,'2024-02-03T00:00:08Z'
         FROM memories a,memories b WHERE a.key=?1 AND b.key=?2",
            rusqlite::params![a, b, count],
        )
    };
    link(&order[1], &order[2], 3)?;
    let visible = result()?;
    assert_eq!(visible[0], order[1]);
    b.remember_with(
        "secret",
        "botanical",
        RememberOpts {
            visibility: Private,
            ..opts(5)
        },
    )?;
    link(&order[0], "secret", 300)?;
    assert_eq!(result()?, visible);
    Ok(())
}

#[test]
fn a_corpus_recency_anchor_only_moves_for_this_audience() -> anyhow::Result<()> {
    use spectral_graph::brain::RecallTopKConfig;
    let dir = TempDir::new()?;
    let b = open(&dir, false, false)?;
    for i in 1..=16 {
        b.remember_with(&format!("note-{i}"), "cedar", opts(i))?;
    }
    let cfg = RecallTopKConfig {
        k: 16,
        anchor_to_corpus: true,
        recency_half_life_days: 1.0,
        apply_entity_resolution: false,
        apply_signal_score_weighting: false,
        apply_context_dedup: false,
        ..Default::default()
    };
    let first = || -> anyhow::Result<Vec<String>> {
        Ok(b.topk_candidates("cedar", &cfg, Public)?
            .into_iter()
            .map(|h| h.key)
            .collect())
    };
    let baseline = first()?;
    assert_eq!(baseline.len(), 16);
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    db.execute(
        "UPDATE memories SET created_at='2024-07-01T00:00:00Z' WHERE key=?1",
        [&baseline[1]],
    )?;
    let recent = first()?;
    assert_eq!(recent[0], baseline[1]);
    b.remember_with(
        "secret",
        "orchid",
        RememberOpts {
            visibility: Private,
            created_at: Some("2025-01-01T00:00:00Z".parse()?),
            ..opts(17)
        },
    )?;
    assert_eq!(first()?, recent);
    Ok(())
}
