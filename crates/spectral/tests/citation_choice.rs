use spectral::{
    extraction::{
        citation::{Candidate, CitationExample, CitationModel, Cues, MAX_CANDIDATES},
        Selection, SpanExample, SpanModel,
    },
    quotation::DialogueLine,
    Brain, CalendarMode, RememberOpts, TurnRequest, Visibility,
};

const ASK: &str = "Where is the next stop?";
const A: &str = "Sam: Where is the next stop ?";
const B: &str = "Jo: Île\tVerte";

fn inputs() -> [Candidate<'static>; 3] {
    [
        Candidate {
            content: A,
            at: None,
        },
        Candidate {
            content: "unlabelled",
            at: None,
        },
        Candidate {
            content: B,
            at: None,
        },
    ]
}

fn reader() -> SpanModel {
    let line = DialogueLine::parse(B).unwrap();
    let x = SpanExample::new(ASK, line, &[Selection::Words { first: 1, last: 2 }]).unwrap();
    SpanModel::fit(&[x], 12).unwrap()
}

#[test]
fn stable_numbering_and_verbatim_bytes_across_restarts() {
    let reader = reader();
    let candidates = inputs();
    for cues in [
        Cues::Single,
        Cues::Dialogue,
        Cues::Joint,
        Cues::Unordered,
        Cues::Literal,
    ] {
        let train = |accepted: &[usize]| {
            let item = CitationExample::new(ASK, &candidates, &reader, cues, accepted).unwrap();
            CitationModel::fit(&[item], 25).unwrap()
        };
        let model = train(&[3]);
        let raw = model.to_bytes();
        assert_eq!(raw, train(&[3, 3]).to_bytes());
        let loaded = CitationModel::from_bytes(&raw).unwrap();
        let result = loaded.choose(ASK, &candidates, &reader).unwrap();
        assert_eq!(result.number, 3);
        assert_eq!(result.prediction.quote.text, "Île\tVerte");
        assert_eq!(
            &B[result.prediction.quote.span.clone()],
            result.prediction.quote.text
        );
        assert!(result.source_ppm() > 500_000);
        assert_eq!(
            result.source_ppm(),
            model
                .choose(ASK, &candidates, &reader)
                .unwrap()
                .source_ppm()
        );
        assert!(
            train(&[])
                .choose(ASK, &candidates, &reader)
                .unwrap()
                .source_ppm()
                < 100_000
        );
    }
}

#[test]
fn only_relative_unambiguous_order_changes_the_source_features() {
    use chrono::{Duration, Utc};
    let at = "2025-01-01T00:00:00Z"
        .parse::<chrono::DateTime<Utc>>()
        .unwrap();
    let reader = reader();
    let mut dated = inputs();
    dated[0].at = Some(at);
    dated[2].at = Some(at + Duration::seconds(1));
    let review = CitationExample::new(ASK, &dated, &reader, Cues::Joint, &[3]).unwrap();
    let model = CitationModel::fit(&[review], 3).unwrap();
    let score = |sources: &[Candidate<'_>]| {
        let result = model.choose(ASK, sources, &reader).unwrap();
        (result.number, result.source_mass)
    };
    let initial = score(&dated);
    dated[0].at = Some(at + Duration::days(400));
    dated[2].at = Some(at + Duration::days(750));
    assert_eq!(score(&dated), initial);
    dated[0].at = dated[2].at;
    assert_eq!(score(&dated), score(&inputs()));
    assert_ne!(score(&dated), initial);
}

#[test]
fn malformed_models_inconsistent_reviews_and_oversized_batches_fail_closed() {
    let reader = reader();
    let examples = inputs();
    let review = |cues, nums: &[usize]| CitationExample::new(ASK, &examples, &reader, cues, nums);
    for n in [0, 2, 4, usize::MAX] {
        assert!(review(Cues::Joint, &[3, n]).is_none());
    }
    let both = || review(Cues::Joint, &[1, 3]).unwrap();
    assert!(CitationModel::fit(&[], 1).is_none());
    assert!(CitationModel::fit(&[both()], 0).is_none());
    assert!(CitationModel::fit(&[both(), review(Cues::Single, &[3]).unwrap()], 1).is_none());
    let model = CitationModel::fit(&[both()], 1).unwrap();
    assert!(model.choose("  ", &examples, &reader).is_none());
    assert!(model.choose(ASK, &[], &reader).is_none());
    assert!(model.choose(ASK, &examples[1..2], &reader).is_none());
    let many = [examples[2]; MAX_CANDIDATES + 1];
    assert!(model.choose(ASK, &many, &reader).is_none());
    assert!(model.choose(ASK, &many[1..], &reader).is_some());
    // Repeated text is distinguishable by retrieval rank. Zero the
    // coefficients to check the tie rule and no-answer denominator.
    let mut zero: serde_json::Value = serde_json::from_slice(&model.to_bytes()).unwrap();
    zero["weights"]
        .as_array_mut()
        .unwrap()
        .fill(serde_json::json!(0));
    let flat = CitationModel::from_bytes(&serde_json::to_vec(&zero).unwrap()).unwrap();
    let tied = flat.choose(ASK, &many[1..], &reader).unwrap();
    assert_eq!(tied.number, 1);
    assert_eq!(tied.source_mass, 1.0 / (MAX_CANDIDATES + 1) as f64);
    for (key, invalid) in [
        ("version", serde_json::json!(0)),
        ("cues", serde_json::json!("unknown")),
        ("weights", serde_json::json!([4])),
        ("leak", serde_json::json!(B)),
    ] {
        let mut wire: serde_json::Value = serde_json::from_slice(&model.to_bytes()).unwrap();
        wire[key] = invalid;
        assert!(CitationModel::from_bytes(&serde_json::to_vec(&wire).unwrap()).is_none());
    }
}

#[test]
fn visible_neighbor_can_supply_the_answer_without_crediting_the_anchor() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let brain = Brain::open(temp.path())?;
    for (day, key, text, visibility) in [
        (1, "anchor", A, Visibility::Public),
        (2, "answer", B, Visibility::Public),
        (3, "private", "Jo: Next stop is secret", Visibility::Private),
        (
            5,
            "future",
            "Lee: The next stop is in Paris",
            Visibility::Public,
        ),
    ] {
        brain.remember_with(
            key,
            text,
            RememberOpts {
                visibility,
                episode_id: Some("ferry".into()),
                created_at: Some(format!("2025-01-0{day}T15:00:00Z").parse()?),
                ..Default::default()
            },
        )?;
    }
    let reader = reader();
    let examples = inputs();
    let review =
        CitationExample::new(ASK, &[examples[0], examples[2]], &reader, Cues::Joint, &[2]).unwrap();
    let selector = CitationModel::fit(&[review], 30).unwrap();
    let mut request = TurnRequest::query(ASK, Visibility::Public);
    request.context.now = "2025-01-04T00:00:00Z".parse()?;
    let (_, block) =
        brain
            .prepare_turn(&request)
            .deliver_cited_dialogue(6, 6000, CalendarMode::WithHints)?;
    assert!(block.source(3).is_none());
    let chosen = block.choose_span(ASK, &selector, &reader).unwrap();
    assert_eq!(chosen.number, 2);
    assert_eq!(chosen.prediction.quote.text, "Île\tVerte");
    assert_eq!(block.via(2), Some(block.source(1).unwrap().id.as_str()));
    assert!(block.feedback_key(2).is_none());
    assert_eq!(brain.count_retrieval_events()?, 0);
    Ok(())
}
