//! Does a source keep the record it earned under one set of observations
//! after it was rejected under another? By default no. A rejection anywhere
//! cancels support everywhere. `judge_by_place` is the opt-in.
use spectral::{
    Brain, EvidenceTurn, HarmonyConfig,
    MemoryOutcome::{self, Ignored, Used, Wrong},
    RecognitionContext, RenderOptions, SituationBasis, SituationSupport, SituationVerdict,
    TurnRequest,
    Visibility::{self, Private, Team},
};
use tempfile::TempDir;

const LEDGER: &[&str] = &[
    "Opened monthly ledger",
    "Wrote to staging",
    "Export stopped at row 219",
];
const ARCHIVE: &[&str] = &[
    "Opened annual archive",
    "Connected to remote storage",
    "Export stopped at row 219",
];
// The same run as LEDGER with another row number, and LEDGER one step later.
const LEDGER_AGAIN: &[&str] = &[
    "Opened monthly ledger",
    "Wrote to staging",
    "Export stopped at row 220",
];
const LEDGER_LATER: &[&str] = &[
    "Opened monthly ledger",
    "Wrote to staging",
    "Export stopped at row 219",
    "Retried the export",
];
const QUERY: &str = "export recovery notes";
const STAGING: &str = "Export recovery notes for clearing stale staging locks";

fn session(id: &str) -> RecognitionContext {
    RecognitionContext::empty().with_session(id)
}

fn report_as(
    brain: &Brain,
    id: &str,
    cues: &[&str],
    visibility: Visibility,
    feedback: &[(&str, MemoryOutcome)],
) -> anyhow::Result<()> {
    let turn = brain.turn_in_situation(
        &TurnRequest::query(QUERY, visibility)
            .with_observations(cues)
            .with_context(session(id)),
    )?;
    brain.record_turn_outcome(&turn.receipt, feedback)?;
    Ok(())
}

fn report(
    brain: &Brain,
    id: &str,
    cues: &[&str],
    feedback: &[(&str, MemoryOutcome)],
) -> anyhow::Result<()> {
    report_as(brain, id, cues, Team, feedback)
}

fn sources(dir: &TempDir) -> anyhow::Result<Brain> {
    let brain = Brain::open(dir.path())?;
    for (key, text) in [
        ("staging", STAGING),
        (
            "storage",
            "Export recovery notes for refreshing remote storage credentials",
        ),
        (
            "legacy",
            "Export recovery notes for the retired migration service",
        ),
    ] {
        brain.remember(key, text, Team)?;
    }
    Ok(brain)
}

/// The reports of `examples/situation_outcomes.rs`, unchanged. Each source
/// was rejected somewhere. `staging` was reported used twice under LEDGER
/// and `storage` twice under ARCHIVE.
fn two_windows(dir: &TempDir) -> anyhow::Result<Brain> {
    let brain = sources(dir)?;
    for (id, cues, a, b, c) in [
        ("jan", LEDGER, Used, Wrong, Used),
        ("feb", LEDGER, Used, Ignored, Wrong),
        ("mar", ARCHIVE, Wrong, Used, Ignored),
        ("apr", ARCHIVE, Ignored, Used, Ignored),
    ] {
        report(
            &brain,
            id,
            cues,
            &[("staging", a), ("storage", b), ("legacy", c)],
        )?;
    }
    Ok(brain)
}

fn scoped() -> HarmonyConfig {
    HarmonyConfig {
        judge_by_place: true,
        ..HarmonyConfig::full()
    }
}

fn read_as(
    brain: &Brain,
    cues: &[&str],
    config: HarmonyConfig,
    visibility: Visibility,
) -> anyhow::Result<EvidenceTurn> {
    let request = TurnRequest::query(QUERY, visibility)
        .with_observations(cues)
        .with_context(session("today"));
    Ok(brain
        .prepare_turn(&request)
        .with_situated_harmony(None, config, 3, 2000)
        .deliver()?)
}

