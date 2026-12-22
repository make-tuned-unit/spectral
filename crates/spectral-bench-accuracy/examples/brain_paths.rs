//! Offline, paired speed replay. Build this identical example at both source
//! snapshots. Timers exclude the fixture, digesting and serialization. No
//! network, model inference, live data, or wall-clock decisions.
//!
//! Use a fixed model-free workload for all shapes. "vectors" exercises dense
//! arithmetic with synthetic 384-dimensional vectors. It cannot measure model accuracy.
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use spectral::{
    Brain, ConversationIndex, ConversationMatch, Embedder, HarmonyConfig, HarmonyHits,
    RecognitionContext, RecognitionResult, RememberOpts, TurnRequest, Visibility::Public,
};
use spectral_graph::cascade_layers::CascadePipelineConfig;
use spectral_ingest::MemoryHit;
use std::{sync::Arc, time::Instant};

#[path = "brain_paths/documents.rs"]
mod documents;

const STEPS: usize = 8;
const PROBES: usize = 12;
const SITES: [&str; 8] = [
    "ridge", "estuary", "lake", "meadow", "forest", "harbor", "marsh", "dune",
];
const ACTIONS: [&str; STEPS] = [
    "opened the observation register",
    "checked the intake valve",
    "discovered a pressure anomaly",
    "compared the winter samples",
    "replaced the calibration label",
    "agreed to inspect the spare filter",
    "recorded the final reading",
    "closed the survey",
];

fn sentence(i: usize) -> String {
    let episode = i / STEPS;
    let station = SITES[(episode * 5 + 1) % SITES.len()];
    let speaker = if i.is_multiple_of(2) {
        "User"
    } else {
        "Assistant"
    };
    let batch = episode * 163 + 41;
    let code = (i * 137 + 23) % 101;
    format!(
        "{speaker}: At {station} station on survey{batch} we {} for instrument{code}.",
        ACTIONS[i % STEPS]
    )
}

fn digest_text(digest: &mut blake3::Hasher, s: &str) {
    digest.update(&(s.len() as u64).to_le_bytes());
    digest.update(s.as_bytes());
}

struct Dense;
impl Embedder for Dense {
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        Ok(texts
            .iter()
            .map(|text| {
                let mut bytes = [0u8; 384];
                let mut h = blake3::Hasher::new();
                h.update(text.as_bytes()).finalize_xof().fill(&mut bytes);
                bytes
                    .into_iter()
                    .map(|n| (f32::from(n) - 127.5) / 128.0)
                    .collect()
            })
            .collect())
    }
}

struct Probe {
    query: String,
    stimulus: String,
}

struct Fixture {
    brain: Brain,
    _dir: tempfile::TempDir,
    index: Option<ConversationIndex>,
    ctx: RecognitionContext,
    probes: Vec<Probe>,
    input: String,
}

