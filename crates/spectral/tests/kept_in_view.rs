//! What restores a source's trust with `judge_by_place`, and the second
//! chance of one suspended source (`keep_suspended_in_view`).
use spectral::{
    Brain, EvidenceTurn, HarmonyConfig,
    MemoryOutcome::{self, Used, Wrong},
    RecognitionContext, TurnRequest,
    Visibility::{self, Private, Team},
};
use tempfile::TempDir;

const LEDGER: &[&str] = &["Opened ledger", "Wrote to staging", "Stopped at row 219"];
const ARCHIVE: &[&str] = &[
    "Opened archive",
    "Connected to storage",
    "Stopped at row 219",
];
const QUERY: &str = "export recovery notes";
const BYTES: usize = 2000;

/// `right` matches two words of the query, five others match all three.
fn sources(dir: &TempDir) -> anyhow::Result<Brain> {
    let brain = Brain::open(dir.path())?;
    brain.remember(
        "right",
        "Export recovery by clearing stale staging locks",
        Team,
    )?;
    for (i, about) in ["alpha", "bravo", "delta", "gamma", "omega"]
        .iter()
        .enumerate()
    {
        brain.remember(
            &format!("other-{i}"),
            &format!("Export recovery notes about {about}"),
            Team,
        )?;
    }
    Ok(brain)
}

fn deliver(
    brain: &Brain,
    id: &str,
    cues: &[&str],
    config: HarmonyConfig,
    visibility: Visibility,
    (n, bytes): (usize, usize),
) -> anyhow::Result<EvidenceTurn> {
    let request = TurnRequest::query(QUERY, visibility)
        .with_observations(cues)
        .with_context(RecognitionContext::empty().with_session(id));
    let plan = brain.prepare_turn(&request);
    Ok(plan
        .with_situated_harmony(None, config, n, bytes)
        .deliver()?)
}

fn report_as(
    brain: &Brain,
    id: &str,
    cues: &[&str],
    visibility: Visibility,
    feedback: &[(&str, MemoryOutcome)],
) -> anyhow::Result<()> {
    let turn = deliver(
        brain,
        id,
        cues,
        HarmonyConfig::full(),
        visibility,
        (6, BYTES),
    )?;
    brain.record_turn_outcome(&turn.turn.receipt, feedback)?;
    Ok(())
}

fn report(brain: &Brain, id: &str, cues: &[&str], outcome: MemoryOutcome) -> anyhow::Result<()> {
    report_as(brain, id, cues, Team, &[("right", outcome)])
}

fn by_place() -> HarmonyConfig {
    HarmonyConfig {
        judge_by_place: true,
        ..HarmonyConfig::full()
    }
}

fn in_view() -> HarmonyConfig {
    HarmonyConfig {
        keep_suspended_in_view: true,
        ..by_place()
    }
}

fn read(brain: &Brain, cues: &[&str], config: HarmonyConfig) -> anyhow::Result<EvidenceTurn> {
    deliver(brain, "today", cues, config, Team, (3, BYTES))
}

fn order(turn: &EvidenceTurn) -> Vec<&str> {
    turn.turn.hits.iter().map(|hit| hit.key.as_str()).collect()
}

fn kept(turn: &EvidenceTurn) -> Vec<&str> {
    let kept = |t: &&spectral::HarmonyMatch| t.withheld.as_ref().is_some_and(|w| w.kept_in_view);
    turn.harmony
        .iter()
        .filter(kept)
        .map(|t| t.key.as_str())
        .collect()
}

/// Three uses here, then one rejection here.
fn rejected_once(dir: &TempDir) -> anyhow::Result<Brain> {
    let brain = sources(dir)?;
    for id in ["jan", "feb", "mar"] {
        report(&brain, id, LEDGER, Used)?;
    }
    assert_eq!(order(&read(&brain, LEDGER, in_view())?)[0], "right");
    report(&brain, "apr", LEDGER, Wrong)?;
    Ok(brain)
}

#[test]
fn one_rejection_does_not_push_a_used_source_out_of_view() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = rejected_once(&dir)?;
    let without = read(&brain, LEDGER, by_place())?;
    assert!(!order(&without).contains(&"right"));
    let with = read(&brain, LEDGER, in_view())?;
    // The last place, and nothing else moves.
    assert_eq!(order(&with)[..2], order(&without)[..2]);
    assert_eq!((order(&with)[2], kept(&with)), ("right", vec!["right"]));
    assert_eq!(with.harmony[..2], without.harmony[..2]);
    let row = &with.harmony[2];
    assert!(row.situation.is_none() && row.final_rank == 2);
    assert!(row.fused_score < with.harmony[1].fused_score);
    let text = with.render_evidence_pack(&Default::default());
    assert!(
        text.contains("delivered in the last place because only one run rejected it"),
        "{text}"
    );
    // It is on the receipt. A use, sent twice, counts once and restores it.
    for _ in 0..2 {
        brain.record_turn_outcome(&with.turn.receipt, &[("right", Used)])?;
    }
    let tomorrow = deliver(&brain, "tomorrow", LEDGER, in_view(), Team, (3, BYTES))?;
    assert_eq!((order(&tomorrow)[0], kept(&tomorrow).len()), ("right", 0));
    assert_eq!(tomorrow.harmony[0].situation.unwrap().used_sessions, 4);
    Ok(())
}

