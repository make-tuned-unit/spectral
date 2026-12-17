//! Fit and replay a citation selector. Input for --predict has no labels.
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::json;
use spectral::extraction::{
    citation::{Candidate, CitationExample, CitationModel, Cues},
    Selection, SpanModel,
};
use std::{
    fs,
    io::{self, BufRead, Write},
    path::Path,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    content: String,
    at: Option<DateTime<Utc>>,
}
fn sources(items: &[Source]) -> Vec<Candidate<'_>> {
    items
        .iter()
        .map(|s| Candidate {
            content: &s.content,
            at: s.at,
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    question: String,
    sources: Vec<Source>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    question: String,
    sources: Vec<Source>,
    accepted: Vec<usize>,
}

fn fit(folder: &Path, cues: Cues, epochs: usize) -> Result<()> {
    let mut rows = Vec::new();
    for k in 0..4 {
        let spans = SpanModel::from_bytes(&fs::read(folder.join(format!("{k}.model")))?)
            .context("invalid span model")?;
        let data = fs::read_to_string(folder.join(format!("{k}.jsonl")))?;
        for (i, line) in data.lines().enumerate() {
            let r: Review = serde_json::from_str(line)?;
            if r.sources.is_empty() {
                ensure!(r.accepted.is_empty());
                continue;
            }
            rows.push(
                CitationExample::new(&r.question, &sources(&r.sources), &spans, cues, &r.accepted)
                    .with_context(|| format!("invalid review at {k}/{i}"))?,
            );
        }
    }
    let model = CitationModel::fit(&rows, epochs).context("empty training run")?;
    io::stdout().write_all(&model.to_bytes())?;
    Ok(())
}

fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    match args.as_slice() {
        [cmd, folder, mode, iters] if cmd == "--train" => {
            let cues = match mode.as_str() {
                "single" => Cues::Single,
                "dialogue" => Cues::Dialogue,
                "joint" => Cues::Joint,
                "unordered" => Cues::Unordered,
                "literal" => Cues::Literal,
                _ => anyhow::bail!("invalid cue mode"),
            };
            fit(Path::new(folder), cues, iters.parse()?)?;
        }
        [cmd, path, span] if cmd == "--predict" => {
            let model = CitationModel::from_bytes(&fs::read(path)?).context("invalid selector")?;
            let spans = SpanModel::from_bytes(&fs::read(span)?).context("invalid span model")?;
            for line in io::stdin().lock().lines() {
                let item: Input = serde_json::from_str(&line?)?;
                let result = model
                    .choose(&item.question, &sources(&item.sources), &spans)
                    .map(|v| {
                        let share = v.source_ppm();
                        let p = v.prediction;
                        let choice = match p.selection {
                            Selection::Speaker => (0, 0),
                            Selection::Words { first, last } => (first, last),
                        };
                        json!({"number":v.number,"share":share,
                        "answer":{"mass":p.mass_ppm(),"choice":choice,"span":p.quote.span}})
                    });
                println!("{}", serde_json::to_string(&result)?);
            }
        }
        _ => anyhow::bail!("citation_model --train FOLDER CUES PASSES | --predict SELECTOR SPANS"),
    }
    Ok(())
}