fn read(brain: &Brain, cues: &[&str], config: HarmonyConfig) -> anyhow::Result<EvidenceTurn> {
    read_as(brain, cues, config, Team)
}

fn order(turn: &EvidenceTurn) -> Vec<&str> {
    turn.turn.hits.iter().map(|hit| hit.key.as_str()).collect()
}

fn support(turn: &EvidenceTurn, key: &str) -> Option<SituationSupport> {
    turn.harmony
        .iter()
        .find(|trace| trace.key == key)
        .unwrap_or_else(|| panic!("{key} was not delivered"))
        .situation
}

fn verdict(turn: &EvidenceTurn, key: &str) -> Option<SituationVerdict> {
    turn.prior_outcomes
        .iter()
        .find(|row| row.memory.key == key)
        .map(|row| row.verdict())
}

#[test]
fn by_default_a_rejection_anywhere_cancels_support_everywhere() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    drop(two_windows(&dir)?);
    let brain = Brain::open(dir.path())?;
    for config in [HarmonyConfig::full(), HarmonyConfig::lexical_only()] {
        let ledger = read(&brain, LEDGER, config.clone())?;
        let veto = config.enable_ledger_veto;
        let archive = read(&brain, ARCHIVE, config)?;
        // What the agent observed changes nothing about the delivery.
        assert_eq!(order(&ledger), order(&archive));
        // With vetoes, three disputed messages cannot boost the middle
        // message by proximity. With vetoes off, keep the lexical control.
        assert_eq!(order(&ledger)[0], if veto { "staging" } else { "storage" });
        for turn in [&ledger, &archive] {
            assert!(turn.harmony.iter().all(|trace| trace.situation.is_none()));
        }
    }
    // The reports themselves say which source was used where.
    let ledger = read(&brain, LEDGER, HarmonyConfig::full())?;
    assert_eq!(
        verdict(&ledger, "staging"),
        Some(SituationVerdict::RepeatedUse)
    );
    assert_eq!(
        verdict(&ledger, "storage"),
        Some(SituationVerdict::Rejected)
    );
    assert_eq!(
        verdict(&ledger, "legacy"),
        Some(SituationVerdict::Contested)
    );
    Ok(())
}

#[test]
fn on_request_a_source_keeps_the_support_it_earned_under_these_observations() -> anyhow::Result<()>
{
    let dir = TempDir::new()?;
    drop(two_windows(&dir)?);
    let brain = Brain::open(dir.path())?;
    for (cues, used_here, rejected_here) in [
        (LEDGER, "staging", "storage"),
        (ARCHIVE, "storage", "staging"),
    ] {
        for base in [HarmonyConfig::full(), HarmonyConfig::lexical_only()] {
            let config = HarmonyConfig {
                judge_by_place: true,
                ..base
            };
            let turn = read(&brain, cues, config)?;
            assert_eq!(order(&turn)[0], used_here, "{cues:?}");
            let kept = support(&turn, used_here).expect("support under these observations");
            assert_eq!(kept.basis, SituationBasis::Exact);
            assert_eq!(kept.used_sessions, 2);
            assert_eq!(kept.ignored_sessions, 0);
            assert_eq!(kept.disputed_elsewhere, 1);
            assert!(kept.contribution > 0.0);
            // Nothing else gains. A rejection or a contest here still blocks.
            assert_eq!(support(&turn, rejected_here), None);
            assert_eq!(support(&turn, "legacy"), None);
            // The source stays vetoed for every other kind of lift.
            assert_eq!(turn.harmony_telemetry.as_ref().unwrap().ledger_vetoed, 3);
            let pack = turn.render_evidence_pack(&RenderOptions::published());
            assert!(
                pack.contains("rejected in 1 sessions under other observations"),
                "{pack}"
            );
        }
    }
    Ok(())
}