#[test]
fn a_second_rejection_ends_it_until_the_next_use() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = rejected_once(&dir)?;
    // The same run saying so again is still one report.
    report(&brain, "apr", LEDGER, Wrong)?;
    assert_eq!(kept(&read(&brain, LEDGER, in_view())?), ["right"]);
    report(&brain, "may", LEDGER, Wrong)?;
    let turn = read(&brain, LEDGER, in_view())?;
    assert_eq!(turn.harmony, read(&brain, LEDGER, by_place())?.harmony);
    assert!(!order(&turn).contains(&"right"));
    report(&brain, "jun", LEDGER, Used)?;
    report(&brain, "jul", LEDGER, Wrong)?;
    assert_eq!(kept(&read(&brain, LEDGER, in_view())?), ["right"]);
    Ok(())
}

#[test]
fn only_uses_here_earn_the_place() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = rejected_once(&dir)?;
    // Nothing was used under these observations.
    let other = read(&brain, ARCHIVE, in_view())?;
    assert_eq!(other.harmony, read(&brain, ARCHIVE, by_place())?.harmony);
    // The only use here came from the run that also rejected it.
    let dir = TempDir::new()?;
    let brain = sources(&dir)?;
    report(&brain, "jan", LEDGER, Used)?;
    report(&brain, "jan", LEDGER, Wrong)?;
    assert!(kept(&read(&brain, LEDGER, in_view())?).is_empty());
    // The same if it rejected it under other observations.
    let dir = TempDir::new()?;
    let brain = sources(&dir)?;
    report(&brain, "jan", LEDGER, Used)?;
    report(&brain, "jan", ARCHIVE, Wrong)?;
    assert!(kept(&read(&brain, LEDGER, in_view())?).is_empty());
    Ok(())
}

#[test]
fn the_budgets_and_supported_sources_come_first() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = rejected_once(&dir)?;
    let at = |n, bytes, config| deliver(&brain, "today", LEDGER, config, Team, (n, bytes));
    // The only place is never given away.
    assert_eq!(
        at(1, BYTES, in_view())?.harmony,
        at(1, BYTES, by_place())?.harmony
    );
    // A delivery that is not full keeps nothing. Two short notes fill these
    // bytes, although one of them and the longer note would fit as well.
    let short = "Export recovery notes about alpha".len() + 1;
    let long = "Export recovery by clearing stale staging locks".len() + 1;
    assert!(short + long < 3 * short);
    let tight = at(3, short + long, in_view())?;
    assert_eq!((order(&tight).len(), kept(&tight).len()), (2, 0));
    // A full one does not go over its bytes for the longer kept note.
    let room = |bytes| -> anyhow::Result<_> { Ok(kept(&at(2, bytes, in_view())?).len()) };
    assert_eq!((room(short + long - 1)?, room(short + long)?), (0, 1));
    // Both places behind the first are supported here. None is taken.
    for id in ["s1", "s2"] {
        let used = [("other-3", Used), ("other-4", Used), ("other-2", Used)];
        report_as(&brain, id, LEDGER, Team, &used)?;
    }
    let turn = read(&brain, LEDGER, in_view())?;
    assert!(turn.harmony.iter().all(|t| t.situation.is_some()) && kept(&turn).is_empty());
    Ok(())
}

#[test]
fn an_edit_a_deletion_or_a_missing_clearance_ends_it() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = rejected_once(&dir)?;
    // A private second rejection ends it only for the reader who may see it.
    report_as(&brain, "may", LEDGER, Private, &[("right", Wrong)])?;
    assert_eq!(kept(&read(&brain, LEDGER, in_view())?), ["right"]);
    let owner = deliver(&brain, "today", LEDGER, in_view(), Private, (3, BYTES))?;
    assert!(kept(&owner).is_empty());
    brain.remember("right", "Export recovery, rewritten", Team)?;
    assert!(kept(&read(&brain, LEDGER, in_view())?).is_empty());

    let dir = TempDir::new()?;
    let brain = rejected_once(&dir)?;
    brain.forget("right")?;
    let turn = read(&brain, LEDGER, in_view())?;
    assert!(!order(&turn).contains(&"right") && kept(&turn).is_empty());
    Ok(())
}

#[test]
fn reranking_by_the_ledger_leaves_it_last() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = rejected_once(&dir)?;
    let request = TurnRequest::query(QUERY, Team)
        .with_observations(LEDGER)
        .with_context(RecognitionContext::empty().with_session("today"));
    let plan = brain.prepare_turn(&request);
    let turn = plan
        .with_situated_harmony(None, in_view(), 3, BYTES)
        .with_ledger_outcomes()
        .deliver()?;
    assert_eq!((order(&turn)[2], kept(&turn)), ("right", vec!["right"]));
    let row = turn.outcome_adjustments.iter().find(|a| a.key == "right");
    assert!(row.unwrap().flagged_dispute);
    Ok(())
}

