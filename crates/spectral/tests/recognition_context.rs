//! Fingerprint scores, including rarity and runners-up, must see the same
//! prior records as the caller could have observed at the decision point.
use spectral::{Brain, RecognitionContext, RememberOpts, TurnRequest, Verdict, Visibility::Public};

const CUE: &str = "The yellow tram reached the west depot via Hanover Square at midnight";
const BEFORE: &str = "2025-06-01T11:59:59.999999999Z";
const NOW: &str = "2025-06-01T12:00:00Z";
const AFTER: &str = "2025-06-01T12:00:00.000000001Z";

#[test]
fn excluded_copies_must_not_exhaust_the_sequence_shortlist() -> anyhow::Result<()> {
    use rusqlite::{params, Connection};
    let root = tempfile::tempdir()?;
    let brain = Brain::open(root.path())?;
    let cues = ["Checked the timetable", "Found the platform", CUE];
    let ctx = clock("active", NOW);
    let mut db = Connection::open(root.path().join("memory.db"))?;
    let mut insert = |first: usize, end: usize, hour: usize, linked: bool| -> anyhow::Result<()> {
        let tx = db.transaction()?;
        for i in first..end {
            for (j, text) in cues.iter().enumerate() {
                let id = format!("run-{i}-{j}");
                tx.execute(
                    "INSERT INTO memories(id,key,episode_id,visibility,content,created_at)
                    VALUES (?1,?1,?2,'public',?3,?4)",
                    params![
                        id,
                        format!("run-{i}"),
                        text,
                        format!("2025-06-01T{hour:02}:00:{j:02}Z")
                    ],
                )?;
                if linked {
                    tx.execute(
                        "INSERT INTO memory_sessions(memory_id,session_id) VALUES (?1,'active')",
                        [&id],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    };
    let read = || brain.recognize_sequence(&cues, Public, &ctx, 1);
    insert(0, 1, 9, false)?;
    let earlier = read()?.expect("one complete prior");
    insert(1, 68, 13, false)?;
    assert_eq!(read()?.as_ref(), Some(&earlier));
    insert(68, 134, 10, true)?;
    assert_eq!(read()?.as_ref(), Some(&earlier));
    insert(134, 135, 11, false)?;
    assert!(
        read()?.is_none(),
        "an eligible competitor still prevents unique identification"
    );
    Ok(())
}

#[test]
fn a_live_copy_cannot_sever_a_verified_connection_to_an_earlier_use() -> anyhow::Result<()> {
    use spectral::{CalendarMode, MemoryOutcome::Used};
    let root = tempfile::tempdir()?;
    let brain = Brain::open(root.path())?;
    let original = save(&brain, "tram", CUE, BEFORE, None);
    save(
        &brain,
        "ticket",
        "Hanover transfer ticket expires tomorrow",
        BEFORE,
        None,
    );
    for session in ["one", "two"] {
        let query = TurnRequest::query("Hanover", Public)
            .with_context(RecognitionContext::empty().with_session(session));
        let result = brain.prepare_turn(&query).with_reviews(&[], 2).deliver()?;
        brain.record_turn_outcome(&result.turn.receipt, &[("tram", Used), ("ticket", Used)])?;
    }
    save(&brain, "duplicate", CUE, BEFORE, Some("live"));
    let before = brain.count_retrieval_events()?;
    let request = TurnRequest::query("transfer ticket", Public)
        .with_context(RecognitionContext::empty().with_session("live"))
        .with_observations(&["Checked the route map", CUE]);
    let result = brain
        .prepare_turn(&request)
        .with_reviews(&[], 1)
        .with_graph()
        .with_history()
        .with_dialogue(3, 500)
        .deliver()?;
    let turn = result.turn;
    assert_eq!(turn.used_together.len(), 1);
    assert_eq!(turn.used_together[0].anchor_id, original);
    assert_eq!(turn.used_together[0].memory.key, "ticket");
    assert_eq!(turn.used_together[0].turns, 2);
    let cited = brain.cited_context(&turn.receipt, Public, 1, CalendarMode::WithHints)?;
    assert_eq!(cited.source(1).unwrap().key, "ticket");
    assert!(cited.text().contains("tomorrow = 2 June 2025"));
    assert_eq!(brain.count_retrieval_events()?, before);
    Ok(())
}

#[test]
fn relinking_an_existing_record_changes_the_prior_even_without_a_content_edit() -> anyhow::Result<()>
{
    let root = tempfile::tempdir()?;
    let brain = Brain::open(root.path())?;
    let id = save(&brain, "tram", CUE, BEFORE, None);
    let known = Verdict::Recognized {
        memory_id: id.clone(),
    };
    assert_eq!(verdict(&brain, "current", NOW)?, known);
    save(&brain, "tram", CUE, BEFORE, Some("current"));
    assert_eq!(verdict(&brain, "current", NOW)?, Verdict::Novel);
    let other = rusqlite::Connection::open(root.path().join("memory.db"))?;
    other.execute("DELETE FROM memory_sessions WHERE memory_id=?1", [&id])?;
    assert_eq!(verdict(&brain, "current", NOW)?, known);
    other.execute(
        "UPDATE memories SET episode_id='current' WHERE id=?1",
        [&id],
    )?;
    assert_eq!(verdict(&brain, "current", NOW)?, Verdict::Novel);
    Ok(())
}

fn save(brain: &Brain, key: &str, text: &str, time: &str, session: Option<&str>) -> String {
    brain
        .remember_with(
            key,
            text,
            RememberOpts {
                created_at: Some(time.parse().unwrap()),
                episode_id: Some(key.into()),
                visibility: Public,
                session_id: session.map(str::to_owned),
                ..Default::default()
            },
        )
        .unwrap()
        .memory_id
}

fn clock(session: &str, now: &str) -> RecognitionContext {
    RecognitionContext::empty()
        .with_session(session)
        .with_now(now.parse().unwrap())
}

#[test]
fn a_future_or_same_instant_copy_cannot_create_familiarity() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let brain = Brain::open(root.path())?;
    save(&brain, "future", CUE, AFTER, None);
    save(&brain, "simultaneous", CUE, NOW, None);
    let situation = brain.recognize_situation(&[CUE], Public, &clock("live", NOW), 3)?;
    let result = &situation.recognition[0];
    assert_eq!(result.verdict, Verdict::Novel);
    assert!(result.traces.is_empty() && result.evidence.is_empty());
    Ok(())
}

fn verdict(brain: &Brain, session: &str, time: &str) -> anyhow::Result<Verdict> {
    Ok(brain
        .recognize_situation(&[CUE], Public, &clock(session, time), 0)?
        .recognition
        .remove(0)
        .verdict)
}

#[test]
fn crossing_either_clock_boundary_or_changing_session_rebuilds_the_prior() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    let first = save(&brain, "one", CUE, BEFORE, Some("writer"));
    save(&brain, "two", CUE, NOW, None);
    let known = Verdict::Recognized { memory_id: first };
    for _ in 0..2 {
        assert_eq!(verdict(&brain, "live", BEFORE)?, Verdict::Novel);
        assert_eq!(verdict(&brain, "live", NOW)?, known);
        assert_eq!(verdict(&brain, "live", AFTER)?, Verdict::Familiar);
        assert_eq!(verdict(&brain, "live", NOW)?, known);
        assert_eq!(verdict(&brain, "writer", NOW)?, Verdict::Novel);
        assert_eq!(verdict(&brain, "two", AFTER)?, known);
        assert_eq!(verdict(&brain, "one", NOW)?, Verdict::Novel);
    }
    Ok(())
}

#[test]
fn edited_and_undated_versions_cannot_borrow_an_older_date() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    save(&brain, "pass", "Roses bloom in June", BEFORE, None);
    assert_eq!(verdict(&brain, "reader", NOW)?, Verdict::Novel);
    let id = save(&brain, "pass", CUE, NOW, None);
    assert_eq!(verdict(&brain, "reader", NOW)?, Verdict::Novel);
    assert_eq!(
        verdict(&brain, "reader", AFTER)?,
        Verdict::Recognized { memory_id: id }
    );
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    db.execute(
        "UPDATE memories SET content_observed_at='unknown' WHERE key='pass'",
        [],
    )?;
    assert_eq!(verdict(&brain, "reader", AFTER)?, Verdict::Novel);
    drop(brain);
    let reopened = Brain::open(dir.path())?;
    assert_eq!(verdict(&reopened, "reader", AFTER)?, Verdict::Novel);
    Ok(())
}

#[test]
fn missing_fingerprints_only_block_queries_where_the_version_is_eligible() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    let id = save(&brain, "pass", CUE, NOW, Some("writer"));
    let db = rusqlite::Connection::open(dir.path().join("recognition.db"))?;
    db.execute("DELETE FROM recognition_enrolled WHERE memory_id=?1", [id])?;
    assert_eq!(verdict(&brain, "reader", NOW)?, Verdict::Novel);
    assert_eq!(verdict(&brain, "writer", AFTER)?, Verdict::Novel);
    assert!(verdict(&brain, "reader", AFTER).is_err());
    assert!(brain.recognize_scoped(CUE, Public).is_err());
    assert_eq!(verdict(&brain, "reader", NOW)?, Verdict::Novel);
    Ok(())
}

