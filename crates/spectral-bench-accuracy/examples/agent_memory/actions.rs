//! Replay action positions. Earlier actions are always the actual logged
//! names, never the previous prediction. Action arguments are never visible.
use super::{
    elapsed, fixture, read, sparse, vectors::Vectors, Args, Decision, Memory, Prediction, Query,
    Replay, Run,
};
use anyhow::{bail, ensure, Context, Result};
use serde::Serialize;
use spectral::{
    Visibility::Public,
    WorkflowBasis, WorkflowConfig,
    WorkflowEvent::{self, Action, Observation},
    WorkflowRanking,
};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Instant;

#[path = "actions/context.rs"]
pub(super) mod context;
#[path = "actions/cues.rs"]
pub(super) mod cues;
#[path = "actions/linear.rs"]
mod linear;
#[path = "actions/returns.rs"]
pub(super) mod returns;

#[derive(Serialize)]
pub(super) struct Support {
    episodes: usize,
    unfinished: usize,
    alternatives: usize,
    count_only: bool,
    /// The engine's own reading of how close the best alternative comes.
    /// Exported on request. Null when no alternative leads.
    #[serde(skip_serializing_if = "Option::is_none")]
    runner_up_share: Option<Option<f64>>,
    anchors: Vec<Anchor>,
}

#[derive(Serialize)]
struct Anchor {
    witness: String,
    votes: usize,
    recorded_actions: usize,
    shared_actions: usize,
    /// The branch's share of contextual support and its ordering score, so a
    /// scorer can measure how far the leader stands from the alternatives.
    /// Exported on request.
    #[serde(skip_serializing_if = "Option::is_none")]
    weight: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    score: Option<f64>,
}