#[test]
fn a_rejection_elsewhere_weakens_the_support_and_stays_on_the_match() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = Brain::open(dir.path())?;
    brain.remember("clean", "Export recovery notes for the first queue", Team)?;
    brain.remember(
        "doubted",
        "Export recovery notes for the second queue",
        Team,
    )?;
    for id in ["one", "two"] {
        report(&brain, id, LEDGER, &[("clean", Used), ("doubted", Used)])?;
    }
    report(&brain, "three", ARCHIVE, &[("doubted", Wrong)])?;
    // No word of this request matches either source. Only prior use can.
    let request = TurnRequest::query("xzyvq", Team)
        .with_observations(LEDGER)
        .with_context(session("today"));
    let turn = brain
        .prepare_turn(&request)
        .with_situated_harmony(None, scoped(), 3, 2000)
        .deliver()?;
    assert_eq!(order(&turn), ["clean", "doubted"]);
    let clean = support(&turn, "clean").unwrap();
    let doubted = support(&turn, "doubted").unwrap();
    assert_eq!((clean.used_sessions, clean.disputed_elsewhere), (2, 0));
    assert_eq!((doubted.used_sessions, doubted.disputed_elsewhere), (2, 1));
    assert!(clean.contribution > doubted.contribution);
    // Without the request only the clean source is recovered.
    let default = brain
        .prepare_turn(&request)
        .with_situated_harmony(None, HarmonyConfig::full(), 3, 2000)
        .deliver()?;
    assert_eq!(order(&default), ["clean"]);
    Ok(())
}

#[test]
fn a_rejection_under_one_window_leaves_another_window_its_own_record() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = sources(&dir)?;
    for (id, cues) in [
        ("jan", LEDGER),
        ("feb", LEDGER),
        ("mar", ARCHIVE),
        ("apr", ARCHIVE),
    ] {
        report(&brain, id, cues, &[("staging", Used)])?;
    }
    for cues in [LEDGER, ARCHIVE] {
        let before = support(&read(&brain, cues, scoped())?, "staging").unwrap();
        assert_eq!((before.used_sessions, before.disputed_elsewhere), (2, 0));
    }
    // A later session rejects the source under the ledger window.
    report(&brain, "may", LEDGER, &[("staging", Wrong)])?;
    drop(brain);
    let brain = Brain::open(dir.path())?;
    let ledger = read(&brain, LEDGER, scoped())?;
    assert_eq!(support(&ledger, "staging"), None);
    assert_eq!(*order(&ledger).last().unwrap(), "staging");
    let archive = read(&brain, ARCHIVE, scoped())?;
    let kept = support(&archive, "staging").unwrap();
    assert_eq!((kept.used_sessions, kept.disputed_elsewhere), (2, 1));
    assert_eq!(order(&archive)[0], "staging");
    // The default loses the record under both windows.
    for cues in [LEDGER, ARCHIVE] {
        let turn = read(&brain, cues, HarmonyConfig::full())?;
        assert_eq!(support(&turn, "staging"), None);
        assert_eq!(*order(&turn).last().unwrap(), "staging");
    }
    Ok(())
}

#[test]
fn a_later_rejection_under_these_observations_removes_the_support() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = two_windows(&dir)?;
    assert!(support(&read(&brain, LEDGER, scoped())?, "staging").is_some());
    report(&brain, "may", LEDGER, &[("staging", Wrong)])?;
    let ledger = read(&brain, LEDGER, scoped())?;
    assert_eq!(support(&ledger, "staging"), None);
    assert_ne!(order(&ledger)[0], "staging");
    assert_eq!(
        verdict(&ledger, "staging"),
        Some(SituationVerdict::Contested)
    );
    // The other window keeps its own record.
    let archive = read(&brain, ARCHIVE, scoped())?;
    assert_eq!(support(&archive, "storage").unwrap().disputed_elsewhere, 1);
    Ok(())
}

