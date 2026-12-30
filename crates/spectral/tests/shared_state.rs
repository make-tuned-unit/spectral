//! Everyone who may read a memory shares its score and its episode. What a
//! reader with a narrower scope saves or reports must not show in either.
use spectral::{
    Brain,
    MemoryOutcome::{Used, Wrong},
    RecallOptions, RecognitionContext, RememberOpts, TurnRequest,
    Visibility::{self, Org, Private, Public, Team},
};
use tempfile::TempDir;

const NOTE: &str = "Grease the cobalt spindle before the first start";
const OTHER: &str = "The cobalt spindle guide hangs beside the lathe";
const QUERY: &str = "cobalt spindle";

fn open() -> anyhow::Result<(Brain, TempDir)> {
    let dir = TempDir::new()?;
    Ok((Brain::open(dir.path())?, dir))
}

fn save(
    b: &Brain,
    key: &str,
    text: &str,
    to: Visibility,
    episode: Option<&str>,
) -> anyhow::Result<String> {
    let saved = b.remember_with(
        key,
        text,
        RememberOpts {
            visibility: to,
            wing: Some("shop".into()),
            episode_id: episode.map(str::to_owned),
            ..Default::default()
        },
    )?;
    let id = saved.memory_id;
    Ok(b.get_memory(&id)?.unwrap().episode_id.unwrap())
}

fn score(b: &Brain, key: &str) -> anyhow::Result<(f64, Option<String>)> {
    let hits = b.recall(QUERY, Private)?.memory_hits;
    let stored = b
        .get_memory(&hits.iter().find(|h| h.key == key).unwrap().id)?
        .unwrap();
    Ok((stored.signal_score, stored.last_reinforced_at))
}

#[test]
fn a_public_note_does_not_join_an_episode_its_readers_cannot_see() -> anyhow::Result<()> {
    let (b, _dir) = open()?;
    let first = save(&b, "first", NOTE, Public, None)?;
    // Sorts before generated names, so it would win a tie within a second.
    assert_eq!(
        save(
            &b,
            "hidden",
            "Merger talks start on Monday",
            Private,
            Some("a-vault")
        )?,
        "a-vault"
    );
    assert_eq!(save(&b, "second", OTHER, Public, None)?, first);
    let after = b.encounter(NOTE, Public, 5)?.history.unwrap().following;
    assert_eq!(
        after.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(),
        ["second"]
    );

    // With nothing public to join, a new episode starts.
    let (b, _dir) = open()?;
    let hidden = save(&b, "hidden", "Merger talks start on Monday", Private, None)?;
    let public = save(&b, "note", NOTE, Public, None)?;
    assert_ne!(hidden, public);
    assert_ne!(public, save(&b, "crew", OTHER, Team, Some("crew"))?);
    // Whoever may see everything goes on in the latest episode, as before.
    let (b, _dir) = open()?;
    let public = save(&b, "note", NOTE, Public, None)?;
    assert_eq!(save(&b, "mine", OTHER, Private, None)?, public);
    Ok(())
}

#[test]
fn a_report_raises_a_shared_score_only_if_every_reader_may_know_of_it() -> anyhow::Result<()> {
    for (note, reader, shared) in [
        (Public, Public, true),
        (Public, Org, false),
        (Org, Org, true),
        (Org, Team, false),
        (Org, Private, false),
        (Public, Team, false),
        (Public, Private, false),
        (Team, Team, true),
        (Team, Private, false),
        (Private, Private, true),
    ] {
        for outcome in [Used, Wrong] {
            let (b, _dir) = open()?;
            save(&b, "note", NOTE, note, None)?;
            let before = score(&b, "note")?;
            let context = RecognitionContext::empty().with_session("one");
            let turn = b.turn(&TurnRequest::query(QUERY, reader).with_context(context))?;
            let receipt = b.record_turn_outcome(&turn.receipt, &[("note", outcome)])?;
            assert_eq!(receipt.turn_id, turn.receipt.id);
            assert_eq!(receipt.reinforced == ["note"], outcome == Used);
            assert_eq!(receipt.not_reinforced == ["note"], outcome == Wrong);
            let raised = shared && outcome == Used;
            let after = score(&b, "note")?;
            assert_eq!(
                after.0 > before.0,
                raised,
                "{note:?} note, {reader:?} {outcome:?}"
            );
            assert_eq!(
                after.1.is_some(),
                raised,
                "{note:?} note, {reader:?} {outcome:?}"
            );
            // The ledger keeps the report for everyone in its scope.
            let later = RecognitionContext::empty()
                .with_now(chrono::Utc::now() + chrono::Duration::days(1));
            let known = b.ledger_outcomes_for_keys(&["note"], reader, &later)?;
            let known = known["note"];
            assert_eq!(
                (known.used_sessions, known.wrong_sessions),
                if outcome == Used { (1, 0) } else { (0, 1) }
            );
        }
    }
    Ok(())
}

