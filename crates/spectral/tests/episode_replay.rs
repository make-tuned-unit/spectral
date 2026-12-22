//! Ordered re-entry shares the same scoped history as an agent turn.
use chrono::{DateTime, Duration, Utc};
use spectral::{
    Brain, MemoryOutcome, RecognitionContext, RememberOpts, ReplayLocation, ReplayOutcome,
    TurnRequest,
    Visibility::{self, Private, Public},
};
use tempfile::tempdir;

fn base() -> DateTime<Utc> {
    "2024-01-01T00:00:00Z".parse().unwrap()
}

fn ctx() -> RecognitionContext {
    RecognitionContext::empty()
        .with_session("live")
        .with_now(base() + Duration::days(1))
}

fn put(
    brain: &Brain,
    ep: &str,
    key: &str,
    text: &str,
    time: i64,
    scope: Visibility,
    session: Option<&str>,
) -> anyhow::Result<()> {
    brain.remember_with(
        key,
        text,
        RememberOpts {
            episode_id: Some(ep.to_owned()),
            session_id: session.map(str::to_owned),
            created_at: Some(base() + Duration::seconds(time)),
            visibility: scope,
            ..Default::default()
        },
    )?;
    Ok(())
}

fn save(brain: &Brain, ep: &str, steps: &[&str]) -> anyhow::Result<()> {
    for (i, text) in steps.iter().enumerate().rev() {
        put(
            brain,
            ep,
            &format!("{ep}-{i}"),
            text,
            i as i64,
            Public,
            None,
        )?;
    }
    Ok(())
}

#[test]
fn ordered_reentry_after_restart_keeps_reconstruction_out_of_the_receipt() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let cues = ["queue opened", "lease expired", "retry stopped"];
    {
        let brain = Brain::open(dir.path())?;
        save(
            &brain,
            "old",
            &[
                "outside",
                cues[0],
                "worker asleep",
                "clock advanced",
                cues[1],
                "retry requested",
                cues[2],
                "queue emptied",
            ],
        )?;
        save(
            &brain,
            "decoy",
            &[cues[1], cues[0], cues[2], "lock cleared"],
        )?;
        put(
            &brain,
            "notes",
            "manual",
            "quartz940 manual",
            0,
            Public,
            None,
        )?;
    }
    let brain = Brain::open(dir.path())?;
    let history = brain.episode_index(Public, &ctx())?;
    assert!(history.replay(&cues, 2).is_none());
    let replay = history.replay(&cues, 3).unwrap();
    assert!(replay.majority().is_none());
    let path = replay.unique_path().unwrap();
    assert_eq!(path.records().len(), 6);
    assert_eq!(
        path.matched()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>(),
        cues
    );
    assert_eq!(
        path.omitted()
            .map(|(i, m)| (i, m.key.as_str()))
            .collect::<Vec<_>>(),
        [(1, "old-2"), (1, "old-3"), (2, "old-5")]
    );
    assert_eq!(path.following()[0].content, "queue emptied");
    let inspected = brain.inspect_episodes(&cues, Public, &ctx())?;
    assert_eq!(inspected.replay(3).unwrap(), replay);
    let location = Some(ReplayLocation::Unique(replay.unique_ending().unwrap()));
    assert_eq!(inspected.replay_location(3), location);
    assert!(inspected.replay_location(2).is_none());
    assert!(history.replay_location(&cues, usize::MAX).is_none());

    let q = TurnRequest::query("quartz940", Public)
        .with_context(ctx())
        .with_observations(&cues);
    let docs = brain.document_index(Public)?;
    let turn = brain
        .prepare_turn(&q)
        .with_responses(&docs, 1)
        .with_history()
        .deliver()?;
    assert_eq!(turn.replay(3).unwrap(), replay);
    assert!(turn.turn.receipt.delivered_key("manual"));
    for key in ["old-2", "old-3", "old-5", "old-7"] {
        assert!(!turn.turn.receipt.delivered_key(key));
        assert!(brain
            .record_turn_outcome(&turn.turn.receipt, &[(key, MemoryOutcome::Used)])
            .is_err());
    }
    brain.forget("old-4")?;
    assert!(brain
        .inspect_episodes(&cues, Public, &ctx())?
        .replay(3)
        .is_none());
    // The prior inspection is an explicit snapshot, like the delivery.
    assert_eq!(turn.replay(3).unwrap(), replay);
    assert_eq!(turn.replay_location(3), location);
    Ok(())
}

