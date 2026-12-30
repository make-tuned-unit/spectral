//! End-to-end tests for Track A recognition upgrades:
//! - Two-tier structural-template episode comparisons with explicit parameter diffs
//! - Template-matched situation outcomes kept distinct from byte-exact outcomes
//! - Scoped, clock-bounded streaming RoutineTracker over visible prior episodes
//! - CJK verbatim recognition and antonym / unequal-length role-swap conflict vetoes

use chrono::{DateTime, Duration, Utc};
use spectral::{
    Brain, FollowUpBasis, MemoryOutcome, RecognitionConflict, RecognitionContext, RememberOpts,
    RoutineEvent, SituationVerdict, TurnRequest, Verdict,
    Visibility::{self, Private, Public},
};
use tempfile::TempDir;

fn t0() -> DateTime<Utc> {
    "2026-01-10T09:00:00Z".parse().unwrap()
}

fn save_step(
    brain: &Brain,
    episode: &str,
    key: &str,
    content: &str,
    secs: i64,
    visibility: Visibility,
    wing: Option<&str>,
) {
    brain
        .remember_with(
            key,
            content,
            RememberOpts {
                episode_id: Some(episode.into()),
                created_at: Some(t0() + Duration::seconds(secs)),
                visibility,
                wing: wing.map(str::to_owned),
                ..Default::default()
            },
        )
        .unwrap();
}

#[test]
fn pattern_episodes_align_parameterized_alerts_and_expose_parameter_diffs() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;

    // Three past runs with different row counts and host indices, plus a
    // distinct service stem (`staging-1`) that must NOT align with `prod-<num>`.
    let runs = [
        (
            "run-1",
            10,
            "Opened monthly ledger 1001",
            "Export failed at row 219 on prod-3",
            "Cleared staging lock on prod-3",
        ),
        (
            "run-2",
            100,
            "Opened monthly ledger 1002",
            "Export failed at row 412 on prod-5",
            "Cleared staging lock on prod-5",
        ),
        (
            "run-3",
            200,
            "Opened monthly ledger 1003",
            "Export failed at row 508 on prod-9",
            "Rebuilt export directory on prod-9",
        ),
        (
            "run-staging",
            300,
            "Opened monthly ledger 1004",
            "Export failed at row 219 on staging-3",
            "Renewed staging credentials",
        ),
    ];
    for (ep, base, s0, s1, s2) in runs {
        save_step(&brain, ep, &format!("{ep}-0"), s0, base, Public, None);
        save_step(&brain, ep, &format!("{ep}-1"), s1, base + 1, Public, None);
        save_step(&brain, ep, &format!("{ep}-2"), s2, base + 2, Public, None);
    }

    let ctx = RecognitionContext::empty()
        .with_session("live-run")
        .with_now(t0() + Duration::hours(1));
    let index = brain.episode_index(Public, &ctx)?;
    let live = [
        "Opened monthly ledger 9999",
        "Export failed at row 844 on prod-7",
    ];

    // Exact byte comparison sees zero match because row/host numbers changed.
    assert!(index.compare(&live).is_none());

    // Pattern comparison aligns all three `prod-<num>` runs, excludes `staging-3`,
    // aggregates the 2-to-1 majority, keeps the exception citable, and lists diffs.
    let pat = index.compare_patterns(&live).expect("pattern match");
    let seq = pat.sequence.expect("sequence match");
    assert_eq!(seq.matched_steps, 2);
    assert_eq!(seq.episodes(), 3);
    let maj = seq.majority().expect("2-of-3 majority");
    assert_eq!(maj.witnesses.len(), 2);
    assert_eq!(maj.exact_votes, 0);
    assert_eq!(maj.template, "cleared staging lock on prod-<num>");
    // Every witness carries concrete parameter diffs for both steps.
    let w0 = &maj.witnesses[0];
    assert!(!w0.exact);
    assert_eq!(w0.variations.len(), 2);
    assert_eq!(
        w0.variations[1].parameter_diffs,
        vec![("844".into(), "219".into()), ("7".into(), "3".into())]
    );
    // The 1-of-3 exception is citable with a matching follow-up check.
    let exc = seq
        .check_follow_up("Rebuilt export directory on prod-7")
        .expect("exception witness");
    assert_eq!(exc.basis, FollowUpBasis::Exception);
    assert_eq!(exc.votes, 1);
    assert_eq!(exc.witness.next.key, "run-3-2");

    // A reversed-polarity step must NEVER align with the positive alert.
    assert!(index
        .compare_patterns(&[
            "Opened monthly ledger 9999",
            "Export did not fail at row 844 on prod-7"
        ])
        .is_none());
    Ok(())
}

