//! Mixed clipping and relabeling must never promote a reconstructed record.
use chrono::Duration;
use spectral::{
    Brain, FragmentLocation, HarmonyConfig, MemoryOutcome, ParameterRule, RecognitionContext,
    RememberOpts, TurnRequest,
    Visibility::{Private, Public},
};

#[test]
fn verify_the_whole_window_after_a_restart_and_then_forget_a_witness() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let ctx = RecognitionContext::empty().with_session("live");
    {
        let brain = Brain::open(dir.path())?;
        for (episode, label) in [
            ("saved", "7"),
            ("live", "8"),
            ("private", "9"),
            ("linked", "10"),
            ("other", "11"),
        ] {
            let last = if episode == "other" { "12" } else { label };
            for (i, text) in [
                format!("queue job {label} for transfer"),
                "inspected quota".into(),
                format!("job {last} was not renewed"),
                "manual review".into(),
            ]
            .iter()
            .enumerate()
            {
                brain.remember_with(
                    &format!("{episode}-{i}"),
                    text,
                    RememberOpts {
                        visibility: if episode == "private" {
                            Private
                        } else {
                            Public
                        },
                        session_id: (episode == "linked" && i == 1).then(|| "live".to_owned()),
                        episode_id: Some(episode.into()),
                        created_at: Some(ctx.now - Duration::seconds(60 - i as i64)),
                        ..Default::default()
                    },
                )?;
            }
        }
        brain.remember_with(
            "guide",
            "Zircon handbook",
            RememberOpts {
                visibility: Public,
                created_at: Some(ctx.now - Duration::seconds(3)),
                ..Default::default()
            },
        )?;
    }
    let brain = Brain::open(dir.path())?;
    let cues = ["queue job 42", "job 42 renewed"];
    let req = TurnRequest::query("Zircon handbook", Public)
        .with_observations(&cues)
        .with_context(ctx.clone());
    let tracker = brain.routine_tracker(Public, &ctx)?;
    let plan = || {
        brain
            .prepare_turn(&req)
            .with_situated_harmony(None, HarmonyConfig::full(), 1, 1024)
    };
    let plain = plan().deliver()?;
    let turn = plan().with_routine(&tracker, 2, 1).deliver()?;
    assert!(plain.pattern_fragment_location(1).is_none());
    assert_eq!(
        turn.turn.receipt.delivery_digest,
        plain.turn.receipt.delivery_digest
    );
    assert_eq!(turn.harmony, plain.harmony);
    assert!(turn.fragment_location(1).is_none());
    assert!(turn.replay_patterns(1, ParameterRule::OneToOne).is_none());
    assert!(turn.pattern_fragment_location(0).is_none());
    let before = brain.count_retrieval_events()?;
    let Some(FragmentLocation::Unique(r)) = turn.pattern_fragment_location(1) else {
        panic!("one public run")
    };
    let path = r.unique_path().unwrap();
    assert!(!path.exact);
    assert_eq!(
        path.matched().last().unwrap().content,
        "job 7 was not renewed"
    );
    assert_eq!(
        path.variations[1].parameter_diffs,
        vec![("42".into(), "7".into())]
    );
    assert_eq!(path.following()[0].key, "saved-3");
    assert_eq!(turn.replay_pattern_fragments(1).unwrap().episodes.len(), 1);
    assert_eq!(before, brain.count_retrieval_events()?);
    assert!(brain
        .record_turn_outcome(&turn.turn.receipt, &[("saved-2", MemoryOutcome::Used)])
        .is_err());
    brain.record_turn_outcome(&turn.turn.receipt, &[("guide", MemoryOutcome::Used)])?;
    brain.forget("saved-2")?;
    assert!(plan().with_routine(&tracker, 2, 1).deliver().is_err());
    let fresh = brain.routine_tracker(Public, &ctx)?;
    assert!(plan()
        .with_routine(&fresh, 2, 1)
        .deliver()?
        .pattern_fragment_location(1)
        .is_none());
    Ok(())
}
