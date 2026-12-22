//! `judge_by_place`, written a second time as a plain model of its
//! description, against the database on random histories.
use spectral::{
    Brain, HarmonyConfig, HarmonyMatch,
    MemoryOutcome::{self, Ignored, Used, Wrong},
    RecognitionContext, TurnRequest,
    Visibility::{self, Private, Team},
};
use std::collections::{BTreeMap, BTreeSet};
use tempfile::TempDir;

const QUERY: &str = "export recovery notes";
/// The first two differ only in a number, so they share a template.
const WINDOWS: [&[&str]; 4] = [
    &["Opened ledger", "Wrote to staging", "Stopped at row 219"],
    &["Opened ledger", "Wrote to staging", "Stopped at row 220"],
    &[
        "Opened ledger",
        "Wrote to staging",
        "Stopped at row 219",
        "Retried",
    ],
    &[
        "Opened archive",
        "Connected to storage",
        "Stopped at row 219",
    ],
];
const TEMPLATE: [usize; 4] = [0, 0, 2, 3];

/// One delivery of the source to one run.
struct Delivery {
    run: usize,
    private: bool,
    /// The window its rows still prove, if any.
    placed: Option<usize>,
    report: Option<MemoryOutcome>,
}

struct Random(u64);
impl Random {
    fn below(&mut self, n: u64) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) % n) as usize
    }
}

/// Uses, rejecting runs elsewhere, rejecting runs here.
type Support = Option<(usize, usize, usize)>;

fn model(all: &[Delivery], live: usize, reader: Visibility) -> Support {
    let seen: Vec<(usize, &Delivery)> = all
        .iter()
        .enumerate()
        .filter(|(_, d)| reader == Private || !d.private)
        .collect();
    let same = |d: &Delivery| d.placed == Some(live);
    let like = |d: &Delivery| d.placed.is_some_and(|w| TEMPLATE[w] == TEMPLATE[live]);
    // Each run's newest rejection. The order of the list is that of the commits.
    let mut rejected = BTreeMap::new();
    for (at, d) in seen.iter().filter(|(_, d)| d.report == Some(Wrong)) {
        rejected.insert(d.run, *at);
    }
    let here: BTreeSet<usize> = seen
        .iter()
        .filter(|(_, d)| rejected.contains_key(&d.run) && (d.placed.is_none() || like(d)))
        .map(|(_, d)| d.run)
        .collect();
    let newest_here = here.iter().map(|run| rejected[run]).max();
    let exact = seen.iter().any(|(_, d)| same(d) && d.report.is_some());
    let mut uses = BTreeMap::new();
    for (at, d) in &seen {
        let counts = if exact { same(d) } else { like(d) };
        if counts && d.report == Some(Used) && !rejected.contains_key(&d.run) {
            uses.insert(d.run, *at);
        }
    }
    let later = uses
        .values()
        .any(|at| newest_here.is_none_or(|bad| *at > bad));
    let enough = uses.len() >= if exact { 1 } else { 2 };
    (enough && (here.is_empty() || later)).then_some((
        uses.len(),
        rejected.len() - here.len(),
        here.len(),
    ))
}

/// The demotion of the source's own match, or nothing if no run rejected it.
fn demotion(all: &[Delivery], live: usize, reader: Visibility) -> Option<f64> {
    let seen: Vec<(usize, &Delivery)> = all
        .iter()
        .enumerate()
        .filter(|(_, d)| reader == Private || !d.private)
        .collect();
    let like = |d: &Delivery| d.placed.is_some_and(|w| TEMPLATE[w] == TEMPLATE[live]);
    let runs: BTreeSet<usize> = seen
        .iter()
        .filter(|(_, d)| d.report == Some(Wrong))
        .map(|(_, d)| d.run)
        .collect();
    let newest = |run: Option<usize>, outcome, near: bool| {
        seen.iter()
            .filter(|(_, d)| d.report == Some(outcome) && (!near || like(d)))
            .filter(|(_, d)| run.map_or(!runs.contains(&d.run), |run| run == d.run))
            .map(|(at, _)| *at as i64)
            .max()
            .unwrap_or(-1)
    };
    let (mut wrong, mut mixed) = (0, 0);
    for &run in &runs {
        let here = seen
            .iter()
            .any(|(_, d)| d.run == run && (d.placed.is_none() || like(d)));
        if newest(Some(run), Wrong, false) > newest(None, Used, here) {
            match newest(Some(run), Used, false) {
                -1 => wrong += 1,
                _ => mixed += 1,
            }
        }
    }
    (!runs.is_empty()).then_some(match (wrong, mixed) {
        (0, 0) => 1.0,
        (0, _) => 0.65,
        (n, _) => 1.0 / (1.0 + 0.55 * f64::from(n)),
    })
}

