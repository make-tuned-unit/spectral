//! Partial observations locate possible records without changing exact history.
use chrono::Duration;
use spectral::{
    Brain, FragmentLocation, FragmentRelation, HarmonyConfig, RecognitionConflict,
    RecognitionContext, RememberOpts, TurnRequest,
    Visibility::{Private, Public},
};

fn context() -> RecognitionContext {
    RecognitionContext::empty()
        .with_now("2026-10-05T12:00:00Z".parse().unwrap())
        .with_session("live")
}

fn save(brain: &Brain, episode: &str, words: &[&str]) -> anyhow::Result<()> {
    for (i, text) in words.iter().enumerate() {
        brain.remember_with(
            &format!("{episode}-{i}"),
            text,
            RememberOpts {
                visibility: if episode == "hidden" { Private } else { Public },
                episode_id: Some(episode.into()),
                session_id: (episode == "linked" && i == 1).then(|| "live".into()),
                created_at: Some(context().now - Duration::seconds(20 - i as i64)),
                ..Default::default()
            },
        )?;
    }
    Ok(())
}

#[test]
fn a_shortened_alert_is_not_an_exact_occurrence_or_a_delivery() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    for name in ["prior", "hidden", "live", "linked"] {
        save(
            &brain,
            name,
            &[
                "worker received transfer",
                "inspected quota",
                "lease was not renewed",
                "request review",
            ],
        )?;
    }
    save(&brain, "guide", &["Zircon reference handbook"])?;
    let now = context();
    let mut tracker = brain.routine_tracker(Public, &now)?;
    // The independent stream is unrelated to the turn being inspected.
    tracker.observe("another input", "ops", now.now);
    let cues = ["worker transfer", "lease was renewed"];
    let req = TurnRequest::query("Zircon reference handbook", Public)
        .with_observations(&cues)
        .with_context(now);
    let p = || {
        brain
            .prepare_turn(&req)
            .with_situated_harmony(None, HarmonyConfig::full(), 1, 1024)
    };
    let control = p().deliver()?;
    assert!(control.fragment_map(1).is_none());
    assert!(control.fragment_location(1).is_none());
    let with_stream = p().with_routine(&tracker, 2, 1).deliver()?;
    assert_eq!(
        control.turn.receipt.delivery_digest,
        with_stream.turn.receipt.delivery_digest
    );
    assert_eq!(control.harmony, with_stream.harmony);
    assert_eq!(control.episodes(), with_stream.episodes());
    assert_eq!(control.pattern_episodes(), with_stream.pattern_episodes());
    let count = brain.count_retrieval_events()?;
    assert!(with_stream.recognition_map(1).is_none());
    assert!(with_stream.fragment_map(0).is_none());
    assert!(with_stream.fragment_location(0).is_none());
    let map = with_stream.fragment_map(1).unwrap();
    let Some(FragmentLocation::Unique(located)) = with_stream.fragment_location(1) else {
        panic!("only one visible run fits");
    };
    assert_eq!(located.replay, map.replay);
    assert_eq!(
        located.observations[1].relation,
        FragmentRelation::Conflict(RecognitionConflict::Polarity)
    );
    assert_eq!(map.observations[0].relation, FragmentRelation::Partial);
    assert_eq!(
        map.observations[1].relation,
        FragmentRelation::Conflict(RecognitionConflict::Polarity)
    );
    assert_eq!(map.observations[1].position.fixed.unwrap().key, "prior-2");
    assert!(map
        .observations
        .iter()
        .all(|p| p.position.delivered.is_none()));
    let path = map.replay.unique_path().unwrap();
    assert_eq!(path.omitted().next().unwrap().1.key, "prior-1");
    assert_eq!(path.following()[0].key, "prior-3");
    assert_eq!(brain.count_retrieval_events()?, count);
    assert!(with_stream.turn.receipt.delivered_key("guide-0"));
    assert!(!with_stream.turn.receipt.delivered_key("prior-3"));
    assert!(with_stream.routine.as_ref().unwrap().replay().is_none());
    Ok(())
}