#[test]
fn template_situation_outcomes_stay_separate_from_exact_and_respect_scope() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    brain.remember(
        "staging-doc",
        "Staging lock recovery checklist for monthly export failures",
        Public,
    )?;
    brain.remember(
        "secret-doc",
        "Private lock recovery checklist for monthly export failures",
        Private,
    )?;

    let past_a = [
        "Opened monthly ledger 1001",
        "Export failed at row 219 on prod-3",
    ];
    let past_b = [
        "Opened monthly ledger 1002",
        "Export failed at row 412 on prod-5",
    ];
    let live = [
        "Opened monthly ledger 9999",
        "Export failed at row 844 on prod-7",
    ];

    for (sess, obs, scope) in [
        ("s1", &past_a[..], Public),
        ("s2", &past_b[..], Public),
        ("s3", &past_a[..], Private),
    ] {
        let req = TurnRequest::query("monthly export failures checklist", scope)
            .with_context(RecognitionContext::empty().with_session(sess))
            .with_observations(obs);
        let turn = brain.turn_in_situation(&req)?;
        let key = if scope == Private && turn.receipt.delivered_key("secret-doc") {
            "secret-doc"
        } else {
            "staging-doc"
        };
        brain.record_turn_outcome(&turn.receipt, &[(key, MemoryOutcome::Used)])?;
    }

    // Live turn with different row/host numbers gets NO exact prior_outcomes,
    // but surfaces the 2 public template-matched sessions in `similar_outcomes`
    // (and excludes the Private session).
    let req = TurnRequest::query("monthly export failures checklist", Public)
        .with_context(RecognitionContext::empty().with_session("live"))
        .with_observations(&live);
    let evidence = brain.prepare_turn(&req).with_pattern_history().deliver()?;
    assert!(evidence.prior_outcomes.is_empty());
    assert_eq!(evidence.similar_outcomes.len(), 1);
    assert_eq!(evidence.similar_outcomes[0].memory.key, "staging-doc");
    assert_eq!(evidence.similar_outcomes[0].used_sessions, 2);
    assert_eq!(
        evidence.similar_outcomes[0].verdict(),
        SituationVerdict::RepeatedUse
    );

    // Querying with `past_a` keeps exact (`s1`) in `prior_outcomes` and only
    // the non-exact template match (`s2`) in `similar_outcomes` (no double count!).
    let exact_ctx = RecognitionContext::empty().with_session("live-2");
    let exact = brain.situation_outcomes(&past_a, Public, &exact_ctx)?;
    let similar = brain.situation_outcomes_by_template(&past_a, Public, &exact_ctx, true)?;
    assert_eq!(exact[0].used_sessions, 1);
    assert_eq!(similar[0].used_sessions, 1);

    // Unlinking template associations clears them without touching reinforcement.
    assert!(brain.unlink_situation_template(&live)? > 0);
    assert!(brain
        .situation_outcomes_by_template(&live, Public, &exact_ctx, true)?
        .is_empty());
    Ok(())
}

#[test]
fn routine_tracker_locks_predicts_and_detects_divergence_with_strict_scope() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;

    let steps = [
        "Checked warehouse inventory manifest audit",
        "Verified finance reconciliation ledger entries",
        "Validated quarterly receipts checksums archive",
        "Copied nightly encrypted database backups",
        "Cleared stale staging lockfile safely",
    ];
    for (i, text) in steps.iter().enumerate() {
        save_step(
            &brain,
            "mon-deploy",
            &format!("mon-{i}"),
            text,
            (i as i64) * 60,
            Public,
            Some("ops"),
        );
    }
    // Hidden private routine with the same steps must not affect Public tracker.
    for (i, text) in steps.iter().enumerate() {
        save_step(
            &brain,
            "priv-deploy",
            &format!("priv-{i}"),
            text,
            10_000 + (i as i64) * 60,
            Private,
            Some("ops"),
        );
    }

    let ctx = RecognitionContext::empty()
        .with_session("live-session")
        .with_now(t0() + Duration::days(7));
    let mut tracker = brain.routine_tracker(Public, &ctx)?;
    assert_eq!(tracker.enrolled_episodes(), 1);

    let before_events = brain.count_retrieval_events()?;
    let mut locked_next = None;
    for (i, text) in steps[..4].iter().enumerate() {
        let events = tracker.observe(
            text,
            "ops",
            t0() + Duration::days(7) + Duration::seconds((i as i64) * 60),
        );
        for ev in events {
            if let RoutineEvent::Locked {
                matched_step,
                next_expected,
                ..
            } = ev
            {
                assert!(matched_step.key.starts_with("mon-"));
                locked_next = next_expected;
            }
        }
    }
    assert!(
        locked_next.is_some(),
        "replaying the 4-step routine must acquire a lock with verified next step"
    );

    // Diverge for 3 unrelated cues -> emits RoutineEvent::Diverged.
    let mut diverged = false;
    for (i, odd) in [
        "Brewed espresso beans in kitchen grinder",
        "Watered greenhouse orchids humidity mist",
        "Tuned acoustic violin strings concert",
    ]
    .iter()
    .enumerate()
    {
        let events = tracker.observe(
            odd,
            "personal",
            t0() + Duration::days(7) + Duration::minutes(30 + i as i64),
        );
        if events
            .iter()
            .any(|e| matches!(e, RoutineEvent::Diverged { .. }))
        {
            diverged = true;
        }
    }
    assert!(
        diverged,
        "unrelated cues must trigger RoutineEvent::Diverged"
    );
    assert_eq!(
        brain.count_retrieval_events()?,
        before_events,
        "routine tracking must stay strictly read-only"
    );
    Ok(())
}