#[test]
fn a_use_elsewhere_does_not_answer_a_rejection_here() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = rejected_once(&dir)?;
    report(&brain, "may", ARCHIVE, Used)?;
    let turn = read(&brain, LEDGER, in_view())?;
    assert_eq!((order(&turn)[2], kept(&turn)), ("right", vec!["right"]));
    // The first rejection still counts here, so this is the second.
    report(&brain, "jun", LEDGER, Wrong)?;
    assert!(kept(&read(&brain, LEDGER, in_view())?).is_empty());
    Ok(())
}

#[test]
fn a_source_that_does_not_match_the_query_is_not_forced_in() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = sources(&dir)?;
    let apart = spectral::RememberOpts {
        visibility: Team,
        episode_id: Some("garden".into()),
        ..Default::default()
    };
    brain.remember_with("silent", "Fill a bird bath daily", apart)?;
    // The query alone does not find it, whatever the room.
    let all = |config| deliver(&brain, "today", ARCHIVE, config, Team, (7, BYTES));
    assert!(!order(&all(HarmonyConfig::full())?).contains(&"silent"));
    // Found by its own words, then known here by its uses alone.
    let use_it = |id: &str, outcome| -> anyhow::Result<()> {
        let request = TurnRequest::query("fill bird bath", Team)
            .with_observations(LEDGER)
            .with_context(RecognitionContext::empty().with_session(id));
        let plan = brain.prepare_turn(&request);
        let plan = plan.with_situated_harmony(None, HarmonyConfig::full(), 6, BYTES);
        let turn = plan.deliver()?;
        brain.record_turn_outcome(&turn.turn.receipt, &[("silent", outcome)])?;
        Ok(())
    };
    for id in ["jan", "feb", "mar"] {
        use_it(id, Used)?;
    }
    assert!(order(&read(&brain, LEDGER, in_view())?).contains(&"silent"));
    use_it("apr", Wrong)?;
    let turn = read(&brain, LEDGER, in_view())?;
    assert!(!order(&turn).contains(&"silent") && kept(&turn).is_empty());
    assert_eq!(turn.harmony, read(&brain, LEDGER, by_place())?.harmony);
    Ok(())
}

#[test]
fn trust_is_restored_only_where_it_was_lost() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = sources(&dir)?;
    // The demotion alone: the text match after it against the one before,
    // without what the uses here add.
    let demotion = |cues: &[&str]| -> anyhow::Result<f64> {
        let config = HarmonyConfig {
            enable_ledger_veto: true,
            judge_by_place: true,
            ..HarmonyConfig::lexical_only()
        };
        let turn = deliver(&brain, "today", cues, config, Team, (6, BYTES))?;
        let row = turn.harmony.iter().find(|t| t.key == "right").unwrap();
        let added = row.situation.map_or(0.0, |prior| prior.contribution);
        Ok((row.fused_score - added) / row.lexical_score)
    };
    let near = |found: f64, expected: f64| assert!((found - expected).abs() < 1e-9, "{found}");
    report(&brain, "jan", LEDGER, Wrong)?;
    report(&brain, "feb", ARCHIVE, Used)?;
    // A use elsewhere clears it there and not here.
    near(demotion(LEDGER)?, 1.0 / 1.55);
    near(demotion(ARCHIVE)?, 1.0);
    report(&brain, "mar", LEDGER, Used)?;
    near(demotion(LEDGER)?, 1.0);
    // A new rejection there weighs in both places until a use follows it.
    report(&brain, "apr", ARCHIVE, Wrong)?;
    near(demotion(LEDGER)?, 1.0 / 1.55);
    report(&brain, "may", LEDGER, Used)?;
    near(demotion(LEDGER)?, 1.0);
    near(demotion(ARCHIVE)?, 1.0 / 1.55);
    // A rejection elsewhere is answered by a use anywhere, also over there.
    report(&brain, "jun", ARCHIVE, Used)?;
    report(&brain, "jul", ARCHIVE, Wrong)?;
    report(&brain, "aug", ARCHIVE, Used)?;
    near(demotion(LEDGER)?, 1.0);
    // A run that used and rejected it weighs less, until a use follows it.
    report(&brain, "sep", LEDGER, Used)?;
    report(&brain, "sep", LEDGER, Wrong)?;
    near(demotion(LEDGER)?, 0.65);
    Ok(())
}

#[test]
fn both_options_are_off_by_default_and_the_second_needs_the_first() -> anyhow::Result<()> {
    for config in [
        HarmonyConfig::full(),
        HarmonyConfig::lexical_only(),
        HarmonyConfig::default(),
    ] {
        assert!(!config.judge_by_place && !config.keep_suspended_in_view);
    }
    let dir = TempDir::new()?;
    let brain = rejected_once(&dir)?;
    let alone = HarmonyConfig {
        keep_suspended_in_view: true,
        ..HarmonyConfig::full()
    };
    for cues in [LEDGER, ARCHIVE] {
        let default = read(&brain, cues, HarmonyConfig::full())?;
        assert_eq!(read(&brain, cues, alone.clone())?.harmony, default.harmony);
    }
    Ok(())
}