impl Fixture {
    fn open(n: usize, shape: &str) -> Result<Self> {
        ensure!(
            (32..=1_000_000).contains(&n) && n.is_multiple_of(STEPS),
            "expected a multiple of eight between 32 and 1,000,000"
        );
        let dir = tempfile::tempdir()?;
        let brain = Brain::open(dir.path())?;
        let start: DateTime<Utc> = "2020-02-01T00:00:00Z".parse()?;
        let mut fixture = blake3::Hasher::new();
        let mut db = Connection::open(dir.path().join("memory.db"))?;
        let enroll = matches!(shape, "recognize" | "turn");
        // Recognition and whole-turn probes need enrolled, signed memories.
        // Search-only probes use production SQLite and triggers, with no
        // extra enrolment or synthetic fingerprint links.
        let tx = db.transaction()?;
        {
            let mut insert=tx.prepare(
                "INSERT INTO memories(id,key,episode_id,wing,content,content_hash,created_at,updated_at,visibility)
                 VALUES (?1,?1,?2,'survey',?3,?4,?5,?5,'public')"
            )?;
            for i in 0..n {
                let key = format!("row-{i:08}");
                let episode = format!("survey-{:07}", i / STEPS);
                let text = sentence(i);
                let at = start + Duration::seconds(i as i64);
                digest_text(&mut fixture, &text);
                if enroll {
                    brain.remember_with(
                        &key,
                        &text,
                        RememberOpts {
                            visibility: Public,
                            episode_id: Some(episode.clone()),
                            created_at: Some(at),
                            wing: Some(episode),
                            ..Default::default()
                        },
                    )?;
                } else {
                    insert.execute(params![
                        key,
                        episode,
                        text,
                        blake3::hash(text.as_bytes()).to_hex().as_str(),
                        at.to_rfc3339()
                    ])?;
                }
            }
        }
        tx.commit()?;
        let ctx = RecognitionContext::empty()
            .with_now(start + Duration::seconds(n as i64 + 3600))
            .with_session("current");
        let index = match shape {
            "words" | "harmony" | "wide" => Some(brain.conversation_index(Public, &ctx)?),
            "vectors" => Some(brain.conversation_index_with(Public, &ctx, Arc::new(Dense))?),
            "cascade" | "recognize" | "turn" => None,
            _ => anyhow::bail!("unknown workload {shape}"),
        };
        let mut probes = Vec::new();
        for i in 0..PROBES {
            let row = (i * 7919 + 17) % n;
            let site = SITES[((row / STEPS) * 5 + 1) % SITES.len()];
            let batch = (row / STEPS) * 163 + 41;
            let code = (row * 137 + 23) % 101;
            let query=match (shape,i%3) {
                ("wide",_)=>format!("Where did we inspect the filter and compare pressure readings near {site} station?"),
                (_,0)=>format!("Which station recorded instrument{code} on survey{batch}?"),
                (_,1)=>format!("What happened to the intake valve near {site} on survey{batch}?"),
                _=>format!("What did we decide about the spare filter for instrument{code}?"),
            };
            let mut stimulus = sentence(row);
            if i % 3 == 1 {
                stimulus = stimulus.replace("station", "site");
            }
            if i % 3 == 2 {
                stimulus = format!("A different request numbered {i} for a new reading.");
            }
            digest_text(&mut fixture, &query);
            digest_text(&mut fixture, &stimulus);
            probes.push(Probe { query, stimulus });
        }
        Ok(Self {
            brain,
            _dir: dir,
            index,
            ctx,
            probes,
            input: fixture.finalize().to_hex().to_string(),
        })
    }

    fn observe(&self, shape: &str, probe: &Probe) -> Result<Seen> {
        let b = &self.brain;
        let q = &probe.query;
        Ok(match shape {
            "words" | "vectors" => Seen::Direct(self.index.as_ref().unwrap().search(q, 8, 6000)?),
            "harmony" | "wide" => {
                let (k, budget) = if shape == "wide" {
                    (40, 200_000)
                } else {
                    (6, 6000)
                };
                Seen::Harmony(b.harmony_search(
                    self.index.as_ref(),
                    q,
                    Public,
                    &self.ctx,
                    &HarmonyConfig::full(),
                    k,
                    budget,
                )?)
            }
            "recognize" => Seen::Recognition(b.recognize_scoped(&probe.stimulus, Public)?),
            "cascade" => Seen::Delivered(
                b.recall_cascade_scoped(
                    q,
                    &self.ctx,
                    &CascadePipelineConfig {
                        write_back: false,
                        ..Default::default()
                    },
                    Public,
                )?
                .merged_hits,
                Vec::new(),
            ),
            "turn" => {
                let observations = [probe.stimulus.as_str()];
                let r = TurnRequest::query(q, Public)
                    .with_context(self.ctx.clone())
                    .with_observations(&observations);
                let evidence = b
                    .prepare_turn(&r)
                    .with_harmony_kept(HarmonyConfig::full(), 6, 6000)
                    .deliver()?;
                Seen::Delivered(evidence.turn.hits, evidence.turn.recognition)
            }
            _ => unreachable!(),
        })
    }
}

enum Seen {
    Direct(Vec<ConversationMatch>),
    Harmony(HarmonyHits),
    Recognition(RecognitionResult),
    Delivered(Vec<MemoryHit>, Vec<RecognitionResult>),
}