#[test]
fn cjk_recognition_and_upgraded_conflict_vetoes_work_through_brain() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;

    // Short unspaced Japanese passage recognizes verbatim through Brain!
    let jp = "デプロイ手順書はNotionにあり、ステージングのロールバック手順を網羅しています";
    let res = brain.remember("jp-runbook", jp, Public)?;
    let seen = brain.recognize_scoped(jp, Public)?;
    assert_eq!(
        seen.verdict,
        Verdict::Recognized {
            memory_id: res.memory_id
        }
    );

    // Antonym flip & unequal-length role swap veto identity via check_winner.
    brain.remember(
        "approve",
        "We decided to approve the nightly ledger export to production",
        Public,
    )?;
    let flipped = brain.recognize_scoped(
        "We decided to block the nightly ledger export to production",
        Public,
    )?;
    assert_eq!(flipped.verdict, Verdict::Familiar);
    assert_eq!(flipped.conflict, Some(RecognitionConflict::Polarity));

    brain.remember(
        "transfer",
        "Alice transferred quarterly budget authority to Bob in the staging audit",
        Public,
    )?;
    let swapped = brain.recognize_scoped(
        "Bob transferred quarterly budget authority to Alice in the staging audit yesterday",
        Public,
    )?;
    assert_eq!(swapped.verdict, Verdict::Familiar);
    assert_eq!(swapped.conflict, Some(RecognitionConflict::Direction));
    Ok(())
}

#[test]
fn a_familiar_exact_alert_cannot_hide_the_opposite_structural_majority() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let steps = ["Opened ledger 44", "Export failed on prod-7"];
    for (i, (ledger, host, next, scope)) in [
        (44, 7, "Renewed credentials", Public),
        (44, 7, "Renewed credentials", Public),
        (73, 2, "Cleared lock", Public),
        (86, 3, "Cleared lock", Public),
        (91, 4, "Cleared lock", Public),
        (92, 5, "Private recovery", Private),
    ]
    .into_iter()
    .enumerate()
    {
        for (step, text) in [
            format!("Opened ledger {ledger}"),
            format!("Export failed on prod-{host}"),
            next.to_owned(),
        ]
        .iter()
        .enumerate()
        {
            save_step(
                &brain,
                &format!("run-{i}"),
                &format!("run-{i}-{step}"),
                text,
                (10 * i + step) as i64,
                scope,
                None,
            );
        }
    }
    let ctx = RecognitionContext::empty()
        .with_session("live-run")
        .with_now(t0() + Duration::hours(1));
    let full = brain.episode_index(Public, &ctx)?;
    let request = TurnRequest::query("Export failed", Public)
        .with_context(ctx)
        .with_observations(&steps);
    let exact = brain.prepare_turn(&request).with_history().deliver()?;
    assert_eq!(exact.episodes(), full.compare(&steps));
    assert!(
        exact.pattern_episodes().is_none(),
        "incomplete template history"
    );
    let both = brain
        .prepare_turn(&request)
        .with_pattern_history()
        .deliver()?;
    assert_eq!(both.episodes(), full.compare(&steps));
    assert_eq!(both.pattern_episodes(), full.compare_patterns(&steps));
    let pack = both.render_evidence_pack(&spectral::RenderOptions::published());
    assert_eq!(pack.matches("[Episode Precedents").count(), 1);
    assert!(pack.contains("[exact] matched_steps=2, episodes=2"));
    assert!(pack.contains("[template] matched_steps=2, episodes=5"));
    assert!(pack.contains("Exact and template majorities disagree"));
    assert!(pack.contains("Majority (2/2): Renewed credentials"));
    assert!(pack.contains("Majority (3/5, exact=0): Cleared lock"));
    assert!(pack.contains("step 2 prior \"2\" -> observed \"7\""));
    assert!(!pack.contains("Private recovery"));
    assert_eq!(
        exact.turn.hits.iter().map(|h| &h.key).collect::<Vec<_>>(),
        both.turn.hits.iter().map(|h| &h.key).collect::<Vec<_>>()
    );
    // A sixth, unfinished variant takes away the structural majority.
    // It has no bearing on the two identical runs.
    save_step(
        &brain,
        "unfinished",
        "u0",
        "Opened ledger 88",
        61,
        Public,
        None,
    );
    save_step(
        &brain,
        "unfinished",
        "u1",
        "Export failed on prod-8",
        62,
        Public,
        None,
    );
    let changed = brain
        .prepare_turn(&request)
        .with_pattern_history()
        .deliver()?;
    let report = changed.render_evidence_pack(&spectral::RenderOptions::published());
    assert!(report.contains("Majority (2/2): Renewed credentials"));
    assert!(report.contains("[template] matched_steps=2, episodes=6, conflicts=0, unfinished=1"));
    assert!(report.contains("No template majority"));
    assert!(!report.contains("majorities disagree"));
    assert!(
        pack.contains("majorities disagree"),
        "prior snapshot is immutable"
    );
    Ok(())
}