fn events(query: &Query) -> Result<Vec<WorkflowEvent<'_>>> {
    let events: Vec<_> = query
        .events
        .iter()
        .map(|(role, text)| match role.as_str() {
            "action" => Ok(Action(text)),
            "observation" => Ok(Observation(text)),
            _ => bail!("unknown workflow event"),
        })
        .collect::<Result<_>>()?;
    let text = events
        .iter()
        .filter_map(|event| match event {
            Observation(text) => Some(*text),
            Action(_) => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    ensure!(text == query.text, "two views of the same query disagree");
    Ok(events)
}

fn engine(replay: &mut Replay, margins: bool) -> Result<()> {
    let root = tempfile::tempdir()?;
    let start = Instant::now();
    let (brain, ctx) = fixture(&replay.history, root.path())?;
    elapsed("database load", start);
    for (name, config) in [
        ("workflow", WorkflowConfig::default()),
        (
            "workflow_distinctive",
            WorkflowConfig {
                ranking: WorkflowRanking::Distinctive,
                ..Default::default()
            },
        ),
        (
            "workflow_latest_overlap",
            WorkflowConfig {
                basis: WorkflowBasis::LatestAction,
                ..Default::default()
            },
        ),
        ("workflow_latest", WorkflowConfig::latest_action()),
        ("workflow_projected", WorkflowConfig::projected()),
        ("workflow_labeled", WorkflowConfig::labeled()),
    ] {
        let start = Instant::now();
        let index = brain.workflow_index_with(Public, &ctx, "observation", "action", config)?;
        ensure!(
            index.episodes() == replay.history.iter().filter(|m| m.step == 0).count(),
            "unexpectedly lost a historical episode"
        );
        elapsed("workflow index", start);
        let start = Instant::now();
        for (q, out) in replay.queries.iter().zip(&mut replay.predictions) {
            let past = index.compare(&events(q)?)?;
            let mut selected = Vec::new();
            let mut majority = Vec::new();
            if let Some(past) = past {
                ensure!(past
                    .branches
                    .windows(2)
                    .all(|w| w[0].ranking_score >= w[1].ranking_score));
                for b in &past.branches {
                    ensure!(b.ranking_score.is_finite() && b.ranking_score >= 0.0);
                    ensure!(b.projection.is_none_or(f64::is_finite));
                    let sum = b.witnesses.iter().map(|w| w.weight).sum::<f64>();
                    ensure!((sum - b.weight).abs() < 1e-9);
                    ensure!(b.weight > 0.0 || b.ranking_score == 0.0);
                }
                let lead = past.leading();
                if let Some(first) = lead {
                    selected.extend(
                        past.branches
                            .iter()
                            .filter(|b| b.weight > 0.0)
                            .take(3)
                            .map(|b| b.action.to_owned()),
                    );
                    ensure!(selected.first().map(String::as_str) == Some(first.action));
                }
                if let Some(often) = past.majority() {
                    majority.push(often.action.to_owned());
                }
                ensure!(
                    past.branches
                        .iter()
                        .map(|b| b.witnesses.len())
                        .sum::<usize>()
                        + past.unfinished.len()
                        == past.episodes
                );
                let mass =
                    past.branches.iter().map(|b| b.weight).sum::<f64>() + past.unfinished_weight;
                ensure!((mass - 1.0).abs() < 1e-9, "invalid branch weights");
                let mut anchors = Vec::new();
                for branch in past.branches.iter().take(selected.len()) {
                    let witness = branch.witnesses[0];
                    ensure!(witness.weight > 0.0);
                    anchors.push(Anchor {
                        votes: branch.witnesses.len(),
                        witness: witness.next.memory.key.clone(),
                        recorded_actions: witness.recorded_actions,
                        shared_actions: witness.shared_actions,
                        weight: margins.then_some(branch.weight),
                        score: margins.then_some(branch.ranking_score),
                    });
                }
                out.support.insert(
                    name.to_owned(),
                    Support {
                        episodes: past.episodes,
                        unfinished: past.unfinished.len(),
                        alternatives: past.branches.len(),
                        count_only: past.counts_only,
                        runner_up_share: {
                            let share = past.runner_up_share();
                            ensure!(share.is_some() == lead.is_some());
                            ensure!(share.is_none_or(|s| (0.0..=1.0).contains(&s)));
                            ensure!(past.decisive(1.0).map(|b| b.action) == lead.map(|b| b.action));
                            margins.then_some(share)
                        },
                        anchors,
                    },
                );
            }
            out.record(name, selected)?;
            if config.ranking == WorkflowRanking::Overlap {
                let majority_name = if config.basis == WorkflowBasis::FromStart {
                    "workflow_majority"
                } else {
                    "workflow_latest_majority"
                };
                out.record(majority_name, majority)?;
            }
        }
        elapsed(name, start);
    }
    Ok(())
}

#[derive(Clone, Default)]
struct ContextFields {
    prefix: Vec<usize>,
    recent: Vec<String>,
    last: String,
    immediate: bool,
}

impl ContextFields {
    fn observe(&mut self, text: &str) {
        self.recent.push(text.to_owned());
        self.last = text.to_owned();
        self.immediate = false;
    }

    fn action(&mut self, name: usize) {
        self.prefix.push(name);
        self.recent.clear();
        self.last.clear();
        self.immediate = true;
    }
}

struct Samples {
    names: Vec<String>,
    labels: Vec<usize>,
    fields: Vec<ContextFields>,
}

impl Samples {
    fn from(history: &[Memory], decisions: &[Decision], queries: &[Query]) -> Result<Self> {
        let names: Vec<_> = history
            .iter()
            .filter(|m| m.role == "action")
            .map(|m| m.text.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let ids: HashMap<_, _> = names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.as_str(), i))
            .collect();
        let mut prior = Vec::new();
        let mut fields = Vec::new();
        let mut labels = Vec::new();
        let mut current = ContextFields::default();
        for step in history {
            if step.step == 0 {
                current = ContextFields::default();
                prior.clear();
            }
            match step.role.as_str() {
                "observation" => {
                    prior.push(step.text.as_str());
                    current.observe(&step.text);
                }
                "action" => {
                    let d = decisions.get(labels.len()).context("missing decision")?;
                    ensure!(
                        d.key == step.key && d.text == prior.join("\n"),
                        "incorrect historical decision prefix"
                    );
                    let id = ids[step.text.as_str()];
                    labels.push(id);
                    fields.push(current.clone());
                    current.action(id);
                }
                _ => bail!("bad training role"),
            }
        }
        ensure!(
            !names.is_empty() && decisions.len() == labels.len(),
            "mismatched action count"
        );
        for q in queries {
            let mut fields_for_query = ContextFields::default();
            for e in events(q)? {
                match e {
                    Observation(t) => fields_for_query.observe(t),
                    Action(a) => fields_for_query.action(ids.get(a).copied().unwrap_or(usize::MAX)),
                }
            }
            fields.push(fields_for_query);
        }
        Ok(Self {
            names,
            labels,
            fields,
        })
    }

    fn ranked(&self, votes: &[f64]) -> Vec<String> {
        let mut ids: Vec<_> = (0..self.names.len()).filter(|&i| votes[i] > 0.0).collect();
        ids.sort_unstable_by(|&a, &b| votes[b].total_cmp(&votes[a]).then(a.cmp(&b)));
        ids.into_iter()
            .take(3)
            .map(|i| self.names[i].clone())
            .collect()
    }

    fn plurality(&self, pool: &[usize]) -> Vec<String> {
        let mut votes = vec![0.0; self.names.len()];
        for &i in pool {
            votes[self.labels[i]] += 1.0;
        }
        self.ranked(&votes)
    }

    fn neighbors(
        &self,
        out: &mut Prediction,
        name: &str,
        pool: &[usize],
        scores: &[f64],
    ) -> Result<()> {
        let mut top = Vec::with_capacity(pool.len());
        let mut votes = vec![0.0; self.names.len()];
        for &i in pool {
            let s = scores[i];
            if s > 0.0 {
                top.push(i);
                votes[self.labels[i]] += s.powi(4);
            }
        }
        out.record(format!("{name}_power4"), self.ranked(&votes))?;
        let by = |&a: &usize, &b: &usize| scores[b].total_cmp(&scores[a]).then(a.cmp(&b));
        if top.len() > 50 {
            top.select_nth_unstable_by(50, by);
            top.truncate(50);
        }
        top.sort_unstable_by(by);
        let mut seen = HashSet::new();
        let nearest = top
            .iter()
            .map(|&i| self.labels[i])
            .filter(|&y| seen.insert(y))
            .take(3)
            .map(|y| self.names[y].clone())
            .collect();
        out.record(format!("{name}_nearest"), nearest)?;
        for k in [10, 50] {
            votes.fill(0.0);
            for &i in top.iter().take(k) {
                votes[self.labels[i]] += scores[i].powi(2);
            }
            out.record(format!("{name}_k{k}"), self.ranked(&votes))?;
        }
        Ok(())
    }
}