#[test]
fn active_session_twins_do_not_change_any_score_or_displace_an_older_winner() -> anyhow::Result<()>
{
    let root = tempfile::tempdir()?;
    let brain = Brain::open(root.path())?;
    let older = save(&brain, "earlier", CUE, BEFORE, None);
    let reference = brain.recognize_scoped(CUE, Public)?;
    assert_eq!(reference.verdict, Verdict::Recognized { memory_id: older });
    for i in 0..9 {
        save(&brain, &format!("copy-{i}"), CUE, BEFORE, Some("live"));
    }
    save(&brain, "live", CUE, BEFORE, None);
    let ctx = clock("live", NOW);
    let turn = brain.turn(
        &TurnRequest::query("tram", Public)
            .with_context(ctx)
            .with_observations(&[CUE]),
    )?;
    assert_eq!(
        serde_json::to_value(&turn.recognition[0])?,
        serde_json::to_value(&reference)?
    );
    assert_eq!(
        brain.recognize_scoped(CUE, Public)?.verdict,
        Verdict::Familiar
    );
    Ok(())
}

#[test]
fn scoped_recognition_obeys_both_validity_edges_even_when_replaying_backwards() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let b = Brain::open(dir.path())?;
    let id = save(&b, "tram", CUE, "2025-05-01T00:00:00Z", None);
    let known = Verdict::Recognized { memory_id: id };
    assert_eq!(verdict(&b, "live", AFTER)?, known);
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    db.execute(
        "UPDATE memories SET valid_from='2025-06-01T13:00:00+01:00', valid_to=?1 WHERE key='tram'",
        [AFTER],
    )?;
    for time in [BEFORE, NOW, AFTER, NOW, BEFORE, AFTER] {
        let expected = if time == NOW {
            known.clone()
        } else {
            Verdict::Novel
        };
        assert_eq!(verdict(&b, "live", time)?, expected, "{time}");
    }
    db.execute(
        "UPDATE memories SET valid_to='invalid' WHERE key='tram'",
        [],
    )?;
    assert_eq!(verdict(&b, "live", NOW)?, Verdict::Novel);
    Ok(())
}