#[test]
fn inspection_needs_no_delivery_and_cannot_change_the_observed_window() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    {
        let brain = Brain::open(dir.path())?;
        for i in 1..=3 {
            let ep = format!("run-{i}");
            for (s, item) in ["Opened", &format!("Row {i} failed"), "Retry"]
                .iter()
                .enumerate()
            {
                save_step(
                    &brain,
                    &ep,
                    &format!("{ep}.{s}"),
                    item,
                    s as i64,
                    Public,
                    None,
                );
            }
        }
    }
    let reader = Brain::builder()
        .data_dir(dir.path())
        .ontology_path(dir.path().join("ontology.toml"))
        .read_only(true)
        .build()?;
    let ctx = RecognitionContext::empty()
        .with_session("run-3")
        .with_now(t0() + Duration::seconds(10));
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    let events = || {
        db.query_row("SELECT count(*) FROM turn_events", [], |r| {
            r.get::<_, usize>(0)
        })
    };
    let before = events()?;
    let full = reader.episode_index(Public, &ctx)?;
    let mut cue = "Row 1 failed".to_owned();
    let evidence: spectral::EpisodeEvidence =
        reader.inspect_episodes(&["Opened", &cue], Public, &ctx)?;
    cue.clear();
    let original = ["Opened", "Row 1 failed"];
    assert_eq!(evidence.exact(), full.compare(&original));
    assert_eq!(evidence.patterns(), full.compare_patterns(&original));
    assert_eq!(evidence.exact().unwrap().cue.episodes(), 1);
    let pattern = evidence.patterns().unwrap().sequence.unwrap();
    assert_eq!(pattern.episodes(), 2);
    assert_eq!(pattern.majority().unwrap().sample_content, "Retry");
    let once = reader.inspect_episodes(&["Row 9 failed"], Public, &ctx)?;
    assert!(once.exact().is_none());
    assert_eq!(once.patterns().unwrap().cue.episodes(), 2);
    assert!(reader.inspect_episodes(&[], Public, &ctx).is_err());
    assert!(reader.inspect_episodes(&["   "], Public, &ctx).is_err());
    assert!(reader.inspect_episodes(&["x"; 17], Public, &ctx).is_err());
    assert_eq!(events()?, before);
    Ok(())
}

#[test]
fn resuming_a_run_at_a_different_position_reports_both_records() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let steps = [
        "Checked warehouse inventory manifest audit",
        "Verified finance reconciliation ledger entries",
        "Validated quarterly receipts checksums archive",
        "Copied nightly encrypted database backups",
        "Cleared stale staging lockfile safely",
        "Updated customer catalog monthly declarations",
        "Printed passenger boarding vouchers",
    ];
    for (i, text) in steps.iter().enumerate() {
        save_step(
            &brain,
            "run",
            &format!("seen-{i}"),
            text,
            i as i64,
            Public,
            Some("ops"),
        );
    }
    let now = t0() + Duration::days(7);
    let ctx = RecognitionContext::empty()
        .with_session("active")
        .with_now(now);
    let mut tracker = brain.routine_tracker(Public, &ctx)?;
    let before = brain.count_retrieval_events()?;
    for (i, text) in steps[..5].iter().chain(&steps[..2]).enumerate() {
        tracker.observe(text, "ops", now + Duration::seconds(i as i64));
    }
    let events = tracker.observe(steps[2], "ops", now + Duration::seconds(7));
    assert!(
        matches!(&events[..], [
        RoutineEvent::Diverged { expected_step: Some(old) },
        RoutineEvent::Locked { matched_step, next_expected: Some(next), .. }
    ] if old.key == "seen-5" && matched_step.key == "seen-2" && next.key == "seen-3"),
        "{events:?}"
    );
    assert_eq!(brain.count_retrieval_events()?, before);
    Ok(())
}