#[test]
fn a_rejection_without_linked_observations_still_vetoes() -> anyhow::Result<()> {
    // Alone in its session, or beside a rejection that was placed elsewhere.
    for id in ["plain", "mar"] {
        let dir = TempDir::new()?;
        let brain = two_windows(&dir)?;
        assert!(support(&read(&brain, LEDGER, scoped())?, "staging").is_some());
        let plain = brain.turn(&TurnRequest::query(QUERY, Team).with_context(session(id)))?;
        brain.record_turn_outcome(&plain.receipt, &[("staging", Wrong)])?;
        assert_eq!(support(&read(&brain, LEDGER, scoped())?, "staging"), None);
    }
    Ok(())
}

#[test]
fn a_rejection_in_a_run_with_the_same_template_still_vetoes() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = two_windows(&dir)?;
    report(&brain, "may", LEDGER_AGAIN, &[("staging", Wrong)])?;
    assert_eq!(support(&read(&brain, LEDGER, scoped())?, "staging"), None);
    Ok(())
}

#[test]
fn a_rejection_whose_link_the_owner_removed_still_vetoes() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = two_windows(&dir)?;
    assert!(support(&read(&brain, LEDGER, scoped())?, "staging").is_some());
    assert!(brain.unlink_situation(ARCHIVE)? > 0);
    assert_eq!(support(&read(&brain, LEDGER, scoped())?, "staging"), None);
    Ok(())
}

/// One session is one run. A run that reported on the source under these
/// observations, and rejected it at any point, rejected it here. The window
/// its rejection was linked to does not matter.
#[test]
fn a_run_that_reported_here_and_rejected_the_source_anywhere_still_vetoes() -> anyhow::Result<()> {
    for (earlier, seen, later) in [
        // Used here, found wrong one step later.
        (Used, LEDGER, LEDGER_LATER),
        // Passed over here, found wrong one step later.
        (Ignored, LEDGER, LEDGER_LATER),
        // Used here, rejected under unrelated observations.
        (Used, LEDGER, ARCHIVE),
        // Used in a run with the same template as here.
        (Used, LEDGER_AGAIN, ARCHIVE),
    ] {
        let dir = TempDir::new()?;
        let brain = sources(&dir)?;
        for id in ["jan", "feb"] {
            report(&brain, id, LEDGER, &[("staging", Used)])?;
        }
        report(&brain, "mar", seen, &[("staging", earlier)])?;
        assert!(support(&read(&brain, LEDGER, scoped())?, "staging").is_some());
        report(&brain, "mar", later, &[("staging", Wrong)])?;
        assert_eq!(
            support(&read(&brain, LEDGER, scoped())?, "staging"),
            None,
            "{earlier:?} {seen:?} {later:?}"
        );
    }
    Ok(())
}

#[test]
fn a_run_that_used_and_rejected_the_source_only_elsewhere_leaves_this_record() -> anyhow::Result<()>
{
    let dir = TempDir::new()?;
    let brain = sources(&dir)?;
    for id in ["jan", "feb"] {
        report(&brain, id, LEDGER, &[("staging", Used)])?;
    }
    for outcome in [Used, Wrong] {
        report(&brain, "mar", ARCHIVE, &[("staging", outcome)])?;
    }
    let kept = support(&read(&brain, LEDGER, scoped())?, "staging").unwrap();
    assert_eq!((kept.used_sessions, kept.disputed_elsewhere), (2, 1));
    assert_eq!(
        support(&read(&brain, LEDGER, HarmonyConfig::full())?, "staging"),
        None
    );
    Ok(())
}

#[test]
fn support_from_a_template_follows_the_same_rule() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = sources(&dir)?;
    for id in ["jan", "feb"] {
        report(&brain, id, LEDGER_AGAIN, &[("staging", Used)])?;
    }
    report(&brain, "mar", ARCHIVE, &[("staging", Wrong)])?;
    let kept = support(&read(&brain, LEDGER, scoped())?, "staging").unwrap();
    assert_eq!(kept.basis, SituationBasis::Template);
    assert_eq!((kept.used_sessions, kept.disputed_elsewhere), (2, 1));
    report(&brain, "apr", LEDGER_AGAIN, &[("staging", Wrong)])?;
    assert_eq!(support(&read(&brain, LEDGER, scoped())?, "staging"), None);
    Ok(())
}