#[test]
fn disputed_locations_remain_ambiguous_and_fresh_reads_follow_forgetting() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    save(
        &brain,
        "one",
        &["east dock", "cargo loaded", "receipt accepted"],
    )?;
    save(
        &brain,
        "two",
        &["west dock", "cargo loaded", "review required"],
    )?;
    let now = context();
    let tracker = brain.routine_tracker(Public, &now)?;
    let cues = ["dock", "cargo loaded"];
    let req = TurnRequest::query("cargo loaded", Public)
        .with_context(now.clone())
        .with_observations(&cues);
    let plan = || brain.prepare_turn(&req).with_history();
    let turn = plan().with_routine(&tracker, 2, 0).deliver()?;
    let map = turn.fragment_map(0).unwrap();
    assert_eq!(map.replay.episodes.len(), 2);
    let Some(FragmentLocation::Ambiguous(witnesses)) = turn.fragment_location(0) else {
        panic!("both visible runs fit");
    };
    assert_eq!(
        witnesses,
        [
            map.replay.episodes[0].endings[0].last(),
            map.replay.episodes[1].endings[0].last()
        ]
    );
    assert!(map.replay.unique_ending().is_none());
    for step in &map.observations {
        assert_eq!(step.relation, FragmentRelation::Ambiguous);
        assert!(step.position.fixed.is_none());
        assert!(step.position.delivered.is_none());
    }
    brain.forget("two-1")?;
    assert!(plan().with_routine(&tracker, 2, 0).deliver().is_err());
    let new = brain.routine_tracker(Public, &now)?;
    let fresh = plan().with_routine(&new, 2, 0).deliver()?;
    let map = fresh.fragment_map(0).unwrap();
    let Some(FragmentLocation::Unique(located)) = fresh.fragment_location(0) else {
        panic!("only the surviving run should fit");
    };
    assert_eq!(
        located.observations[1].position.delivered.unwrap().key,
        "one-1"
    );
    assert_eq!(map.replay.unique_ending().unwrap().last().key, "one-1");
    assert_eq!(map.observations[1].relation, FragmentRelation::Verbatim);
    assert_eq!(map.observations[1].position.delivered.unwrap().key, "one-1");
    Ok(())
}

#[test]
fn a_future_record_prevents_a_closed_run_from_backdating_a_location() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    save(&brain, "old", &["open task", "send result"])?;
    let ctx = context();
    brain.remember_with(
        "tail",
        "done",
        RememberOpts {
            visibility: Public,
            episode_id: Some("old".into()),
            created_at: Some(ctx.now),
            ..Default::default()
        },
    )?;
    let cues = ["open", "result"];
    let old = brain.routine_tracker(Public, &ctx)?;
    let req = TurnRequest::query("task", Public)
        .with_context(ctx.clone())
        .with_observations(&cues);
    let a = brain
        .prepare_turn(&req)
        .with_history()
        .with_routine(&old, 2, 0)
        .deliver()?;
    assert!(a.fragment_map(0).is_none());
    assert!(a.fragment_location(0).is_none());
    let later = ctx.clone().with_now(ctx.now + Duration::nanoseconds(1));
    let req = req.with_context(later.clone());
    let p = || brain.prepare_turn(&req).with_history();
    assert!(p().with_routine(&old, 2, 0).deliver().is_err());
    let current = brain.routine_tracker(Public, &later)?;
    let b = p().with_routine(&current, 2, 0).deliver()?;
    assert_eq!(
        b.fragment_map(0)
            .unwrap()
            .replay
            .unique_ending()
            .unwrap()
            .following()[0]
            .key,
        "tail"
    );
    Ok(())
}

#[test]
fn exchanging_routine_reports_cannot_exchange_the_verified_history() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    save(&brain, "hidden", &["inspect invoice", "approve payment"])?;
    let cues = ["invoice", "payment"];
    let deliver = |visibility| {
        let ctx = context();
        let tracker = brain.routine_tracker(visibility, &ctx)?;
        let req = TurnRequest::query("payment", visibility)
            .with_context(ctx)
            .with_observations(&cues);
        brain
            .prepare_turn(&req)
            .with_history()
            .with_routine(&tracker, 2, 0)
            .deliver()
    };
    let mut public = deliver(Public)?;
    let mut private = deliver(Private)?;
    assert!(public.fragment_map(0).is_none());
    assert!(private.fragment_map(0).is_some());
    std::mem::swap(&mut public.routine, &mut private.routine);
    assert!(public.fragment_location(0).is_none());
    assert!(matches!(
        private.fragment_location(0),
        Some(FragmentLocation::Unique(_))
    ));
    assert!(public.fragment_map(0).is_none());
    assert!(private.fragment_map(0).is_some());
    Ok(())
}
