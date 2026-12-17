use spectral::{
    turn::ReplyRanking::{Combined, Content, LocalIdf, Speaker},
    Brain, CalendarMode, DialogueTurn, EncounterMemory, RememberOpts, TurnRequest,
    Visibility::{Private, Public},
};

fn turn(id: &str, text: &str, second: u32, via: Option<&str>) -> DialogueTurn {
    DialogueTurn {
        memory: EncounterMemory {
            id: id.into(),
            key: id.into(),
            content: text.into(),
            created_at: Some(format!("2024-03-10T12:00:{second:02}Z")),
            visibility: "public".into(),
            source: None,
        },
        via: via.map(str::to_owned),
    }
}

#[test]
fn only_the_later_linked_answer_can_borrow_the_question() {
    let pool = vec![
        turn("q", "Alex: Did the ferry sail?", 2, None),
        turn("earlier", "Kai: Yes!", 1, Some("q")),
        turn("later", "Kai: Yes!", 3, Some("q")),
    ];
    let query = "When did Kai sail on the ferry?";
    let chosen = Combined.select(query, pool.clone(), 1);
    assert_eq!(chosen, [pool[2].clone()]);
    assert_eq!(Speaker.select(query, pool.clone(), 1), [pool[1].clone()]);
    assert_eq!(Content.select(query, pool.clone(), 1), [pool[0].clone()]);
    for time in [None, Some("bad"), Some("2024-03-10T13:00:01+01:00")] {
        let mut unknown = pool.clone();
        unknown[2].memory.created_at = time.map(str::to_string);
        assert_eq!(Combined.select(query, unknown, 1), [pool[1].clone()]);
    }
    let mut detached = pool.clone();
    detached[2].via = Some("missing".into());
    assert_eq!(Combined.select(query, detached, 1), [pool[1].clone()]);
}

#[test]
fn an_outscored_question_can_still_supply_evidence_to_the_winning_reply() {
    let pool = vec![
        turn("other", "Kai: Hello.", 1, None),
        turn("q", "Alex: Did the ferry sail?", 2, None),
        turn("reply", "Kai: Yes.", 3, Some("q")),
    ];
    let best = Combined.select("When did Kai sail on the ferry?", pool.clone(), 1);
    assert_eq!(best, [pool[2].clone()]);
}

#[test]
fn short_selections_always_equal_the_prefix_of_exhaustive_scoring() {
    let mut pool = Vec::new();
    for i in 0_u32..40 {
        let text = match i % 5 {
            0 => "Sam: Did the night ferry sail?",
            1 => "Kai: Indeed.",
            2 => "Alex: Anyone sailing?",
            3 => "Kai: The ferry sailed at night.",
            _ => "Kai: During the night!",
        };
        let anchor = i.checked_sub(1_u32).map(|n| n.to_string());
        let via = if i % 5 == 1 { anchor.as_deref() } else { None };
        pool.push(turn(&i.to_string(), text, i, via));
    }
    for ranking in [Speaker, Content, Combined, LocalIdf] {
        for query in ["Kai ferry night", "Sailing", "Did Kai meet Sam?", "the"] {
            let all = ranking.select(query, pool.clone(), usize::MAX);
            for n in [0, 1, 2, 4, 6, 7, 13, 21, 32, 38, 39, 40] {
                assert_eq!(ranking.select(query, pool.clone(), n), all[..n]);
            }
        }
    }
}

#[test]
fn distinctive_keys_use_the_visible_pool_and_count_each_turn_once() {
    let pool = vec![
        turn("a", "Kai West: Kai Kai Kai.", 1, None),
        turn("b", "Sam: Ferry.", 2, None),
        turn("c", "Kai West: Yes.", 3, None),
        turn("d", "Kai East: No.", 4, None),
    ];
    let first = |q| LocalIdf.select(q, pool.clone(), 1);
    assert_eq!(first("Kai ferry"), [pool[1].clone()]);
    assert_eq!(first("Kai ferry unseen"), first("Kai ferry"));
    assert_eq!(first("East"), [pool[3].clone()]);
    assert_eq!(first("Kai"), [pool[0].clone()]);
    let mut more = pool.clone();
    more.push(turn("e", "Sam: Ferry.", 5, None));
    more.push(turn("f", "Sam: Ferry.", 6, None));
    assert_eq!(LocalIdf.select("Kai ferry", more, 1), [pool[0].clone()]);
    assert_eq!(first("Kai ferry"), [pool[1].clone()]);
}

#[test]
fn local_idf_keeps_dialogue_on_no_match_and_limits_borrowing_to_later_replies() {
    let pool = vec![
        turn("a", "Kai: Ready?", 1, None),
        turn("b", "Bo: Yes.", 4, Some("q")),
        turn("q", "Sam: Night ferry?", 3, None),
    ];
    for q in ["", "the", "absent"] {
        assert_eq!(LocalIdf.select(q, pool.clone(), 2), pool[..2]);
    }
    let pick = |p| LocalIdf.select("night ferry", p, 1);
    assert_eq!(pick(pool.clone()), [pool[2].clone()]);
    let mut later = pool.clone();
    later.push(turn("c", "Sam: Later.", 5, None));
    later.push(turn("d", "Kai: Much later.", 6, None));
    later.swap(2, 4);
    assert_eq!(pick(later.clone()), [pool[1].clone()]);
    later[1].memory.created_at = None;
    assert_eq!(pick(later), [pool[2].clone()]);
}

