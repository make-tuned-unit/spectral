//! The history is unchanged. Queries may share an integer label across
//! observations or break a previous equality. The reader never sees
//! which operation generated a query.
use super::{elapsed, fixture, Public, Replay, OBSERVED, OMITTED};
use anyhow::{ensure, Context, Result};
use spectral::{normalize_template, ParameterRule};
use std::time::Instant;

pub(super) fn run(replay: &mut Replay) -> Result<()> {
    let root = tempfile::tempdir()?;
    let (brain, ctx) = fixture(&replay.history, root.path())?;
    let idx = brain.episode_index(Public, &ctx)?;
    for (rule, name) in [
        (ParameterRule::Independent, "pattern_independent"),
        (ParameterRule::OneToOne, "pattern_bound"),
    ] {
        let start = Instant::now();
        for (q, out) in replay.queries.iter().zip(&mut replay.predictions) {
            let cues: Vec<_> = q.events.iter().map(|(_, s)| s.as_str()).collect();
            let mut proofs = Vec::new();
            let mut ending = Vec::new();
            let mut single = Vec::new();
            if let Some(result) = idx.replay_patterns(&cues, OMITTED, rule) {
                ensure!(result.rule == rule);
                if let Some(end) = result.unique_ending() {
                    ending.push(end.last().key.clone());
                    if result.unique_path().is_some() {
                        single.clone_from(&ending);
                    }
                }
                let normalized: Vec<_> = cues.iter().map(|s| normalize_template(s)).collect();
                for run in &result.episodes {
                    for end in &run.endings {
                        let mut count = 0;
                        for path in end.paths() {
                            let mut keys: [String; OBSERVED + 1] = Default::default();
                            let mut changes = path.variations.iter();
                            ensure!(path.records().len() <= OBSERVED + OMITTED);
                            ensure!(path.matched().count() == OBSERVED);
                            for (step, actual) in path.matched().enumerate() {
                                keys[step] = actual.key.clone();
                                let old = normalize_template(&actual.content);
                                ensure!(old.template == normalized[step].template);
                                if actual.content != cues[step] {
                                    let delta =
                                        changes.next().context("missing parameter differences")?;
                                    let expected: Vec<_> = normalized[step]
                                        .parameters
                                        .iter()
                                        .zip(&old.parameters)
                                        .filter(|(a, b)| a != b)
                                        .map(|(a, b)| (a.clone(), b.clone()))
                                        .collect();
                                    ensure!(
                                        delta.step == step && delta.parameter_diffs == expected
                                    );
                                }
                            }
                            ensure!(
                                path.exact == path.variations.is_empty()
                                    && changes.next().is_none()
                            );
                            ensure!(end.last().key == keys[OBSERVED - 1]);
                            let next = path.following().first().context("missing action")?;
                            keys[OBSERVED] = next.key.clone();
                            proofs.push(keys);
                            count += 1;
                        }
                        ensure!(count > 0 && (count == 1) == end.unique_path().is_some());
                    }
                }
            }
            ensure!(out.patterns.insert(name.to_owned(), proofs).is_none());
            out.record(name, ending)?;
            out.record(format!("{name}_path"), single)?;
        }
        elapsed(name, start);
    }
    Ok(())
}