#[test]
fn the_live_exact_window_matches_independent_replays_after_every_cue() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let words = [
        "alpha stage",
        "beta ready",
        "write €",
        "試行",
        "checked",
        "ready again",
    ];
    let row: Vec<_> = (0..21).map(|i| words[(i + i / 4) % words.len()]).collect();
    for episode in ["early", "late", "active", "private"] {
        for (i, &word) in row.iter().enumerate() {
            let text = if episode == "late" && i == 5 {
                "detour"
            } else {
                word
            };
            save_step(
                &brain,
                episode,
                &format!("{episode}-{i}"),
                text,
                i as i64,
                if episode == "private" {
                    Private
                } else {
                    Public
                },
                Some("ops"),
            );
        }
    }
    let now = t0() + Duration::days(7);
    let ctx = RecognitionContext::empty()
        .with_session("active")
        .with_now(now);
    let index = brain.episode_index(Public, &ctx)?;
    let mut stream = brain.routine_tracker(Public, &ctx)?;
    assert_eq!(stream.enrolled_episodes(), 2);
    let before = brain.count_retrieval_events()?;
    let mut seen = Vec::new();
    for (i, text) in row
        .iter()
        .copied()
        .chain(["unseen", "alpha stage", "　", "beta ready", "detour"])
        .chain(row.iter().copied())
        .enumerate()
    {
        stream.observe(text, "live", now + Duration::seconds(i as i64));
        if !text.trim().is_empty() {
            seen.push(text);
        }
        for width in 2..=16 {
            if seen.len() < width {
                assert!(stream.replay_location(width, 1).is_none());
                continue;
            }
            let suffix = &seen[seen.len() - width..];
            for skipped in [0, 1, 3, 16, 17] {
                assert_eq!(
                    stream.replay_location(width, skipped),
                    index.replay_location(suffix, skipped)
                );
                assert_eq!(stream.replay(width, skipped), index.replay(suffix, skipped));
            }
        }
    }
    for width in [0, 1, 17, usize::MAX] {
        assert!(stream.replay(width, 0).is_none());
        assert!(stream.replay_location(width, 0).is_none());
    }
    assert_eq!(brain.count_retrieval_events()?, before);
    Ok(())
}

#[test]
fn a_routine_cannot_validate_across_a_changed_scope_clock_or_membership() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    for episode in ["prior", "future"] {
        for i in 0..2 {
            let start = if episode == "prior" { 0 } else { 60 };
            save_step(
                &brain,
                episode,
                &format!("{episode}-{i}"),
                ["begin", "finish"][i],
                start + i as i64,
                Public,
                Some("ops"),
            );
        }
    }
    let at = |sec| {
        RecognitionContext::empty()
            .with_session("active")
            .with_now(t0() + Duration::seconds(sec))
    };
    let stream = brain.routine_tracker(Public, &at(20))?;
    assert_eq!(stream.enrolled_episodes(), 1);
    for sec in [2, 20, 60] {
        brain.verify_routine(&stream, Public, &at(sec))?;
    }
    for sec in [1, 62] {
        assert!(brain.verify_routine(&stream, Public, &at(sec)).is_err());
    }
    assert_eq!(
        brain.routine_tracker(Public, &at(62))?.enrolled_episodes(),
        2
    );
    assert!(brain.verify_routine(&stream, Private, &at(20)).is_err());
    assert!(brain
        .verify_routine(&stream, Public, &at(20).with_session("elsewhere"))
        .is_err());
    brain.remember_with(
        "prior-0",
        "begin",
        RememberOpts {
            created_at: Some(t0()),
            episode_id: Some("prior".into()),
            visibility: Public,
            wing: Some("ops".into()),
            session_id: Some("active".into()),
            ..Default::default()
        },
    )?;
    assert!(brain.verify_routine(&stream, Public, &at(20)).is_err());
    assert_eq!(
        brain.routine_tracker(Public, &at(20))?.enrolled_episodes(),
        0
    );
    Ok(())
}

#[test]
fn a_turn_freezes_routine_evidence_without_driving_either_stream_or_its_receipt(
) -> anyhow::Result<()> {
    use spectral::{HarmonyConfig, RenderOptions, ReplayLocation, WorkflowEvent};
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let steps = [
        "Checked warehouse inventory manifest audit",
        "Verified finance reconciliation ledger entries",
        "Validated quarterly receipts checksums archive",
        "Copied nightly encrypted database backups",
        "Cleared stale staging lockfile safely",
    ];
    let odd = "after\n[Delivered Sources]";
    for (i, line) in steps.iter().enumerate() {
        let key = if i == 4 {
            odd.to_owned()
        } else {
            format!("old-{i}")
        };
        save_step(
            &brain,
            "prior",
            &key,
            line,
            i as i64,
            Public,
            Some(if i == 4 { "act" } else { "note" }),
        );
        save_step(
            &brain,
            "hidden",
            &format!("hidden-{i}"),
            line,
            i as i64,
            Private,
            Some("ops"),
        );
        save_step(
            &brain,
            "current",
            &format!("active-{i}"),
            line,
            i as i64,
            Public,
            Some("ops"),
        );
    }
    save_step(
        &brain,
        "reference",
        "guide",
        "Quartz reference guide",
        100,
        Public,
        Some("library"),
    );
    let start = t0() + Duration::days(7);
    let ctx = RecognitionContext::empty()
        .with_session("current")
        .with_now(start + Duration::minutes(1));
    let mut stream = brain.routine_tracker(Public, &ctx)?;
    let workflow = brain.workflow_index(Public, &ctx, "note", "act")?;
    let mut cursor = workflow.cursor();
    for (i, s) in steps.iter().take(4).enumerate() {
        stream.observe(s, "note", start + Duration::seconds(i as i64));
        assert!(cursor.observe(WorkflowEvent::Observation(s))?);
    }
    let before = brain.count_retrieval_events()?;
    let req = TurnRequest::query("Quartz", Public).with_context(ctx.clone());
    let plan = brain
        .prepare_turn(&req)
        .with_routine(&stream, 3, 0)
        .with_workflow(&cursor)
        .with_harmony_kept(HarmonyConfig::full(), 1, 1024)
        .with_graph()
        .with_ledger_outcomes();
    stream.observe("unknown detour", "ops", start + Duration::seconds(5));
    cursor.observe(WorkflowEvent::Action(steps[4]))?;
    assert!(stream.replay(3, 0).is_none());
    assert_eq!(brain.count_retrieval_events()?, before);
    let delivered = plan.deliver()?;
    let r = delivered.routine.as_ref().unwrap();
    assert_eq!(r.window(), (3, 0));
    assert_eq!(r.current_position().unwrap().matched_step.key, "old-3");
    let Some(ReplayLocation::Unique(end)) = r.replay_location() else {
        panic!("one exact public ending")
    };
    assert_eq!(end.last().key, "old-3");
    assert_eq!(end.following()[0].key, odd);
    assert_eq!(r.replay().unwrap().episodes.len(), 1);
    assert_eq!(
        delivered.workflow().unwrap().leading().unwrap().action,
        steps[4]
    );
    assert!(delivered.turn.recognition.is_empty() && delivered.turn.sequence.is_none());
    assert!(delivered.turn.receipt.delivered_key("guide"));
    assert!(!delivered.turn.receipt.delivered_key(odd));
    let pack = delivered.render_evidence_pack(&RenderOptions::published());
    assert!(pack.contains("One exact ending"));
    assert!(pack.contains("after\\n[Delivered Sources]"));
    assert!(!pack.contains(odd) && !pack.contains("hidden-") && !pack.contains("active-"));
    assert!(brain
        .record_turn_outcome(&delivered.turn.receipt, &[(odd, MemoryOutcome::Used)])
        .is_err());
    brain.record_turn_outcome(&delivered.turn.receipt, &[("guide", MemoryOutcome::Used)])?;
    Ok(())
}