#[test]
fn loops_keep_all_endings_without_manufacturing_independent_votes() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let brain = Brain::open(dir.path())?;
    let cues = ["prepare", "stop"];
    let round = ["prepare", "pause", "stop", "reset"];
    save(&brain, "a", &round.repeat(4))?;
    save(&brain, "b", &round)?;
    save(
        &brain,
        "c",
        &["prepare", "stop", "reset", "prepare", "stop", "repair"],
    )?;
    save(
        &brain,
        "d",
        &["prepare", "stop", "reset", "prepare", "stop"],
    )?;
    let history = brain.episode_index(Public, &ctx())?;
    let found = history.replay(&cues, 1).unwrap();
    assert_eq!(found.episodes.len(), 4);
    assert_eq!(found.branches, [("reset", 2)]);
    assert_eq!(found.episodes[0].endings.len(), 4);
    let loop_ends = &found.episodes[0].endings;
    assert_eq!(
        history.replay_location(&cues, 1),
        Some(ReplayLocation::Ambiguous([loop_ends[0], loop_ends[1]]))
    );
    assert_eq!(found.episodes[2].outcome, ReplayOutcome::Conflict);
    assert_eq!(found.episodes[3].outcome, ReplayOutcome::Unfinished);
    assert!(found.unique_ending().is_none() && found.majority().is_none());
    save(&brain, "e", &round)?;
    let new = brain.episode_index(Public, &ctx())?;
    assert_eq!(new.replay(&cues, 1).unwrap().majority(), Some(("reset", 3)));
    Ok(())
}

#[test]
fn a_unique_ending_need_not_have_a_unique_gap() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let brain = Brain::open(dir.path())?;
    save(
        &brain,
        "repeat",
        &["open", "check", "check", "check", "alert", "recover"],
    )?;
    let cues = ["open", "check", "alert"];
    let evidence = brain.inspect_episodes(&cues, Public, &ctx())?;
    let r = evidence.replay(2).unwrap();
    assert!(r.unique_path().is_none());
    let end = r.unique_ending().unwrap();
    assert_eq!(end.last().key, "repeat-4");
    assert_eq!(
        evidence.replay_location(2),
        Some(ReplayLocation::Unique(end))
    );
    assert_eq!(end.following()[0].key, "repeat-5");
    let choices: Vec<_> = end
        .paths()
        .map(|p| p.matched().nth(1).unwrap().key.as_str())
        .collect();
    assert_eq!(choices, ["repeat-1", "repeat-2", "repeat-3"]);
    Ok(())
}

#[test]
fn ambiguous_clocks_future_sessions_and_hidden_cues_cannot_support_replay() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let brain = Brain::open(dir.path())?;
    let cues = ["arrive", "wait", "leave"];
    for ep in ["private", "live", "session", "tied", "future"] {
        for (i, cue) in cues.iter().enumerate() {
            put(
                &brain,
                ep,
                &format!("{ep}-{i}"),
                cue,
                i as i64,
                if ep == "private" && i == 1 {
                    Private
                } else {
                    Public
                },
                (ep == "session" && i == 0).then_some("live"),
            )?;
        }
    }
    put(&brain, "tied", "other", "concurrent", 1, Public, None)?;
    put(&brain, "future", "later", "outside", 86400, Public, None)?;
    assert!(brain
        .episode_index(Public, &ctx())?
        .replay(&cues, 16)
        .is_none());
    assert!(brain
        .inspect_episodes(&cues, Public, &ctx())?
        .replay(16)
        .is_none());
    let h = brain.episode_index(Private, &ctx())?;
    let p = h.replay(&cues, 16).unwrap().unique_path().unwrap();
    assert_eq!(p.matched().nth(1).unwrap().key, "private-1");
    assert!(p.omitted().next().is_none());
    Ok(())
}