fn controls(args: &Args, replay: &mut Replay) -> Result<()> {
    let start = Instant::now();
    let decisions: Vec<Decision> = read(&args.inputs.join("decisions.jsonl"))?;
    let samples = Samples::from(&replay.history, &decisions, &replay.queries)?;
    let n = decisions.len();
    let vectors = Vectors::read(args, "decisions.jsonl", n, replay.queries.len())?;
    let all: Vec<_> = (0..n).collect();
    let global = samples.plurality(&all);
    let mut prefix: HashMap<&[usize], Vec<usize>> = HashMap::new();
    let mut last = HashMap::new();
    for (i, f) in samples.fields[..n].iter().enumerate() {
        prefix.entry(&f.prefix).or_default().push(i);
        last.entry(f.prefix.last().copied())
            .or_insert_with(Vec::new)
            .push(i);
    }
    let tokens = sparse::tokenize(
        decisions
            .iter()
            .map(|d| d.text.as_str())
            .chain(replay.queries.iter().map(|q| q.text.as_str())),
    )?;
    let index = sparse::Index::new(&tokens[..n], |_| true)?;
    elapsed("control indexes", start);
    linear::predict(&samples, &tokens, &mut replay.predictions)?;
    let start = Instant::now();
    for (qi, out) in replay.predictions.iter_mut().enumerate() {
        let live = &samples.fields[n + qi];
        let exact = prefix
            .get(live.prefix.as_slice())
            .map_or(&[][..], Vec::as_slice);
        let recent = last
            .get(&live.prefix.last().copied())
            .map_or(&[][..], Vec::as_slice);
        let fallback = if !exact.is_empty() {
            exact
        } else if !recent.is_empty() {
            recent
        } else {
            &all
        };
        out.record("global", global.clone())?;
        out.record("last_action", samples.plurality(recent))?;
        out.record("prefix", samples.plurality(exact))?;
        out.record("prefix_backoff", samples.plurality(fallback))?;
        let raw = index.score(&tokens[n + qi]);
        let dense = vectors.as_ref().map(|v| v.similarities(qi));
        let mut methods = vec![("bm25", raw.bm25), ("tfidf", raw.cosine)];
        if let Some(d) = dense {
            methods.push(("minilm", d));
            let mut mix = vec![0.0; n];
            for (_, scores) in &methods {
                let max = scores.iter().copied().fold(0.0, f64::max);
                if max > 0.0 {
                    for (v, &s) in mix.iter_mut().zip(scores) {
                        *v += s / max;
                    }
                }
            }
            methods.push(("hybrid", mix));
        }
        for (name, scores) in methods {
            samples.neighbors(out, name, &all, &scores)?;
            samples.neighbors(out, &format!("{name}_prefix"), exact, &scores)?;
        }
    }
    elapsed("all neighbor comparisons", start);
    Ok(())
}

pub(super) fn run(args: &Args, replay: &mut Replay) -> Result<()> {
    ensure!(replay
        .history
        .iter()
        .all(|m| matches!(m.role.as_str(), "observation" | "action") && !m.text.trim().is_empty()));
    if args.run != Run::Controls {
        engine(replay, args.action_margins)?;
    }
    if args.run != Run::Engine {
        controls(args, replay)?;
    }
    Ok(())
}