/// A limit to weigh before turning the option on. A live window grows with
/// every observation and windows are compared by fingerprint. A run that was
/// never served the source under these observations, and rejected it under a
/// window one step longer, rejected it under another window and does not veto
/// here.
#[test]
fn a_longer_window_counts_as_other_observations_unless_the_run_was_served_here(
) -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = sources(&dir)?;
    for id in ["jan", "feb"] {
        report(&brain, id, LEDGER, &[("staging", Used)])?;
    }
    report(&brain, "mar", LEDGER_LATER, &[("staging", Wrong)])?;
    let kept = support(&read(&brain, LEDGER, scoped())?, "staging").unwrap();
    assert_eq!(kept.disputed_elsewhere, 1);
    assert_eq!(
        support(&read(&brain, LEDGER, HarmonyConfig::full())?, "staging"),
        None
    );
    // A run that was served it here does, even if it reported on another
    // source only.
    report(&brain, "apr", LEDGER, &[("storage", Used)])?;
    report(&brain, "apr", LEDGER_LATER, &[("staging", Wrong)])?;
    assert_eq!(support(&read(&brain, LEDGER, scoped())?, "staging"), None);
    Ok(())
}

#[test]
fn a_reader_never_learns_of_a_rejection_outside_their_clearance() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = sources(&dir)?;
    for id in ["jan", "feb"] {
        report(&brain, id, LEDGER, &[("staging", Used)])?;
    }
    report_as(&brain, "mar", ARCHIVE, Private, &[("staging", Wrong)])?;
    let team = support(&read(&brain, LEDGER, scoped())?, "staging").unwrap();
    assert_eq!((team.used_sessions, team.disputed_elsewhere), (2, 0));
    let owner = support(&read_as(&brain, LEDGER, scoped(), Private)?, "staging").unwrap();
    assert_eq!((owner.used_sessions, owner.disputed_elsewhere), (2, 1));
    assert!(team.contribution > owner.contribution);
    Ok(())
}

#[test]
fn a_report_outside_a_readers_clearance_places_no_run_here() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = sources(&dir)?;
    for id in ["jan", "feb"] {
        report(&brain, id, LEDGER, &[("staging", Used)])?;
    }
    report_as(&brain, "mar", LEDGER, Private, &[("staging", Ignored)])?;
    report(&brain, "mar", ARCHIVE, &[("staging", Wrong)])?;
    // The team cannot see that this run passed over the source here.
    let team = support(&read(&brain, LEDGER, scoped())?, "staging").unwrap();
    assert_eq!((team.ignored_sessions, team.disputed_elsewhere), (0, 1));
    // The owner can, and for them the run rejected the source here.
    let owner = read_as(&brain, LEDGER, scoped(), Private)?;
    assert_eq!(support(&owner, "staging"), None);
    Ok(())
}

/// Reports belong to one observed version of a source. An edit ends the
/// record, uses and rejections alike, and restoring the old text does not
/// revive it.
#[test]
fn an_edit_or_a_deletion_ends_the_record_and_a_restore_does_not_revive_it() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = two_windows(&dir)?;
    assert!(support(&read(&brain, LEDGER, scoped())?, "staging").is_some());
    for text in ["Export recovery notes, rewritten", STAGING] {
        brain.remember("staging", text, Team)?;
        for config in [scoped(), HarmonyConfig::full()] {
            let turn = read(&brain, LEDGER, config)?;
            assert_eq!(support(&turn, "staging"), None);
            assert_eq!(verdict(&turn, "staging"), None);
        }
    }
    // A new report about the restored text starts a new record.
    report(&brain, "jun", LEDGER, &[("staging", Used)])?;
    let fresh = support(&read(&brain, LEDGER, scoped())?, "staging").unwrap();
    assert_eq!((fresh.used_sessions, fresh.disputed_elsewhere), (1, 0));
    brain.forget("staging")?;
    drop(brain);
    let brain = Brain::open(dir.path())?;
    let gone = read(&brain, LEDGER, scoped())?;
    assert!(!order(&gone).contains(&"staging"));
    assert_eq!(verdict(&gone, "staging"), None);
    brain.remember("staging", STAGING, Team)?;
    let again = read(&brain, LEDGER, scoped())?;
    assert_eq!(support(&again, "staging"), None);
    assert_eq!(verdict(&again, "staging"), None);
    Ok(())
}