#[test]
fn an_invalid_middle_step_cannot_bridge_a_prior_episode_or_enroll_a_routine() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let b = Brain::open(dir.path())?;
    let steps = [
        "mounted archive",
        "exported ledger",
        "received warning",
        "cleared lock",
    ];
    for (i, text) in steps.iter().enumerate() {
        b.remember_with(
            &format!("step-{i}"),
            text,
            RememberOpts {
                episode_id: Some("run".to_owned()),
                visibility: Public,
                created_at: Some(format!("2025-05-01T10:00:0{i}Z").parse()?),
                ..Default::default()
            },
        )?;
    }
    let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
    db.execute("UPDATE memories SET valid_to=?1 WHERE key='step-1'", [NOW])?;
    for time in [BEFORE, NOW, AFTER, BEFORE] {
        let ctx = clock("live", time);
        let eligible = time == BEFORE;
        let prior = b.inspect_episodes(&steps[..3], Public, &ctx)?;
        assert_eq!(prior.exact().is_some(), eligible, "{time} exact");
        assert_eq!(prior.patterns().is_some(), eligible, "{time} pattern");
        assert_eq!(
            b.episode_index(Public, &ctx)?
                .compare(&steps[..3])
                .is_some(),
            eligible
        );
        assert_eq!(
            b.recognize_sequence(&steps[..3], Public, &ctx, 1)?
                .is_some(),
            eligible
        );
        assert_eq!(
            b.routine_tracker(Public, &ctx)?.enrolled_episodes(),
            usize::from(eligible)
        );
        assert!(b
            .recognize_sequence(&[steps[0], steps[2], steps[3]], Public, &ctx, 1)?
            .is_none());
    }
    Ok(())
}