#[test]
fn shared_following_stops_at_a_difference_or_an_unfinished_run() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let brain = Brain::open(dir.path())?;
    let cues = ["meter stopped", "retry"];
    for (ep, result) in [("a", "started"), ("b", "failed")] {
        save(
            &brain,
            ep,
            &[cues[0], ep, cues[1], "reconnect", "probe", result, "log"],
        )?;
    }
    let idx = brain.episode_index(Public, &ctx())?;
    let found = idx.replay(&cues, 1).unwrap();
    assert!(found.unique_ending().is_none());
    assert_eq!(
        found.common_following().collect::<Vec<_>>(),
        ["reconnect", "probe"]
    );
    save(&brain, "c", &[cues[0], "pause", cues[1], "reconnect"])?;
    let updated = brain.episode_index(Public, &ctx())?;
    assert_eq!(
        updated
            .replay(&cues, 1)
            .unwrap()
            .common_following()
            .collect::<Vec<_>>(),
        ["reconnect"]
    );
    save(&brain, "d", &cues)?;
    let final_idx = brain.episode_index(Public, &ctx())?;
    let result = final_idx.replay(&cues, 1).unwrap();
    assert_eq!(result.majority(), Some(("reconnect", 3)));
    assert!(result.common_following().next().is_none());
    Ok(())
}

#[test]
fn the_check_is_a_record_at_an_exact_offset_and_never_an_assumed_answer() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let brain = Brain::open(dir.path())?;
    for (ep, location, following) in [
        ("one", "staging", "clear lock"),
        ("two", "staging", "clear lock"),
        ("three", "archive", "add storage"),
    ] {
        save(
            &brain,
            ep,
            &["begin", location, "accepted", "stalled", following],
        )?;
    }
    let cues = ["begin", "accepted", "stalled"];
    let evidence = brain.inspect_episodes(&cues, Public, &ctx())?;
    let before = evidence.replay(1).unwrap();
    assert_eq!(before.majority(), Some(("clear lock", 2)));
    assert!(before.common_following().next().is_none());
    let ask = before.next_check().unwrap();
    assert_eq!(
        (ask.steps_back, ask.alternatives, ask.worst_remaining),
        (2, 2, 1)
    );
    assert_eq!(
        ask.choices
            .iter()
            .map(|a| (a.witness.content.as_str(), a.endings, a.remaining))
            .collect::<Vec<_>>(),
        [("archive", 1, 1), ("staging", 2, 1)]
    );
    for (steps, text) in [
        (0, "stalled"),
        (1, "archive"),
        (2, "Archive"),
        (2, "unknown"),
        (2, " "),
        (usize::MAX, "begin"),
    ] {
        assert!(before.confirm_prior(steps, text).is_none());
    }
    let checked = before.confirm_prior(ask.steps_back, "archive").unwrap();
    assert_eq!(checked.checks, [(2, "archive")]);
    assert_eq!(
        checked.unique_ending().unwrap().prior(2).unwrap().key,
        "three-1"
    );
    assert_eq!(checked.common_following().next(), Some("add storage"));
    assert!(checked.majority().is_none());
    assert!(checked.next_check().is_none());
    assert!(checked.confirm_prior(2, "staging").is_none());
    assert_eq!(checked.confirm_prior(2, "archive").unwrap(), checked);
    assert_eq!(
        before.confirm_prior(2, "staging").unwrap().majority(),
        Some(("clear lock", 2))
    );
    assert_eq!(before, evidence.replay(1).unwrap());
    assert!(before.checks.is_empty());
    Ok(())
}