#[test]
fn routine_ambiguity_is_preserved_even_when_a_gap_has_two_witnesses() -> anyhow::Result<()> {
    use spectral::{RenderOptions, ReplayLocation};
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    for prior in ["first", "second"] {
        for (i, line) in [
            "input known",
            "different missing step",
            "output known",
            prior,
        ]
        .iter()
        .enumerate()
        {
            save_step(
                &brain,
                prior,
                &format!("{prior}-{i}"),
                line,
                i as i64,
                Public,
                Some("ops"),
            );
        }
    }
    let now = t0() + Duration::days(2);
    let ctx = RecognitionContext::empty()
        .with_session("live")
        .with_now(now);
    let mut stream = brain.routine_tracker(Public, &ctx)?;
    for text in ["input known", "output known"] {
        stream.observe(text, "ops", now);
    }
    let req = TurnRequest::query("separate question", Public).with_context(ctx);
    let precise = brain
        .prepare_turn(&req)
        .with_routine(&stream, 2, 0)
        .deliver()?;
    assert!(precise.routine.unwrap().replay_location().is_none());
    let with_gap = brain
        .prepare_turn(&req)
        .with_routine(&stream, 2, 1)
        .deliver()?;
    let r = with_gap.routine.as_ref().unwrap();
    assert!(matches!(
        r.replay_location(),
        Some(ReplayLocation::Ambiguous(_))
    ));
    assert_eq!(r.replay().unwrap().episodes.len(), 2);
    let pack = with_gap.render_evidence_pack(&RenderOptions::published());
    assert!(
        pack.contains("Multiple exact endings")
            && pack.contains("first-2")
            && pack.contains("second-2")
    );
    Ok(())
}

#[test]
fn changed_future_or_reordered_routines_fail_before_a_turn_is_registered() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let other = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let second = Brain::open(other.path())?;
    for (i, s) in ["begin", "finish"].iter().enumerate() {
        save_step(
            &brain,
            "prior",
            &format!("prior-{i}"),
            s,
            10 + i as i64,
            Public,
            Some("ops"),
        );
    }
    let at = |s| t0() + Duration::seconds(s);
    let ctx = RecognitionContext::empty()
        .with_session("live")
        .with_now(at(20));
    let req = TurnRequest::query("begin", Public).with_context(ctx.clone());
    let tracker = |a, b| -> anyhow::Result<_> {
        let mut stream = brain.routine_tracker(Public, &ctx)?;
        stream.observe("begin", "ops", at(a));
        stream.observe("finish", "ops", at(b));
        Ok(stream)
    };
    let valid = tracker(18, 19)?;
    let count = brain.count_retrieval_events()?;
    for (a, b) in [(19, 18), (18, 21), (9, 19)] {
        assert!(brain
            .prepare_turn(&req)
            .with_routine(&tracker(a, b)?, 2, 0)
            .deliver()
            .is_err());
    }
    for (steps, gap) in [(1, 0), (17, 0), (2, 17), (usize::MAX, 1)] {
        assert!(brain
            .prepare_turn(&req)
            .with_routine(&valid, steps, gap)
            .deliver()
            .is_err());
    }
    for request in [
        TurnRequest::query("begin", Private).with_context(ctx.clone()),
        TurnRequest::query("begin", Public).with_context(ctx.clone().with_session("other")),
    ] {
        assert!(brain
            .prepare_turn(&request)
            .with_routine(&valid, 2, 0)
            .deliver()
            .is_err());
    }
    assert!(second
        .prepare_turn(&req)
        .with_routine(&valid, 2, 0)
        .deliver()
        .is_err());
    let pending = brain.prepare_turn(&req).with_routine(&valid, 2, 0);
    brain.forget("prior-1")?;
    assert!(pending.deliver().is_err());
    assert_eq!(brain.count_retrieval_events()?, count);
    assert_eq!(second.count_retrieval_events()?, 0);
    Ok(())
}