#[test]
fn the_database_and_the_model_agree_on_random_histories() -> anyhow::Result<()> {
    let (mut checked, mut kept, mut restored, mut vetoed) = (0, 0, 0, 0);
    let mut demoted = 0;
    for seed in 0..40 {
        let mut random = Random(seed * 7919 + 17);
        let dir = TempDir::new()?;
        let brain = Brain::open(dir.path())?;
        for (key, text) in [
            (
                "staging",
                "Export recovery notes for clearing stale staging locks",
            ),
            (
                "storage",
                "Export recovery notes for refreshing storage credentials",
            ),
            (
                "legacy",
                "Export recovery notes for the retired migration service",
            ),
        ] {
            brain.remember(key, text, Team)?;
        }
        let mut all: Vec<Delivery> = Vec::new();
        for step in 0..30 {
            let run = random.below(12);
            let private = random.below(6) == 0;
            let window = random.below(9);
            let request = TurnRequest::query(QUERY, if private { Private } else { Team })
                .with_context(RecognitionContext::empty().with_session(format!("run-{run}")));
            let turn = match WINDOWS.get(window % 5) {
                Some(cues) => brain.turn_in_situation(&request.with_observations(cues))?,
                None => brain.turn(&request)?,
            };
            assert_eq!(turn.hits.len(), 3);
            let mut placed = (window % 5 < 4).then_some(window % 5);
            let mut report = None;
            match random.below(12) {
                0..=4 => report = Some(Used),
                5 | 6 => report = Some(Wrong),
                7 => report = Some(Ignored),
                8 => {
                    // The other row keeps its link and still places the delivery.
                    brain.record_turn_outcome(&turn.receipt, &[("storage", Ignored)])?;
                }
                9 => {
                    brain.record_turn_outcome(&turn.receipt, &[])?;
                    placed = None;
                }
                10 => {
                    brain.void_turn(&turn.receipt)?;
                    placed = None;
                }
                _ => {}
            }
            if let Some(outcome) = report {
                brain.record_turn_outcome(&turn.receipt, &[("staging", outcome)])?;
            }
            all.push(Delivery {
                run,
                private,
                placed,
                report,
            });
            if step % 6 != 5 {
                continue;
            }
            for (live, cues) in WINDOWS.iter().enumerate() {
                for reader in [Team, Private] {
                    let read = |config: HarmonyConfig| -> anyhow::Result<HarmonyMatch> {
                        let request = TurnRequest::query(QUERY, reader)
                            .with_observations(cues)
                            .with_context(RecognitionContext::empty().with_session("today"));
                        let plan = brain.prepare_turn(&request);
                        let turn = plan
                            .with_situated_harmony(None, config, 3, 2000)
                            .deliver()?;
                        let row = turn.harmony.iter().find(|t| t.key == "staging");
                        Ok(row.unwrap().clone())
                    };
                    // Only the text match, its demotion and the uses here.
                    let row = read(HarmonyConfig {
                        enable_ledger_veto: true,
                        judge_by_place: true,
                        ..HarmonyConfig::lexical_only()
                    })?;
                    if let Some(expected) = demotion(&all, live, reader) {
                        let added = row.situation.map_or(0.0, |prior| prior.contribution);
                        let found = (row.fused_score - added) / row.lexical_score;
                        assert!(
                            (found - expected).abs() < 1e-9,
                            "seed {seed} step {step} {live} {reader:?}: {found} {expected}"
                        );
                        demoted += usize::from(expected < 1.0);
                    }
                    let row = read(HarmonyConfig {
                        judge_by_place: true,
                        ..HarmonyConfig::full()
                    })?;
                    let found = row
                        .situation
                        .map(|p| (p.used_sessions, p.disputed_elsewhere, p.disputed_here));
                    let expected = model(&all, live, reader);
                    assert_eq!(found, expected, "seed {seed} step {step} {live} {reader:?}");
                    checked += 1;
                    kept += usize::from(expected.is_some_and(|(_, away, _)| away > 0));
                    restored += usize::from(expected.is_some_and(|(_, _, here)| here > 0));
                    vetoed += usize::from(row.withheld.is_some());
                }
            }
        }
    }
    println!("{checked} answers: {kept} kept beside a rejection elsewhere, {restored} restored, {vetoed} withheld");
    // The histories must reach every branch, or the agreement means little.
    assert!(kept > 100 && restored > 100 && vetoed > 100);
    println!("{demoted} demoted");
    assert!(demoted > 100);
    Ok(())
}