#[test]
fn one_loop_can_supply_several_choices_and_only_one_vote() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let brain = Brain::open(dir.path())?;
    save(
        &brain,
        "loop",
        &[
            "start", "green", "stop", "saved", "start", "red", "stop", "aborted", "start", "green",
            "stop", "saved",
        ],
    )?;
    let idx = brain.episode_index(Public, &ctx())?;
    let r = idx.replay(&["start", "stop"], 1).unwrap();
    assert_eq!(r.episodes.len(), 1);
    assert!(r.branches.is_empty());
    let ask = r.next_check().unwrap();
    assert_eq!(ask.steps_back, 1);
    let left = r.confirm_prior(1, "green").unwrap();
    assert_eq!(left.branches, [("saved", 1)]);
    assert!(left.majority().is_none() && left.unique_ending().is_none());
    assert_eq!(left.common_following().collect::<Vec<_>>(), ["saved"]);
    assert_eq!(
        r.confirm_prior(1, "red").unwrap().common_following().next(),
        Some("aborted")
    );
    Ok(())
}

#[test]
fn a_check_outside_any_span_or_with_no_guaranteed_gain_is_not_proposed() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let brain = Brain::open(dir.path())?;
    for (ep, before, after) in [
        ("p", "green", "go"),
        ("q", "green", "wait"),
        ("r", "blue", "go"),
    ] {
        save(&brain, ep, &[ep, "start", before, "stop", after])?;
    }
    let idx = brain.episode_index(Public, &ctx())?;
    let r = idx.replay(&["start", "stop"], 1).unwrap();
    assert!(r.next_check().is_none());
    assert!(r.confirm_prior(3, "p").is_none());
    // An observed fact can still help, even with no worst-case guarantee.
    assert_eq!(
        r.confirm_prior(1, "blue")
            .unwrap()
            .common_following()
            .next(),
        Some("go")
    );
    assert!(r
        .confirm_prior(1, "green")
        .unwrap()
        .common_following()
        .next()
        .is_none());
    Ok(())
}

#[test]
fn consistent_relabeling_survives_restart_without_use_credit() -> anyhow::Result<()> {
    use spectral::ParameterRule::{Independent, OneToOne};
    let dir = tempdir()?;
    let cues = ["Claimed worker-17", "Released worker-17"];
    {
        let brain = Brain::open(dir.path())?;
        save(
            &brain,
            "same",
            &[
                "Claimed worker-8",
                "leased worker-11",
                "Released worker-8",
                "check lease 8",
            ],
        )?;
        save(
            &brain,
            "switch",
            &["Claimed worker-9", "Released worker-10", "check quota"],
        )?;
        save(
            &brain,
            "manual",
            &["Claimed worker-<num>", "Released worker-<num>", "example"],
        )?;
        save(
            &brain,
            "live",
            &["Claimed worker-2", "Released worker-2", "repeated live"],
        )?;
        save(
            &brain,
            "other",
            &["Claimed worker-3", "Released worker-3", "repeated session"],
        )?;
        put(
            &brain,
            "other",
            "active-edit",
            "touch",
            4,
            Public,
            Some("live"),
        )?;
        for (i, text) in ["Claimed worker-1", "Released worker-1", "sensitive"]
            .iter()
            .enumerate()
        {
            put(
                &brain,
                "private",
                &format!("secret-{i}"),
                text,
                i as i64,
                Private,
                None,
            )?;
        }
        put(
            &brain,
            "notes",
            "manual-note",
            "quartz940 manual",
            0,
            Public,
            None,
        )?;
    }
    let brain = Brain::open(dir.path())?;
    let evidence = brain.inspect_episodes(&cues, Public, &ctx())?;
    assert!(evidence.replay(16).is_none());
    let loose = evidence.replay_patterns(1, Independent).unwrap();
    assert_eq!(loose.episodes.len(), 2);
    assert!(loose.unique_ending().is_none());
    assert!(evidence.replay_patterns(0, OneToOne).is_none());
    let bound = evidence.replay_patterns(1, OneToOne).unwrap();
    let path = bound.unique_path().unwrap();
    assert!(!path.exact);
    assert_eq!(path.variations.len(), 2);
    for (i, delta) in path.variations.iter().enumerate() {
        assert_eq!(delta.step, i);
        assert_eq!(delta.parameter_diffs, [("17".into(), "8".into())]);
    }
    assert_eq!(path.omitted().next().unwrap().1.key, "same-1");
    assert_eq!(path.following()[0].content, "check lease 8");
    assert!(!format!("{bound:?}").contains("secret"));
    assert_eq!(
        brain
            .episode_index(Private, &ctx())?
            .replay_patterns(&cues, 1, OneToOne)
            .unwrap()
            .episodes
            .len(),
        2
    );
    let switch = ["Claimed worker-17", "Released worker-28"];
    let chosen = brain
        .inspect_episodes(&switch, Public, &ctx())?
        .replay_patterns(1, OneToOne)
        .unwrap()
        .unique_path()
        .unwrap()
        .following()[0]
        .key
        .clone();
    assert_eq!(chosen, "switch-2");
    let q = TurnRequest::query("quartz940", Public)
        .with_context(ctx())
        .with_observations(&cues);
    let docs = brain.document_index(Public)?;
    let exact_only = brain
        .prepare_turn(&q)
        .with_responses(&docs, 1)
        .with_history()
        .deliver()?;
    assert!(exact_only.replay_patterns(1, OneToOne).is_none());
    let turn = brain
        .prepare_turn(&q)
        .with_responses(&docs, 1)
        .with_pattern_history()
        .deliver()?;
    assert!(turn.turn.receipt.delivered_key("manual-note"));
    let observed = turn.replay_patterns(1, OneToOne).unwrap();
    assert_eq!(observed.unique_path().unwrap(), path);
    assert!(turn.replay(1).is_none());
    for key in [
        "same-0", "same-1", "same-2", "same-3", "secret-0", "manual-1", "other-0",
    ] {
        assert!(!turn.turn.receipt.delivered_key(key));
        assert!(brain
            .record_turn_outcome(&turn.turn.receipt, &[(key, MemoryOutcome::Used)])
            .is_err());
    }
    brain.forget("same-2")?;
    assert!(brain
        .inspect_episodes(&cues, Public, &ctx())?
        .replay_patterns(1, OneToOne)
        .is_none());
    assert_eq!(
        turn.replay_patterns(1, OneToOne)
            .unwrap()
            .unique_path()
            .unwrap(),
        path
    );
    Ok(())
}