#[test]
fn reading_earns_nothing_and_one_report_counts_once() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = two_windows(&dir)?;
    let used = |brain: &Brain| -> anyhow::Result<usize> {
        Ok(brain
            .situation_outcomes(LEDGER, Team, &session("audit"))?
            .iter()
            .find(|row| row.memory.key == "staging")
            .map_or(0, |row| row.used_sessions))
    };
    let turn = read(&brain, LEDGER, scoped())?;
    assert_eq!(order(&turn)[0], "staging");
    assert_eq!(used(&brain)?, 2);
    brain.record_turn_outcome(&turn.turn.receipt, &[("staging", Used)])?;
    assert_eq!(used(&brain)?, 3);
    let _ = brain.record_turn_outcome(&turn.turn.receipt, &[("staging", Used)]);
    assert_eq!(used(&brain)?, 3);
    Ok(())
}

/// One rejection elsewhere leaves two uses here in the lead. Each further
/// one lowers the support, and six leave the source behind two that nobody
/// reported on. It keeps the demotion of its own match throughout.
#[test]
fn enough_rejections_elsewhere_outweigh_the_uses_here() -> anyhow::Result<()> {
    let dir = TempDir::new()?;
    let brain = sources(&dir)?;
    for id in ["jan", "feb"] {
        report(&brain, id, LEDGER, &[("staging", Used)])?;
    }
    let mut last = f64::INFINITY;
    for (count, room) in ["attic", "cellar", "garage", "hall", "loft", "shed"]
        .into_iter()
        .enumerate()
    {
        let opened = format!("Opened the {room} cabinet");
        let cues = [opened.as_str(), "Counted the shelves", "The lights failed"];
        report(&brain, room, &cues, &[("staging", Wrong)])?;
        let turn = read(&brain, LEDGER, scoped())?;
        let kept = support(&turn, "staging").unwrap();
        assert_eq!(kept.disputed_elsewhere, count + 1);
        assert!(kept.contribution < last, "{count}");
        last = kept.contribution;
        if count == 0 {
            assert_eq!(order(&turn)[0], "staging");
        }
        if count == 5 {
            // Storage no longer borrows a match from the disputed guide.
            assert_eq!(order(&turn), ["legacy", "storage", "staging"]);
        }
    }
    Ok(())
}

