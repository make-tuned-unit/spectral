use chrono::{Duration, Utc};
use spectral::{
    Brain, RecognitionContext, RememberOpts,
    Visibility::{self, Private, Public},
};
use tempfile::tempdir;

fn save(
    brain: &Brain,
    episode: &str,
    key: &str,
    text: &str,
    time: i64,
    scope: Visibility,
    session: Option<&str>,
) {
    let base = "2025-01-01T00:00:00Z"
        .parse::<chrono::DateTime<Utc>>()
        .unwrap();
    brain
        .remember_with(
            key,
            text,
            RememberOpts {
                episode_id: Some(episode.into()),
                created_at: Some(base + Duration::microseconds(time)),
                session_id: session.map(str::to_string),
                visibility: scope,
                ..Default::default()
            },
        )
        .unwrap();
}

fn run(brain: &Brain, ep: &str, events: &str) {
    for (i, ch) in events.char_indices().rev() {
        save(
            brain,
            ep,
            &format!("{ep}-{i}"),
            &ch.to_string(),
            10 * i as i64,
            Public,
            None,
        );
    }
}

fn clock() -> RecognitionContext {
    RecognitionContext::empty()
        .with_session("live")
        .with_now("2025-01-02T00:00:00Z".parse().unwrap())
}

#[test]
fn preceding_context_can_reverse_the_majority_without_naming_a_unique_episode() -> anyhow::Result<()>
{
    let tmp = tempdir()?;
    let brain = Brain::open(tmp.path())?;
    for (i, trace) in ["abcm", "abcm", "abcn", "xycz", "xycz", "xycz", "xycz"]
        .iter()
        .enumerate()
    {
        run(&brain, &format!("r{i}"), trace);
    }
    let history = brain.episode_index(Public, &clock())?;
    let result = history.compare(&["unseen", "a", "b", "c"]).unwrap();
    assert_eq!(result.cue.episodes(), 7);
    assert_eq!(result.cue.majority().unwrap().content, "z");
    let repeated = result.sequence.unwrap();
    assert_eq!(repeated.matched_steps, 3);
    assert_eq!(repeated.episodes(), 3);
    let sources = repeated.majority().unwrap();
    assert_eq!(sources.content, "m");
    assert_eq!(sources.witnesses.len(), 2);
    for (i, w) in sources.witnesses.iter().enumerate() {
        assert_eq!(w.next.key, format!("r{i}-3"));
        assert_eq!(w.matched[0].key, format!("r{i}-0"));
        assert_eq!(w.matched[2].key, format!("r{i}-2"));
    }
    assert_eq!(repeated.branches[1].witnesses[0].next.key, "r2-3");
    assert!(brain
        .recognize_sequence(&["a", "b", "c"], Public, &clock(), 1)?
        .is_none());
    Ok(())
}

#[test]
fn a_loop_is_one_vote_and_ambiguous_or_censored_runs_stay_in_the_denominator() -> anyhow::Result<()>
{
    let tmp = tempdir()?;
    let brain = Brain::open(tmp.path())?;
    for (ep, text) in [
        ("a", "abmabmabm"),
        ("b", "abm"),
        ("c", "abnabm"),
        ("d", "abmab"),
    ] {
        run(&brain, ep, text);
    }
    let history = brain.episode_index(Public, &clock())?;
    let profile = history.compare(&["a", "b"]).unwrap().sequence.unwrap();
    assert_eq!(profile.episodes(), 4);
    assert_eq!(profile.branches[0].witnesses.len(), 2);
    assert_eq!(profile.conflicts.len(), 1);
    assert_eq!(profile.conflicts[0][0].next.key, "c-2");
    assert_eq!(profile.conflicts[0][1].next.key, "c-5");
    assert_eq!(profile.unfinished[0][0].key, "d-3");
    assert!(profile.majority().is_none());
    assert!(
        history
            .compare(&["m", "a", "b", "m", "a", "b"])
            .unwrap()
            .sequence
            .unwrap()
            .matched_steps
            < 6
    );
    Ok(())
}

#[test]
fn a_shorter_consensus_never_overrides_a_more_specific_split() -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let brain = Brain::open(tmp.path())?;
    for (ep, text) in [("1", "sabx"), ("2", "saby"), ("3", "tabx"), ("4", "uabx")] {
        run(&brain, ep, text);
    }
    let index = brain.episode_index(Public, &clock())?;
    let comparison = index.compare(&["s", "a", "b"]).unwrap();
    assert_eq!(comparison.cue.majority().unwrap().content, "x");
    let specific = comparison.sequence.unwrap();
    assert_eq!(specific.matched_steps, 3);
    assert_eq!(specific.episodes(), 2);
    assert!(specific.majority().is_none());
    assert_eq!(
        specific.check_follow_up("y").unwrap().basis,
        spectral::FollowUpBasis::NoMajority
    );
    assert_eq!(specific.branches[0].content, "x");
    assert_eq!(specific.branches[1].content, "y");
    assert!(index.compare(&["a", "s", "b"]).unwrap().sequence.is_none());
    assert!(index.compare(&["s"]).unwrap().sequence.is_none());
    for invalid in [&[][..], &[" "; 1], &["b"; 17], &["B"], &["b "]] {
        assert!(index.compare(invalid).is_none());
    }
    Ok(())
}