#[test]
fn structural_votes_agree_on_actual_following_text_or_abstain() -> anyhow::Result<()> {
    use spectral::ParameterRule::OneToOne;
    let dir = tempdir()?;
    let brain = Brain::open(dir.path())?;
    let cues = ["Pick rack-7", "Open rack-7"];
    let actions = ["Pick rack-2", "Open rack-2", "reset"];
    save(&brain, "a", &actions.repeat(5))?;
    save(&brain, "b", &["pick rack-4", "open rack-4", "reset"])?;
    save(
        &brain,
        "c",
        &[
            "pick rack-3",
            "open rack-3",
            "retry 3",
            "pick rack-4",
            "open rack-4",
            "retry 4",
        ],
    )?;
    save(
        &brain,
        "d",
        &[
            "pick rack-5",
            "open rack-5",
            "reset",
            "pick rack-6",
            "open rack-6",
        ],
    )?;
    let idx = brain.episode_index(Public, &ctx())?;
    let found = idx.replay_patterns(&cues, 0, OneToOne).unwrap();
    assert_eq!(found.episodes.len(), 4);
    assert_eq!(found.branches, [("reset", 2)]);
    assert_eq!(found.episodes[0].endings.len(), 5);
    assert_eq!(found.episodes[2].outcome, ReplayOutcome::Conflict);
    assert_eq!(found.episodes[3].outcome, ReplayOutcome::Unfinished);
    assert!(found.majority().is_none());
    save(&brain, "e", &["Pick rack-7", "Open rack-7", "reset"])?;
    let idx = brain.episode_index(Public, &ctx())?;
    let found = idx.replay_patterns(&cues, 0, OneToOne).unwrap();
    assert_eq!(found.majority(), Some(("reset", 3)));
    assert!(found.episodes[4].endings[0].unique_path().unwrap().exact);
    assert_eq!(idx.replay(&cues, 0).unwrap().episodes.len(), 1);
    Ok(())
}