/// Rejections under other observations arrive while this thread reads. A
/// read never counts more of them than were committed, or fewer than an
/// earlier read did. Enough of them outweigh two uses here, and one
/// rejection of this run ends the support.
#[test]
fn reads_stay_consistent_while_rejections_arrive() -> anyhow::Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::sync::Arc;
    const VAULTS: [&str; 16] = [
        "amber", "birch", "cedar", "dune", "ember", "fjord", "grove", "harbor", "island",
        "juniper", "kelp", "lagoon", "meadow", "north", "orchard", "pier",
    ];
    let dir = TempDir::new()?;
    let brain = Arc::new(sources(&dir)?);
    for id in ["jan", "feb"] {
        report(&brain, id, LEDGER, &[("staging", Used)])?;
    }
    let committed = Arc::new(AtomicUsize::new(0));
    let writer = {
        let (brain, committed) = (brain.clone(), committed.clone());
        std::thread::spawn(move || -> anyhow::Result<()> {
            for vault in VAULTS {
                let opened = format!("Opened the {vault} vault");
                let cues = [opened.as_str(), "Counted the shelves", "The lights failed"];
                report(&brain, vault, &cues, &[("staging", Wrong)])?;
                committed.fetch_add(1, SeqCst);
            }
            Ok(())
        })
    };
    let (mut reads, mut seen) = (0, 0);
    while !writer.is_finished() || reads == 0 {
        let before = committed.load(SeqCst);
        match read(&brain, LEDGER, scoped()) {
            Ok(turn) => {
                // A read that straddles a commit keeps the veto instead.
                if let Some(kept) = support(&turn, "staging") {
                    let count = kept.disputed_elsewhere;
                    assert!(before.max(seen) <= count, "{before} {seen} {count}");
                    assert!(count <= committed.load(SeqCst) + 1);
                    seen = count;
                }
                reads += 1;
            }
            // The engine refuses a read that a write overtook.
            Err(err) => assert!(err.to_string().contains("changed"), "{err}"),
        }
    }
    writer.join().expect("writer")?;
    let turn = read(&brain, LEDGER, scoped())?;
    let kept = support(&turn, "staging").unwrap();
    assert_eq!(
        (kept.used_sessions, kept.disputed_elsewhere),
        (2, VAULTS.len())
    );
    assert_eq!(*order(&turn).last().unwrap(), "staging");
    report(&brain, "late", LEDGER_AGAIN, &[("staging", Wrong)])?;
    assert_eq!(support(&read(&brain, LEDGER, scoped())?, "staging"), None);
    Ok(())
}

/// Reranking by ledger outcomes after packing keeps its own rule. Any prior
/// rejection demotes and flags the source there, wherever it was reported.
/// Next to a source nobody reported on, that cancels the lift.
#[test]
fn reranking_by_ledger_outcomes_still_demotes_and_flags_the_source() -> anyhow::Result<()> {
    let reranked = |brain: &Brain| -> anyhow::Result<EvidenceTurn> {
        let request = TurnRequest::query(QUERY, Team)
            .with_observations(LEDGER)
            .with_context(session("today"));
        Ok(brain
            .prepare_turn(&request)
            .with_situated_harmony(None, scoped(), 3, 2000)
            .with_ledger_outcomes()
            .deliver()?)
    };
    let flagged = |turn: &EvidenceTurn, from: usize, to: usize| {
        assert_eq!(support(turn, "staging").unwrap().disputed_elsewhere, 1);
        let row = turn
            .outcome_adjustments
            .iter()
            .find(|row| row.key == "staging")
            .unwrap();
        assert!(row.flagged_dispute);
        assert_eq!(row.wrong_sessions, 1);
        assert_eq!(row.multiplier, 0.35);
        assert_eq!(row.situation, Some(SituationVerdict::RepeatedUse));
        assert_eq!((row.original_rank, row.final_rank), (from, to));
    };
    // Every source was rejected somewhere, so all three are demoted alike.
    let dir = TempDir::new()?;
    let brain = two_windows(&dir)?;
    let turn = reranked(&brain)?;
    assert_eq!(order(&turn), ["staging", "legacy", "storage"]);
    flagged(&turn, 0, 0);

    // The other two sources have no reports at all.
    let dir = TempDir::new()?;
    let brain = sources(&dir)?;
    for id in ["jan", "feb"] {
        report(&brain, id, LEDGER, &[("staging", Used)])?;
    }
    report(&brain, "mar", ARCHIVE, &[("staging", Wrong)])?;
    assert_eq!(
        order(&read(&brain, LEDGER, scoped())?),
        ["staging", "legacy", "storage"]
    );
    let turn = reranked(&brain)?;
    assert_eq!(order(&turn), ["legacy", "storage", "staging"]);
    flagged(&turn, 0, 2);
    Ok(())
}