#[test]
fn scope_precedes_alignment_and_eligibility_includes_the_entire_visible_episode(
) -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let brain = Brain::open(tmp.path())?;
    run(&brain, "1", "abm");
    run(&brain, "2", "abm");
    let before = brain.episode_index(Public, &clock())?;
    save(&brain, "1", "hidden", "x", 15, Private, Some("live"));
    save(&brain, "2", "later-hidden", "x", 86400000000, Private, None);
    run(&brain, "live", "abn");
    for ep in ["current", "tie", "future"] {
        run(&brain, ep, "abn");
    }
    save(&brain, "current", "final", "x", 40, Public, Some("live"));
    save(&brain, "tie", "tied", "x", 20, Public, None);
    save(&brain, "future", "future", "x", 86400000000, Public, None);
    let after = brain.episode_index(Public, &clock())?;
    assert_eq!(before.compare(&["a", "b"]), after.compare(&["a", "b"]));
    assert_eq!(after.compare(&["a", "b"]).unwrap().cue.episodes(), 2);
    assert!(brain
        .episode_index(Private, &clock())?
        .compare(&["b"])
        .is_none());
    Ok(())
}

#[test]
fn inspecting_the_past_never_delivers_or_reinforces_and_edits_do_not_borrow_an_old_successor(
) -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let brain = Brain::open(tmp.path())?;
    run(&brain, "a", "bcd");
    run(&brain, "b", "bcd");
    let db = rusqlite::Connection::open(tmp.path().join("memory.db"))?;
    let signal = || {
        db.query_row("SELECT sum(signal_score) FROM memories", [], |r| {
            r.get::<_, f64>(0)
        })
    };
    let before = signal()?;
    for _ in 0..3 {
        let snapshot = brain.episode_index(Public, &clock())?;
        let repeated = snapshot.compare(&["b", "c"]).unwrap().sequence.unwrap();
        assert_eq!(repeated.majority().unwrap().content, "d");
    }
    assert_eq!(signal()?, before);
    assert!(brain.memory_outcome_evidence(100)?.is_empty());
    save(&brain, "a", "a-1", "updated", 80, Public, None);
    let after = brain.episode_index(Public, &clock())?;
    assert!(after.compare(&["b", "c"]).unwrap().sequence.is_none());
    let edited = after.compare(&["updated"]).unwrap();
    assert_eq!(edited.cue.unfinished[0][0].key, "a-1");
    assert!(edited.cue.branches.is_empty());
    Ok(())
}

#[test]
fn actual_followups_have_provenance_even_when_an_episode_cannot_vote() -> anyhow::Result<()> {
    use spectral::FollowUpBasis::*;
    let tmp = tempdir()?;
    let brain = Brain::open(tmp.path())?;
    for (ep, text) in [
        ("a", "abxabyabzabz"), // third outcome in one conflicted loop
        ("b", "abtab"),
        ("c", "abx"),
        ("d", "abx"),
        ("e", "abx"),
        ("f", "abx"),
        ("g", "aby"),
    ] {
        run(&brain, ep, text);
    }
    let history = brain.episode_index(Public, &clock())?;
    let profile = history.compare(&["a", "b"]).unwrap().sequence.unwrap();
    let x = profile.check_follow_up("x").unwrap();
    assert_eq!((x.basis, x.seen_in, x.votes), (Majority, 5, 4));
    assert_eq!(x.witness.next.key, "c-2");
    let y = profile.check_follow_up("y").unwrap();
    assert_eq!((y.basis, y.seen_in, y.votes), (Exception, 2, 1));
    assert_eq!(y.witness.next.key, "g-2");
    for (text, key) in [("z", "a-8"), ("t", "b-2")] {
        let exception = profile.check_follow_up(text).unwrap();
        assert_eq!(
            (exception.basis, exception.seen_in, exception.votes),
            (UnresolvedOnly, 1, 0)
        );
        assert_eq!(exception.witness.next.key, key);
        assert_eq!(exception.witness.matched.len(), 2);
    }
    assert!(profile.check_follow_up("Z").is_none());
    assert_eq!(
        profile.recorded_follow_ups().collect::<Vec<_>>(),
        ["t", "x", "y", "z"]
    );
    assert_eq!(profile.majority().unwrap().content, "x");
    Ok(())
}
