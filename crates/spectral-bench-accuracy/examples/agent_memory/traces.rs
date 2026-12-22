//! Re-entry from exactly three independent observations. The live reader
//! sees no task description, original trace ID, gap size, or step numbers.
//! A state is followed by its recorded action in the historical stream.
use super::{
    elapsed, fixture, read, sparse, vectors::Vectors, Args, Decision, Memory, Prediction, Query,
    Replay, Run,
};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use spectral::{EpisodeReplay, ReplayCheck, ReplayOutcome, Visibility::Public};
use std::time::Instant;

#[path = "traces/locations.rs"]
pub(super) mod locations;
#[path = "traces/relabel.rs"]
mod relabel;

const OBSERVED: usize = 3;
const WIDTH: usize = 5;
// Two intervening actions even without gaps. Each unobserved state
// adds both that state and its associated action.
const OMITTED: usize = 2 * WIDTH - 1 - OBSERVED;

#[derive(Serialize)]
struct TraceCheck {
    steps_back: usize,
    alternatives: usize,
    worst_remaining: usize,
    choices: Vec<TraceChoice>,
}

#[derive(Serialize)]
struct TraceChoice {
    witness: String,
    remaining: usize,
    // Hypothetical against each recorded value, never a query input.
    kept: Vec<String>,
    // What the engine proposes next if this value is confirmed. Exported only
    // on request. Absent when no further record has a guaranteed gain.
    #[serde(skip_serializing_if = "Option::is_none")]
    then: Option<Box<TraceCheck>>,
}

/// Export a proposed check. With `follow`, also export for every recorded
/// answer the proposal that comes once that answer is confirmed. Every
/// branch is replayed through `confirm_prior`, so nothing here is derived
/// outside the engine.
fn trace_check<'a>(
    found: &EpisodeReplay<'a>,
    check: ReplayCheck<'a>,
    follow: bool,
) -> Result<TraceCheck> {
    let mut choices = Vec::new();
    for choice in check.choices {
        let after = found
            .confirm_prior(check.steps_back, &choice.witness.content)
            .context("suggested an impossible check")?;
        let kept: Vec<_> = after
            .episodes
            .iter()
            .flat_map(|run| &run.endings)
            .map(|end| end.last().key.clone())
            .collect();
        ensure!(kept.len() == choice.endings);
        let mut confirmed = found.checks.clone();
        confirmed.push((check.steps_back, choice.witness.content.as_str()));
        ensure!(after.checks == confirmed);
        ensure!(after.common_following().next().is_some() == (choice.remaining == 1));
        let then = match after.next_check().filter(|_| follow) {
            Some(next) => {
                // A confirmed record cannot be worth reading again.
                ensure!(
                    next.alternatives == choice.remaining && next.steps_back != check.steps_back
                );
                Some(Box::new(trace_check(&after, next, follow)?))
            }
            None => None,
        };
        choices.push(TraceChoice {
            witness: choice.witness.key.clone(),
            remaining: choice.remaining,
            kept,
            then,
        });
    }
    Ok(TraceCheck {
        steps_back: check.steps_back,
        alternatives: check.alternatives,
        worst_remaining: check.worst_remaining,
        choices,
    })
}

#[derive(Default, Serialize)]
pub(super) struct TraceProof {
    // Three matched state keys and the key of the next record.
    paths: Vec<[String; 4]>,
    episodes: usize,
    unfinished: usize,
    conflicts: usize,
    // An action key for each episode casting a vote.
    votes: Vec<String>,
    majority: Option<(String, usize)>,
    // One supporting key per agreed record, even when endpoints differ.
    common: Vec<String>,
    check: Option<TraceCheck>,
}