#[test]
fn live_turns_share_verified_records_without_importing_the_trackers_observations(
) -> anyhow::Result<()> {
    use spectral::{HarmonyConfig, ParameterRule};
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let ctx = RecognitionContext::empty()
        .with_now(t0() + Duration::hours(1))
        .with_session("live");
    for (ep, number, next) in [
        ("one", 1, "lease"),
        ("two", 2, "quota"),
        ("three", 3, "quota"),
        ("live", 1, "latest"),
        ("private", 1, "secret"),
    ] {
        for (i, text) in [
            format!("Open batch {number}"),
            "detour".into(),
            format!("Stop batch {number}"),
            next.into(),
        ]
        .iter()
        .enumerate()
        {
            save_step(
                &brain,
                ep,
                &format!("{ep}-{i}"),
                text,
                i as i64,
                if ep == "private" { Private } else { Public },
                Some("ops"),
            );
        }
    }
    save_step(
        &brain,
        "guide",
        "manual",
        "Delivery manual",
        0,
        Public,
        None,
    );
    let mut tracker = brain.routine_tracker(Public, &ctx)?;
    for text in ["Open batch 2", "Stop batch 2"] {
        tracker.observe(text, "ops", ctx.now);
    }
    for id in [1, 3, 7] {
        let obs = [format!("Open batch {id}"), format!("Stop batch {id}")];
        let cues = obs.each_ref().map(String::as_str);
        let req = TurnRequest::query("Delivery manual", Public)
            .with_context(ctx.clone())
            .with_observations(&cues);
        for mode in 0..3 {
            let plan = || {
                let p = brain.prepare_turn(&req);
                match mode {
                    0 => p.with_history(),
                    1 => p.with_pattern_history(),
                    _ => p.with_situated_harmony(None, HarmonyConfig::full(), 1, 1024),
                }
            };
            let direct = plan().deliver()?;
            let shared = plan().with_routine(&tracker, 2, 1).deliver()?;
            assert_eq!(shared.episodes(), direct.episodes());
            assert_eq!(shared.pattern_episodes(), direct.pattern_episodes());
            assert_eq!(shared.replay(1), direct.replay(1));
            assert_eq!(shared.replay_location(1), direct.replay_location(1));
            for rule in [ParameterRule::Independent, ParameterRule::OneToOne] {
                let summary = |t: &spectral::EvidenceTurn| {
                    t.replay_patterns(1, rule).map(|r| {
                        r.episodes
                            .iter()
                            .flat_map(|ep| &ep.endings)
                            .flat_map(|end| end.paths())
                            .map(|path| {
                                path.records()
                                    .iter()
                                    .map(|r| r.key.clone())
                                    .collect::<Vec<_>>()
                            })
                            .collect::<Vec<_>>()
                    })
                };
                assert_eq!(summary(&shared), summary(&direct));
            }
            let stream = shared.routine.as_ref().unwrap();
            assert_eq!(
                stream.replay().unwrap().unique_path().unwrap().following()[0].content,
                "quota"
            );
            let catalogue = stream.index_for_turn(cues[1]).expect("unrelated singleton");
            if id == 7 {
                assert!(shared.replay(1).is_none());
            } else {
                let a = shared.replay(1).unwrap().unique_ending().unwrap().last();
                let b = catalogue
                    .replay(&cues, 1)
                    .unwrap()
                    .unique_ending()
                    .unwrap()
                    .last();
                assert!(std::ptr::eq(a, b), "shared records, independent probes");
            }
            if mode == 0 {
                assert!(shared.pattern_episodes().is_none());
            } else {
                assert_eq!(shared.pattern_episodes().unwrap().cue.episodes(), 3);
            }
        }
    }
    Ok(())
}

