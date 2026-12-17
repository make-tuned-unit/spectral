use spectral::{
    quotation::{find_quote, DialogueLine},
    turn::ReplyRanking,
    Brain, CalendarMode, RememberOpts, TurnRequest,
    Visibility::{Private, Public},
};

#[test]
fn returns_original_utf8_offsets_and_never_changes_punctuation() {
    let content = "Zoë: \tİpek’s ferry …\n\tleft at 6 : 05 .";
    let line = DialogueLine::parse(content).unwrap();
    assert_eq!(line.speaker().text, "Zoë");
    assert_eq!(&content[line.speaker().span], "Zoë");
    let quote = line.quote("İpek ’ s FERRY … left at 6:05").unwrap();
    assert_eq!(quote.text, "İpek’s ferry …\n\tleft at 6 : 05");
    assert_eq!(quote.span.start, content.find('İ').unwrap());
    assert_eq!(&content[quote.span], quote.text);
    for missing in [
        "",
        "  ",
        "Zoë",
        "İpek's",
        "ferry left",
        "6 05",
        "06:05",
        "6:0",
        "5",
    ] {
        assert!(line.quote(missing).is_none(), "{missing}");
    }
}

#[test]
fn word_selection_preserves_the_exact_occurrence_and_rejects_invalid_positions() {
    let src = "Brontë:  go go\t☕\n  now .";
    let line = DialogueLine::parse(src).unwrap();
    assert_eq!(line.numbered_statement(), "1:go 2:go 3:☕ 4:now 5:.");
    let q = line.words(2, 4).unwrap();
    assert_eq!(q.text, "go\t☕\n  now");
    assert_eq!(&src[q.span], q.text);
    assert_ne!(line.words(1, 1), line.words(2, 2));
    for (i, j) in [
        (0, 0),
        (0, 1),
        (2, 1),
        (1, 6),
        (6, 6),
        (1, usize::MAX),
        (usize::MAX, usize::MAX),
    ] {
        assert!(line.words(i, j).is_none());
    }
    let empty = DialogueLine::parse("Kai:    ").unwrap();
    assert!(empty.words(1, 1).is_none());
    assert!(empty.numbered_statement().is_empty());
}

#[test]
fn whole_tokens_and_overlapping_occurrences_are_checked() {
    assert_eq!(
        find_quote("red red red blue", "red red blue").unwrap().span,
        4..16
    );
    assert_eq!(find_quote("x-red red red", "red red").unwrap().span, 6..13);
    assert_eq!(find_quote("cat! cat cat", "cat").unwrap().span, 5..8);
    assert_eq!(find_quote("ALPHA alpha", "alpha").unwrap().text, "ALPHA");
    assert!(find_quote("co op", "coop").is_none());
    assert!(find_quote("check_in", "check").is_none());
    assert!(find_quote("1,200", "1200").is_none());
    assert!(find_quote("", "x").is_none());
    for invalid in [
        "",
        "x:y",
        " : text",
        "line\nnext: body",
        "https://example.org",
    ] {
        assert!(DialogueLine::parse(invalid).is_none());
    }
}

#[test]
fn repeated_patterns_agree_with_exhaustive_word_windows() {
    for bits in 0..128 {
        let words: Vec<_> = (0..7)
            .map(|n| if bits & (1 << n) == 0 { "a" } else { "b" })
            .collect();
        let source = words.join(" ");
        for size in 1..=4 {
            for probe in 0..(1 << size) {
                let test: Vec<_> = (0..size)
                    .map(|n| if probe & (1 << n) == 0 { "a" } else { "b" })
                    .collect();
                let expected = words
                    .windows(size)
                    .position(|window| window == test)
                    .map(|i| 2 * i..2 * (i + size) - 1);
                assert_eq!(
                    find_quote(&source, &test.join(" ")).map(|v| v.span),
                    expected
                );
            }
        }
    }
}

#[test]
fn quote_cannot_cross_sources_or_pull_in_invisible_records_and_rendered_hints() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    for (key, text, day, visibility) in [
        ("question", "Sam: Did the cobalt ferry leave?", 1, Public),
        ("yes", "Kai: It left yesterday .", 2, Public),
        ("private", "Kai: cobalt ferry charter", 3, Private),
        ("future", "Kai: cobalt ferry returns", 5, Public),
    ] {
        brain.remember_with(
            key,
            text,
            RememberOpts {
                visibility,
                episode_id: Some("boats".into()),
                created_at: Some(format!("2024-03-0{day}T12:00:00Z").parse()?),
                ..Default::default()
            },
        )?;
    }
    let mut request = TurnRequest::query("When did the cobalt ferry leave?", Public);
    request.context.now = "2024-03-04T00:00:00Z".parse()?;
    for rank in [ReplyRanking::Combined, ReplyRanking::LocalIdf] {
        let (turn, block) = brain
            .prepare_turn(&request)
            .with_reply_ranking(rank)
            .deliver_cited_dialogue(6, 6000, CalendarMode::WithHints)?;
        assert_eq!(turn.dialogue.len(), 2);
        assert!(block.text().contains("1 March 2024"));
        for i in [0, 3, usize::MAX] {
            assert!(block.dialogue_line(i).is_none());
            assert!(block.quote(i, "yesterday").is_none());
        }
        for (i, t) in turn.dialogue.iter().enumerate() {
            let n = i + 1;
            for word in ["charter", "returns", "1 March 2024"] {
                assert!(block.quote(n, word).is_none());
            }
            let line = block.dialogue_line(n).unwrap();
            if t.memory.key == "yes" {
                assert_eq!(line.speaker().text, "Kai");
                let hit = line.quote("left yesterday.").unwrap();
                assert_eq!(hit.text, "left yesterday .");
                assert_eq!(line.words(2, 4), Some(hit.clone()));
                assert_eq!(&t.memory.content[hit.span.clone()], hit.text);
                assert_eq!(block.quote(n, "left yesterday."), Some(hit));
                assert!(block.feedback_key(n).is_none());
            } else {
                assert!(line.quote("yesterday").is_none());
            }
        }
    }
    assert_eq!(brain.count_retrieval_events()?, 0);
    Ok(())
}