fn engine(replay: &mut Replay, follow: bool) -> Result<()> {
    let root = tempfile::tempdir()?;
    let start = Instant::now();
    let (brain, ctx) = fixture(&replay.history, root.path())?;
    let idx = brain.episode_index(Public, &ctx)?;
    elapsed("episode snapshot", start);
    let start = Instant::now();
    for (q, out) in replay.queries.iter().zip(&mut replay.predictions) {
        let cues: Vec<_> = q.events.iter().map(|(_, s)| s.as_str()).collect();
        let mut proof = TraceProof::default();
        let mut ending = Vec::new();
        let mut unique = Vec::new();
        let full = idx.replay(&cues, OMITTED);
        let location = idx.replay_location(&cues, OMITTED);
        if let Some(found) = full {
            let mut ends = found
                .episodes
                .iter()
                .flat_map(|ep| ep.endings.iter().copied());
            let first = ends.next().context("empty replay")?;
            let evidence = match ends.next() {
                Some(second) => spectral::ReplayLocation::Ambiguous([first, second]),
                None => spectral::ReplayLocation::Unique(first),
            };
            ensure!(
                location == Some(evidence),
                "location disagrees with full replay"
            );
            if let Some(end) = found.unique_ending() {
                ending.push(end.last().key.clone());
                if found.unique_path().is_some() {
                    unique.clone_from(&ending);
                }
            }
            let witness = found.episodes[0].endings[0].following();
            for (i, content) in found.common_following().enumerate() {
                ensure!(witness[i].content == content);
                proof.common.push(witness[i].key.clone());
            }
            if let Some(check) = found.next_check() {
                ensure!(found.checks.is_empty());
                proof.check = Some(trace_check(&found, check, follow)?);
            }
            let majority = found.majority();
            proof.episodes = found.episodes.len();
            for run in &found.episodes {
                match run.outcome {
                    ReplayOutcome::Conflict => proof.conflicts += 1,
                    ReplayOutcome::Unfinished => proof.unfinished += 1,
                    ReplayOutcome::Recorded(m) => {
                        proof.votes.push(m.key.clone());
                        if let Some((_, n)) = majority.filter(|(s, _)| *s == m.content) {
                            proof.majority = Some((m.key.clone(), n));
                        }
                    }
                }
                for &ep in &run.endings {
                    let next = ep.following().first().context("missing action")?;
                    for path in ep.paths() {
                        let matches: Vec<_> = path.matched().collect();
                        ensure!(matches
                            .iter()
                            .map(|m| m.content.as_str())
                            .eq(cues.iter().copied()));
                        ensure!(path.following().first() == Some(next));
                        ensure!(path.omitted().count() + OBSERVED == path.records().len());
                        ensure!(path.omitted().count() <= OMITTED);
                        let [a, b, c] = matches.as_slice() else {
                            anyhow::bail!("wrong path length")
                        };
                        proof.paths.push([
                            a.key.clone(),
                            b.key.clone(),
                            c.key.clone(),
                            next.key.clone(),
                        ]);
                    }
                }
            }
        } else {
            ensure!(location.is_none(), "unsupported location");
        }
        out.record("spectral_ending", ending)?;
        out.record("spectral_path", unique)?;
        out.trace = Some(proof);
    }
    elapsed("all alignments and witnesses", start);
    Ok(())
}

/// A control can see every state in the same five-state window. It never
/// sees the current task ID or any text from a later position.
struct Window<'a> {
    key: &'a str,
    states: Vec<&'a str>,
}

fn windows(history: &[Memory]) -> Result<Vec<Window<'_>>> {
    ensure!(history.len().is_multiple_of(2), "unpaired history");
    let mut start = 0;
    let mut out = Vec::new();
    for (i, pair) in history.chunks_exact(2).enumerate() {
        let (s, a) = (&pair[0], &pair[1]);
        ensure!(s.role == "observation" && s.text.starts_with("Observation: "));
        ensure!(a.role == "action" && a.text.starts_with("Action: "));
        ensure!(s.episode == a.episode && a.step == s.step + 1);
        if s.step == 0 {
            start = i;
        }
        if i + 1 - start >= OBSERVED {
            let lo = start.max((i + 1).saturating_sub(WIDTH));
            out.push(Window {
                key: &s.key,
                states: (lo..=i).map(|j| history[2 * j].text.as_str()).collect(),
            });
        }
    }
    ensure!(!out.is_empty(), "no eligible endpoints");
    Ok(out)
}