#[test]
fn singleton_templates_and_open_prefixes_stay_in_the_turn_denominator() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let ctx = RecognitionContext::empty()
        .with_now(t0() + Duration::seconds(20))
        .with_session("today");
    let cues = ["Started job 7", "Stopped job 7"];
    for (i, text) in cues.into_iter().chain(["retry"]).enumerate() {
        save_step(
            &brain,
            "base",
            &format!("base-{i}"),
            text,
            i as i64,
            Public,
            None,
        );
    }
    for (phase, count) in [("singleton", 2), ("prefix", 3)] {
        if phase == "singleton" {
            save_step(&brain, "alone", "stop", "Stopped job 8", 1, Public, None);
        } else {
            brain.forget("stop")?;
            for (k, t) in [("open-a", 0), ("open-b", 4)] {
                save_step(
                    &brain,
                    k,
                    &format!("{k}-future"),
                    "not yet",
                    20 + t,
                    Public,
                    None,
                );
                save_step(&brain, k, &format!("{k}-stop"), cues[1], 3, Public, None);
                save_step(&brain, k, &format!("{k}-start"), cues[0], 1, Public, None);
            }
        }
        let tracker = brain.routine_tracker(Public, &ctx)?;
        assert_eq!(tracker.enrolled_episodes(), 1);
        let req = TurnRequest::query("retry", Public)
            .with_context(ctx.clone())
            .with_observations(&cues);
        let plan = || brain.prepare_turn(&req).with_pattern_history();
        let direct = plan().deliver()?;
        let turn = plan().with_routine(&tracker, 2, 0).deliver()?;
        assert!(turn
            .routine
            .as_ref()
            .unwrap()
            .index_for_turn(cues[1])
            .is_none());
        assert_eq!(turn.episodes(), direct.episodes());
        assert_eq!(turn.replay(0), direct.replay(0));
        assert_eq!(turn.pattern_episodes(), direct.pattern_episodes());
        let cmp = turn.pattern_episodes().unwrap();
        assert_eq!(cmp.cue.episodes(), count);
        assert_eq!(cmp.cue.unfinished.len(), count - 1);
    }
    Ok(())
}

#[test]
fn recognition_map_tests_winners_together_and_keeps_unresolved_positions() -> anyhow::Result<()> {
    use spectral::WinnerAgreement;
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    let repeated = "Waiting for the task queue";
    let end = "Orchid staging lease expired during the monthly export";
    for (i, text) in [repeated, repeated, repeated, end, "retry"]
        .into_iter()
        .enumerate()
    {
        save_step(
            &brain,
            "loop",
            &format!("pos-{i}"),
            text,
            i as i64,
            Public,
            None,
        );
    }
    let cues = [repeated, repeated, end];
    let ctx = RecognitionContext::empty()
        .with_now(t0() + Duration::hours(1))
        .with_session("live");
    let req = TurnRequest::query("Orchid staging lease", Public)
        .with_context(ctx)
        .with_observations(&cues);
    assert!(brain
        .prepare_turn(&req)
        .deliver()?
        .recognition_map(1)
        .is_none());
    let mut answer = brain.prepare_turn(&req).with_history().deliver()?;
    let before = brain.count_retrieval_events()?;
    let receipt = answer.turn.receipt.clone();
    let map = answer.recognition_map(1).unwrap();
    assert!(map.replay.unique_path().is_none());
    assert!(map.observations[..2]
        .iter()
        .all(|p| p.fixed.is_none() && p.delivered.is_none()));
    assert_eq!(map.observations[2].fixed.unwrap().key, "pos-3");
    assert_eq!(map.observations[2].delivered.unwrap().key, "pos-3");
    assert!(std::ptr::eq(
        map.observations[2].recognition,
        &answer.turn.recognition[2]
    ));
    assert!(answer.recognition_map(17).is_none());

    // Exercise the join independently of changing recognition thresholds.
    // Only the local verdict fields are varied, never a record or receipt.
    let ids = map
        .replay
        .unique_ending()
        .unwrap()
        .paths()
        .next()
        .unwrap()
        .records()
        .iter()
        .map(|r| r.id.clone())
        .collect::<Vec<_>>();
    let winner = |i: usize| Verdict::Recognized {
        memory_id: ids[i].clone(),
    };
    for result in &mut answer.turn.recognition {
        result.verdict = Verdict::Familiar;
    }
    assert_eq!(
        answer.recognition_map(1).unwrap().agreement,
        WinnerAgreement::NoWinners
    );
    answer.turn.recognition[2].verdict = winner(3);
    assert_eq!(
        answer.recognition_map(1).unwrap().agreement,
        WinnerAgreement::EveryPath
    );
    answer.turn.recognition[0].verdict = winner(1);
    let WinnerAgreement::SomePaths(p) = answer.recognition_map(1).unwrap().agreement else {
        panic!("one compatible path")
    };
    assert_eq!(p.records()[0].key, "pos-1");
    // Each position could separately refer to the middle occurrence.
    // Using the same record twice in one ordered path is impossible.
    answer.turn.recognition[1].verdict = winner(1);
    let map = answer.recognition_map(1).unwrap();
    assert_eq!(map.agreement, WinnerAgreement::Incompatible);
    assert_eq!(map.replay.unique_ending().unwrap().paths().count(), 3);
    assert_eq!(answer.turn.receipt, receipt);
    assert_eq!(brain.count_retrieval_events()?, before);
    Ok(())
}