#[test]
fn speaker_names_match_whole_words_and_ambiguous_queries_keep_both() {
    let pool = vec![
        turn("a", "Anna: Done.", 1, None),
        turn("b", "Ann: Done.", 2, None),
    ];
    for query in ["Did Anna answer?", "Ann and Anna", "Announcement", ""] {
        assert_eq!(Speaker.select(query, pool.clone(), 9), pool);
    }
    assert_eq!(
        Speaker.select("Ann's answer?", pool.clone(), 1),
        [pool[1].clone()]
    );
    assert!(Combined.select("Ann", pool, 0).is_empty());
    let roles = vec![
        turn("c", "Director: Done.", 1, None),
        turn("d", "Project Manager: Done.", 2, None),
    ];
    assert_eq!(
        Speaker.select("Ask the project manager", roles.clone(), 1),
        [roles[1].clone()]
    );
}

#[test]
fn content_uses_distinct_keys_and_respects_identifier_case() {
    let pool = vec![
        turn("a", "Kai: Tests tests tests.", 1, None),
        turn("b", "Kai: Testing the iPhone.", 2, None),
        turn("c", "Kai: Testing the iphone.", 3, None),
    ];
    let first = Content.select("Who tested the iPhone?", pool.clone(), 1);
    assert_eq!(first, [pool[1].clone()]);
    assert_eq!(Content.select(" ", pool.clone(), 1), [pool[0].clone()]);
}

#[test]
fn short_cited_reply_keeps_clock_scope_anchor_and_receipt() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut brain = Brain::open(dir.path())?;
    brain.set_async_turn_delivery(true);
    let prompt = "Alex: Did the Cobalt ferry sail?";
    for (key, text, day, visibility) in [
        ("question", prompt, 1, Public),
        ("secret", "Kai: Cobalt ferry.", 2, Private),
        ("answer", "Kai: Yes, yesterday.", 3, Public),
        ("future", "Kai: Cobalt ferry.", 5, Public),
    ] {
        brain.remember_with(
            key,
            text,
            RememberOpts {
                episode_id: Some("harbor".into()),
                visibility,
                created_at: Some(format!("2024-03-0{day}T11:00:00Z").parse()?),
                ..Default::default()
            },
        )?;
    }
    let query = "When did Kai sail on the Cobalt ferry?";
    let mut request = TurnRequest::query(query, Public);
    request.context.now = "2024-03-04T00:00:00Z".parse()?;
    let plan = || brain.prepare_turn(&request).with_reviews(&[], 1);
    let (ordinary, old) = plan().deliver_cited_dialogue(1, 6000, CalendarMode::Recorded)?;
    assert_eq!(old.feedback_key(1), Some("question"));
    let (new, block) = plan().with_reply_ranking(Combined).deliver_cited_dialogue(
        1,
        6000,
        CalendarMode::WithHints,
    )?;
    assert_eq!(new.turn.hits[0].id, ordinary.turn.hits[0].id);
    assert_eq!(new.turn.receipt.delivered.len(), 1);
    assert_eq!(block.via(1), Some(new.turn.hits[0].id.as_str()));
    assert_eq!(block.source(1).unwrap().key, "answer");
    assert_eq!(block.feedback_key(1), None);
    assert!(block.text().contains("2 March 2024"));
    assert!(block.source(2).is_none());
    let (local, excerpt) = plan().with_reply_ranking(LocalIdf).deliver_cited_dialogue(
        6,
        6000,
        CalendarMode::WithHints,
    )?;
    assert_eq!(local.turn.hits[0].id, ordinary.turn.hits[0].id);
    assert_eq!(local.dialogue.len(), 2);
    for (i, selected) in local.dialogue.iter().enumerate() {
        assert!(matches!(
            selected.memory.key.as_str(),
            "question" | "answer"
        ));
        assert_eq!(excerpt.source(i + 1), Some(&selected.memory));
        if selected.via.is_some() {
            assert_eq!(excerpt.feedback_key(i + 1), None);
        }
    }
    let only = plan()
        .with_dialogue(1, prompt.len() + 1)
        .with_reply_ranking(Combined)
        .deliver()?;
    assert_eq!(only.dialogue[0].memory.key, "question");
    for (n, bytes) in [(0, 6000), (1, 0)] {
        assert!(plan()
            .with_dialogue(n, bytes)
            .with_reply_ranking(Combined)
            .deliver()?
            .dialogue
            .is_empty());
    }
    assert!(plan()
        .with_reply_ranking(Combined)
        .deliver()?
        .dialogue
        .is_empty());
    assert_eq!(brain.count_retrieval_events()?, 0);
    Ok(())
}