fn exact_controls(out: &mut Prediction, docs: &[Window<'_>], q: &[&str]) -> Result<()> {
    let mut sets: [Vec<&str>; 4] = Default::default();
    let mut closest = None;
    for w in docs {
        let n = w.states.len();
        if w.states[n - 1] != q[2] {
            continue;
        }
        sets[0].push(w.key);
        if w.states.ends_with(q) {
            sets[1].push(w.key);
        }
        let prior = &w.states[..n - 1];
        let Some(middle) = prior.iter().rposition(|&text| text == q[1]) else {
            continue;
        };
        // Consume one occurrence. Identical observations cannot reuse it.
        if prior
            .iter()
            .enumerate()
            .any(|(i, &text)| i != middle && text == q[0])
        {
            sets[2].push(w.key);
        }
        if let Some(first) = prior[..middle].iter().rposition(|&text| text == q[0]) {
            sets[3].push(w.key);
            let candidate = (n - first, w.key);
            closest = Some(closest.map_or(candidate, |best| candidate.min(best)));
        }
    }
    let names = ["last_only", "consecutive", "unordered", "ordered_scan"];
    for (name, mut found) in names.into_iter().zip(sets) {
        if found.len() != 1 {
            found.clear();
        }
        out.record(name, found.into_iter().map(str::to_owned).collect())?;
    }
    out.record(
        "shortest_span",
        closest.into_iter().map(|(_, key)| key.to_owned()).collect(),
    )
}

fn top(out: &mut Prediction, name: &str, docs: &[Window<'_>], scores: &[f64]) -> Result<()> {
    let i = (0..docs.len())
        .min_by(|&a, &b| {
            scores[b]
                .total_cmp(&scores[a])
                .then_with(|| docs[a].key.cmp(docs[b].key))
        })
        .context("no windows")?;
    out.record(name, vec![docs[i].key.to_owned()])
}

fn controls(
    args: &Args,
    predictions: &mut [Prediction],
    queries: &[Query],
    docs: &[Window<'_>],
) -> Result<()> {
    let start = Instant::now();
    let inputs: Vec<Decision> = read(&args.inputs.join("decisions.jsonl"))?;
    let n = docs.len();
    ensure!(inputs.len() == n);
    for (item, w) in inputs.iter().zip(docs) {
        ensure!(item.key == w.key && item.text == w.states.join("\n"));
    }
    let vectors = Vectors::read(args, "decisions.jsonl", n, queries.len())?;
    let words = sparse::tokenize(
        inputs
            .iter()
            .map(|d| d.text.as_str())
            .chain(queries.iter().map(|q| q.text.as_str())),
    )?;
    let index = sparse::Index::new(&words[..n], |_| true)?;
    elapsed("control windows and index", start);
    let start = Instant::now();
    for (i, (q, out)) in queries.iter().zip(predictions).enumerate() {
        let cues: Vec<_> = q.events.iter().map(|(_, s)| s.as_str()).collect();
        exact_controls(out, docs, &cues)?;
        let raw = index.score(&words[n + i]);
        top(out, "bm25", docs, &raw.bm25)?;
        top(out, "tfidf", docs, &raw.cosine)?;
        if let Some(ref v) = vectors {
            let dense = v.similarities(i);
            top(out, "minilm", docs, &dense)?;
            let max = raw.bm25.iter().copied().fold(0.0, f64::max);
            let peak = dense.iter().copied().fold(0.0, f64::max);
            let mixed: Vec<_> = raw
                .bm25
                .iter()
                .zip(dense)
                .map(|(b, d)| {
                    (if max > 0.0 { b / max } else { 0.0 })
                        + if peak > 0.0 { d / peak } else { 0.0 }
                })
                .collect();
            top(out, "hybrid", docs, &mixed)?;
        }
    }
    elapsed("all window controls", start);
    Ok(())
}

fn validate(replay: &Replay) -> Result<()> {
    for q in &replay.queries {
        ensure!(
            q.events.len() == OBSERVED
                && q.events
                    .iter()
                    .all(|(kind, s)| kind == "observation" && s.starts_with("Observation: ")),
            "invalid live observation sequence"
        );
        ensure!(
            q.events
                .iter()
                .map(|(_, s)| s.as_str())
                .collect::<Vec<_>>()
                .join("\n")
                == q.text
        );
    }
    Ok(())
}

pub(super) fn run(args: &Args, replay: &mut Replay) -> Result<()> {
    validate(replay)?;
    let docs = windows(&replay.history)?;
    if args.run != Run::Engine {
        controls(args, &mut replay.predictions, &replay.queries, &docs)?;
    }
    if args.run != Run::Controls {
        if args.task == super::Task::Relabel {
            relabel::run(replay)?;
        } else {
            engine(replay, args.follow_up_checks)?;
        }
    }
    Ok(())
}