#[test]
fn private_records_cannot_move_a_visible_fragment_or_create_ambiguity() -> anyhow::Result<()> {
    let (brain, _dir) = open()?;
    let now = chrono::Utc::now();
    let ctx = RecognitionContext::empty()
        .with_session("reader")
        .with_now(now + chrono::Duration::days(1));
    let put = |name: &str, episode: &str, minute: i64, text: &str, visibility| {
        brain.remember_with(
            name,
            text,
            RememberOpts {
                visibility,
                episode_id: Some(episode.into()),
                created_at: Some(now - chrono::Duration::minutes(10 - minute)),
                ..Default::default()
            },
        )
    };
    put("begin", "open", 0, "start spindle batch 7", Public)?;
    put("end", "open", 2, "batch 7 stalled", Public)?;
    put("guide", "manual", 3, NOTE, Public)?;
    let inspect = |scope| -> anyhow::Result<_> {
        let request = TurnRequest::query(QUERY, scope)
            .with_context(ctx.clone())
            .with_observations(&["start 42", "42 stalled"]);
        let tracker = brain.routine_tracker(scope, &ctx)?;
        let turn = brain
            .prepare_turn(&request)
            .with_history()
            .with_routine(&tracker, 2, 1)
            .deliver()?;
        let Some(spectral::FragmentLocation::Unique(found)) = turn.pattern_fragment_location(0)
        else {
            panic!("the visible pair must stay adjacent and unique")
        };
        let path = found.unique_path().unwrap();
        assert_eq!(
            path.matched().map(|m| m.key.as_str()).collect::<Vec<_>>(),
            ["begin", "end"]
        );
        let all = turn.replay_pattern_fragments(1).unwrap();
        assert_eq!(all.episodes.len(), 1);
        Ok(format!("{path:?} {all:?}"))
    };
    let before = [inspect(Public)?, inspect(Team)?];
    // One invisible row would break adjacency. Another pair could turn
    // a single location into two, even with independent episode names.
    put("inside", "open", 1, "inspection", Private)?;
    put("copy-a", "closed", 4, "start batch 8", Private)?;
    put("copy-b", "closed", 5, "batch 8 stalled", Private)?;
    let turn = brain.turn(
        &TurnRequest::query(QUERY, Private)
            .with_context(RecognitionContext::empty().with_session("review")),
    )?;
    brain.record_turn_outcome(&turn.receipt, &[("guide", Used)])?;
    assert_eq!(before, [inspect(Public)?, inspect(Team)?]);
    let index = brain.episode_index(Private, &ctx)?;
    let all = index
        .replay_pattern_fragments(&["start 42", "42 stalled"], 1)
        .unwrap();
    assert_eq!(all.episodes.len(), 2);
    Ok(())
}

#[test]
fn a_private_recall_leaves_the_score_of_shared_notes_alone() -> anyhow::Result<()> {
    let (b, _dir) = open()?;
    save(&b, "open", NOTE, Public, None)?;
    save(&b, "mine", OTHER, Private, None)?;
    let (open_before, mine_before) = (score(&b, "open")?, score(&b, "mine")?);
    assert_eq!(
        b.recall_with(QUERY, &RecallOptions::new(Private))?
            .merged_hits
            .len(),
        2
    );
    assert_eq!(score(&b, "open")?, open_before);
    assert!(score(&b, "mine")?.0 > mine_before.0);
    b.recall_with(QUERY, &RecallOptions::new(Public))?;
    assert!(score(&b, "open")?.0 > open_before.0);
    Ok(())
}

#[test]
fn rebuilding_pairs_does_not_publish_private_retrievals() -> anyhow::Result<()> {
    let (b, _dir) = open()?;
    save(&b, "one", NOTE, Public, Some("first"))?;
    save(&b, "two", OTHER, Public, Some("second"))?;
    let report = |scope, session: &str| -> anyhow::Result<()> {
        let request = TurnRequest::query(QUERY, scope)
            .with_context(RecognitionContext::empty().with_session(session));
        let t = b.turn(&request)?;
        b.record_turn_outcome(&t.receipt, &[("one", Used), ("two", Used)])?;
        Ok(())
    };
    report(Private, "private-run")?;
    assert_eq!(b.events_for_session("private-run", 1)?.len(), 1);
    b.recall_with(QUERY, &RecallOptions::new(Private))?;
    b.recall_topk_fts(QUERY, &Default::default(), Team)?;
    assert_eq!(b.rebuild_co_retrieval_index()?, 0);
    report(Public, "published-run")?;
    assert_eq!(b.rebuild_co_retrieval_index()?, 1);
    let id = b.recall(QUERY, Public)?.memory_hits[0].id.clone();
    assert_eq!(b.related_memories(&id, 5)?[0].co_count, 1);
    Ok(())
}

#[test]
fn a_legacy_episode_is_checked_against_its_members_on_upgrade() -> anyhow::Result<()> {
    let (b, dir) = open()?;
    save(&b, "hidden", "Internal meeting", Private, Some("a-vault"))?;
    save(&b, "public", NOTE, Public, Some("shop-day"))?;
    drop(b);
    {
        let db = rusqlite::Connection::open(dir.path().join("memory.db"))?;
        db.execute_batch(
            "ALTER TABLE episodes DROP COLUMN audience;
                          ALTER TABLE retrieval_events DROP COLUMN scope_rank;",
        )?;
    }
    for i in 0..2 {
        let b = Brain::open(dir.path())?;
        assert_eq!(
            save(&b, &format!("next{i}"), OTHER, Public, None)?,
            "shop-day"
        );
    }
    Ok(())
}

#[test]
fn a_retry_or_edit_cannot_publish_a_retained_private_episode() -> anyhow::Result<()> {
    for text in [NOTE, OTHER] {
        let (b, _dir) = open()?;
        save(&b, "hidden", NOTE, Private, Some("a-vault"))?;
        save(&b, "hidden", text, Public, Some("a-vault"))?;
        assert_ne!(save(&b, "next", OTHER, Public, None)?, "a-vault");
    }
    Ok(())
}
