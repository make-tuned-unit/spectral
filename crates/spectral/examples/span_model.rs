//! Offline training and label-blind span predictions. No persistent brain.
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::json;
use spectral::{
    extraction::{Alignment, Selection, SpanExample, SpanModel},
    quotation::DialogueLine,
};
use std::io::{self, BufRead, Write};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reviewed {
    question: String,
    speaker: String,
    text: String,
    answers: Vec<(usize, usize)>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    question: String,
    speaker: String,
    text: String,
}

fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let lines = io::stdin().lock().lines();
    match args.as_slice() {
        [cmd, passes] if cmd == "--train" || cmd == "--train-literal" => {
            let alignment = if cmd == "--train" {
                Alignment::Recognition
            } else {
                Alignment::Literal
            };
            let mut samples = Vec::new();
            for (i, raw) in lines.enumerate() {
                let item: Reviewed = serde_json::from_str(&raw?)?;
                let message = format!("{}: {}", item.speaker, item.text);
                let line = DialogueLine::parse(&message).context("unlabelled source")?;
                ensure!(line.speaker().text == item.speaker && line.statement() == item.text);
                let answers = item
                    .answers
                    .into_iter()
                    .map(|(first, last)| {
                        if first == 0 && last == 0 {
                            Selection::Speaker
                        } else {
                            Selection::Words { first, last }
                        }
                    })
                    .collect::<Vec<_>>();
                samples.push(
                    SpanExample::with_alignment(&item.question, line, &answers, alignment)
                        .with_context(|| format!("bad review at {i}"))?,
                );
            }
            let model =
                SpanModel::fit(&samples, passes.parse()?).context("need examples and epochs")?;
            io::stdout().write_all(&model.to_bytes())?;
        }
        [cmd, path] if cmd == "--predict" => {
            let model = SpanModel::from_bytes(&std::fs::read(path)?).context("invalid model")?;
            for raw in lines {
                let item: Input = serde_json::from_str(&raw?)?;
                let message = format!("{}: {}", item.speaker, item.text);
                let line = DialogueLine::parse(&message).context("unlabelled source")?;
                ensure!(line.speaker().text == item.speaker && line.statement() == item.text);
                let choice = model.predict(&item.question, line).map(|p| {
                    let indices = match p.selection {
                        Selection::Speaker => (0, 0),
                        Selection::Words { first, last } => (first, last),
                    };
                    json!({"choice": indices, "mass": p.mass_ppm(), "span": p.quote.span})
                });
                println!("{}", serde_json::to_string(&choice)?);
            }
        }
        _ => anyhow::bail!(
            "usage: span_model --train EPOCHS | --train-literal EPOCHS | --predict MODEL"
        ),
    }
    Ok(())
}