fn evidence(batch: &[Seen]) -> Result<Value> {
    let mut delivered = blake3::Hasher::new();
    let mut scores = blake3::Hasher::new();
    let mut lengths = Vec::new();
    for item in batch {
        let mut count = 0u64;
        let mut hit = |key: &str, content: &str| {
            digest_text(&mut delivered, key);
            digest_text(&mut delivered, content);
            count += 1;
        };
        match item {
            Seen::Direct(hits) => {
                for h in hits {
                    hit(&h.key, "");
                    digest_text(&mut scores, &format!("{h:?}"));
                }
            }
            Seen::Harmony(result) => {
                ensure!(result.reused_index);
                ensure!(result.hits.len() == result.matches.len());
                for (h, m) in result.hits.iter().zip(&result.matches) {
                    ensure!(m.key == h.key);
                    hit(&h.key, &h.content);
                    digest_text(
                        &mut scores,
                        &format!(
                            "{:?}",
                            (
                                m.fused_score,
                                m.lexical_score,
                                m.spectrogram_score,
                                m.constellation_score,
                                m.acr_score,
                                m.concept_score,
                                m.ambient_score,
                                m.lexical_rank,
                                m.final_rank,
                                &m.matched_cognitive_dims,
                                &m.rescued_by
                            )
                        ),
                    );
                }
            }
            Seen::Recognition(r) => {
                let value = serde_json::to_string(r)?;
                hit("recognition", &value);
                digest_text(&mut scores, &value);
            }
            Seen::Delivered(hits, recognition) => {
                for h in hits {
                    hit(&h.key, &h.content);
                    scores.update(&h.signal_score.to_le_bytes());
                }
                for r in recognition {
                    let value = serde_json::to_string(r)?;
                    digest_text(&mut delivered, &value);
                    digest_text(&mut scores, &value);
                }
            }
        }
        ensure!(count > 0, "workload produced no response");
        delivered.update(&count.to_le_bytes());
        lengths.push(count);
    }
    Ok(json!({"delivered":delivered.finalize().to_hex().as_str(),
        "scores":scores.finalize().to_hex().as_str(),"lengths":lengths}))
}

fn replay(n: usize, shape: &str, repeats: usize) -> Result<Value> {
    ensure!(repeats > 0);
    if shape.starts_with("docs_") {
        return documents::replay(n, shape, repeats);
    }
    let fixture = Fixture::open(n, shape)?;
    let mut reference = None;
    let mut wall_ns = Vec::with_capacity(repeats);
    // One discarded warmup batch. Check its answers too.
    for pass in 0..=repeats {
        let mut batch = Vec::with_capacity(PROBES);
        let begin = Instant::now();
        for probe in &fixture.probes {
            batch.push(fixture.observe(shape, probe)?);
        }
        let ns = begin.elapsed().as_nanos() as u64;
        if pass != 0 {
            wall_ns.push(ns);
        }
        let answers = evidence(&batch)?;
        if let Some(original) = &reference {
            ensure!(
                original == &answers,
                "answers varied within one build on {shape}: {original:?} vs {answers}"
            );
        } else {
            reference = Some(answers);
        }
    }
    ensure!(fixture.brain.count_retrieval_events()? == 0);
    Ok(
        json!({"records":n,"shape":shape,"queries":PROBES,"input":fixture.input,
        "answers":reference,"wall_ns":wall_ns}),
    )
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let n = args.next().context("supply record count")?.parse()?;
    let shape = args.next().context("supply shape")?;
    let repeats = args.next().context("supply repetitions")?.parse()?;
    ensure!(args.next().is_none());
    println!("{}", replay(n, &shape, repeats)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn each_path_returns_a_repeatable_answer() -> Result<()> {
        for shape in [
            "docs_build",
            "docs_one",
            "docs_batch",
            "docs_small",
            "docs_search",
            "words",
            "vectors",
            "harmony",
            "wide",
            "cascade",
            "recognize",
            "turn",
        ] {
            let sample = replay(48, shape, 1)?;
            ensure!(sample["wall_ns"].as_array().unwrap().len() == 1);
            ensure!(sample["answers"]["lengths"].as_array().unwrap().len() == PROBES);
        }
        Ok(())
    }
}
