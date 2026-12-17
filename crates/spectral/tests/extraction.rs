use spectral::{
    extraction::{Alignment, Selection, SpanExample, SpanModel, MAX_WORDS},
    quotation::DialogueLine,
    Brain, CalendarMode, RememberOpts, TurnRequest, Visibility,
};

const QUESTION: &str = "Where did the ferry stop?";
const SOURCE: &str = "Zoë: The ferry stopped at Île\tVerte .";
const ANSWER: Selection = Selection::Words { first: 5, last: 6 };

fn example(accepted: &[Selection]) -> SpanExample {
    SpanExample::new(QUESTION, DialogueLine::parse(SOURCE).unwrap(), accepted).unwrap()
}

#[test]
fn deterministic_fit_round_trips_without_a_vocabulary() {
    let model = SpanModel::fit(&[example(&[ANSWER, ANSWER])], 12).unwrap();
    let bytes = model.to_bytes();
    assert_eq!(
        bytes,
        SpanModel::fit(&[example(&[ANSWER])], 12)
            .unwrap()
            .to_bytes()
    );
    let line = DialogueLine::parse(SOURCE).unwrap();
    let trained = model.predict(QUESTION, line).unwrap();
    assert_eq!(trained.selection, ANSWER);
    assert_eq!(trained.quote.text, "Île\tVerte");
    assert_eq!(&SOURCE[trained.quote.span.clone()], trained.quote.text);
    assert!(trained.mass > 0.5 && trained.mass <= 1.0);
    let loaded = SpanModel::from_bytes(&bytes).unwrap();
    let again = loaded.predict(QUESTION, line).unwrap();
    assert_eq!(again.quote, trained.quote);
    assert_eq!(again.mass_ppm(), trained.mass_ppm());
    assert_eq!(loaded.to_bytes(), bytes);
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value.as_object().unwrap().len(), 3);
    assert_eq!(value["alignment"], "Recognition");
    assert!(value["weights"]
        .as_array()
        .unwrap()
        .iter()
        .all(|v| v.is_i64()));
    for (key, invalid) in [
        ("version", serde_json::json!(2)),
        ("alignment", serde_json::json!("other")),
        ("question", serde_json::json!(QUESTION)),
        ("weights", serde_json::json!([0])),
        ("weights", serde_json::json!([65535])),
    ] {
        let mut corrupt = value.clone();
        corrupt[key] = invalid;
        assert!(SpanModel::from_bytes(&serde_json::to_vec(&corrupt).unwrap()).is_none());
    }
}

#[test]
fn invalid_examples_and_oversized_lines_are_rejected() {
    let line = DialogueLine::parse(SOURCE).unwrap();
    assert!(SpanExample::new(QUESTION, line, &[]).is_none());
    for (first, last) in [(0, 1), (2, 1), (1, 8), (1, usize::MAX)] {
        assert!(
            SpanExample::new(QUESTION, line, &[ANSWER, Selection::Words { first, last }]).is_none()
        );
    }
    assert!(SpanModel::fit(&[], 5).is_none());
    assert!(SpanModel::fit(&[example(&[ANSWER])], 0).is_none());
    let literal =
        SpanExample::with_alignment(QUESTION, line, &[ANSWER], Alignment::Literal).unwrap();
    assert!(SpanModel::fit(&[literal, example(&[ANSWER])], 1).is_none());
    let model = SpanModel::fit(&[example(&[Selection::Speaker])], 10).unwrap();
    assert_eq!(model.predict(QUESTION, line).unwrap().quote, line.speaker());
    assert!(model.predict("  ", line).is_none());
    assert!(model
        .predict(QUESTION, DialogueLine::parse("Z: ").unwrap())
        .is_none());
    for n in [MAX_WORDS, MAX_WORDS + 1] {
        let body = format!("Z: {}", "word ".repeat(n));
        let long = DialogueLine::parse(&body).unwrap();
        assert_eq!(model.predict(QUESTION, long).is_some(), n == MAX_WORDS);
        assert_eq!(
            SpanExample::new(QUESTION, long, &[ANSWER]).is_some(),
            n == MAX_WORDS
        );
    }
}

#[test]
fn a_prediction_uses_only_the_original_delivered_bytes_and_grants_no_credit() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let brain = Brain::open(dir.path())?;
    for (key, content, visibility, day) in [
        ("here", SOURCE, Visibility::Public, 1),
        (
            "private",
            "Pat: The ferry stopped at Oak .",
            Visibility::Private,
            2,
        ),
        (
            "future",
            "Pat: The ferry stopped at Pine .",
            Visibility::Public,
            4,
        ),
    ] {
        brain.remember_with(
            key,
            content,
            RememberOpts {
                created_at: Some(format!("2025-03-0{day}T12:00:00Z").parse()?),
                episode_id: Some("s0".into()),
                visibility,
                ..Default::default()
            },
        )?;
    }
    let mut request = TurnRequest::query(QUESTION, Visibility::Public);
    request.context.now = "2025-03-03T12:00:00Z".parse()?;
    let (_, block) =
        brain
            .prepare_turn(&request)
            .deliver_cited_dialogue(6, 6000, CalendarMode::WithHints)?;
    let model = SpanModel::fit(&[example(&[ANSWER])], 12).unwrap();
    for n in [0, 2, usize::MAX] {
        assert!(block.predict_span(QUESTION, n, &model).is_none());
    }
    let p = block.predict_span(QUESTION, 1, &model).unwrap();
    assert_eq!(p.quote.text, "Île\tVerte");
    assert_eq!(
        &block.source(1).unwrap().content[p.quote.span],
        p.quote.text
    );
    assert_eq!(brain.count_retrieval_events()?, 0);
    Ok(())
}
