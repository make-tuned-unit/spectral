//! Fit on labeled pairs or audit unlabelled requests. In bank mode the
//! reference sentence for each probe is withheld, including its row ID.
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::json;
use spectral_recognition::{
    order::{OrderCues, OrderExample, OrderModel},
    InMemoryRecognitionStore, RecognitionConfig, RecognitionEngine,
};
use std::{
    collections::HashSet,
    fs,
    io::{self, BufRead, Write},
    path::Path,
};

const ARMS: [(&str, OrderCues); 3] = [
    ("bag", OrderCues::Bag),
    ("literal", OrderCues::Literal),
    ("landmarks", OrderCues::Landmarks),
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Training {
    s1: String,
    s2: String,
    label: u8,
}

fn train(mode: &str, rounds: usize) -> Result<()> {
    let (_, cues) = ARMS
        .iter()
        .find(|v| v.0 == mode)
        .context("unknown feature family")?;
    let mut rows = Vec::new();
    for line in io::stdin().lock().lines() {
        let row: Training = serde_json::from_str(&line?)?;
        ensure!(row.label <= 1);
        rows.push(
            OrderExample::new(&row.s1, &row.s2, row.label == 1, *cues)
                .context("invalid training pair")?,
        );
    }
    let model = OrderModel::fit(&rows, rounds).context("invalid training set")?;
    io::stdout().write_all(&model.to_bytes())?;
    Ok(())
}

fn overlap(a: &str, b: &str) -> [f64; 2] {
    let words = |s: &str| {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .map(str::to_lowercase)
            .collect::<Vec<_>>()
    };
    let (x, y) = (words(a), words(b));
    let (left, right) = (
        x.iter().collect::<HashSet<_>>(),
        y.iter().collect::<HashSet<_>>(),
    );
    let j = left.intersection(&right).count() as f64 / left.union(&right).count().max(1) as f64;
    let mut dp = vec![0; y.len() + 1];
    for k in &x {
        let mut prev = 0;
        for (i, t) in y.iter().enumerate() {
            let old = dp[i + 1];
            dp[i + 1] = if k == t { prev + 1 } else { dp[i].max(old) };
            prev = old;
        }
    }
    [
        j,
        2.0 * dp[y.len()] as f64 / (x.len() + y.len()).max(1) as f64,
    ]
}

fn judge(models: &[OrderModel], a: &str, b: &str) -> Result<Vec<f64>> {
    let mut row = Vec::new();
    for m in models {
        row.push(m.review(a, b).context("unsupported sentence")?.margin);
    }
    row.extend(overlap(a, b));
    Ok(row)
}

fn predict(mode: &str, folder: &Path) -> Result<()> {
    let models = ARMS
        .iter()
        .map(|(name, _)| {
            OrderModel::from_bytes(&fs::read(folder.join(format!("{name}.model")))?)
                .context("invalid model")
        })
        .collect::<Result<Vec<_>>>()?;
    let mut lines = io::stdin().lock().lines();
    if mode == "--pairs" {
        for line in lines {
            let [a, b]: [String; 2] = serde_json::from_str(&line?)?;
            let mut engine = RecognitionEngine::new(
                InMemoryRecognitionStore::default(),
                RecognitionConfig::default(),
            );
            engine.enroll("source", &a)?;
            let mut scores = judge(&models, &a, &b)?;
            scores.push(engine.recognize(&b)?.familiarity);
            println!("{}", json!(scores));
        }
    } else {
        let bank: Vec<String> = serde_json::from_str(&lines.next().context("missing bank")??)?;
        let mut engine = RecognitionEngine::new(
            InMemoryRecognitionStore::default(),
            RecognitionConfig::default(),
        );
        for (i, a) in bank.iter().enumerate() {
            engine.enroll(&i.to_string(), a)?;
        }
        for line in lines {
            let b: String = serde_json::from_str(&line?)?;
            let r = engine.recognize(&b)?;
            let mut traces = Vec::new();
            for trace in &r.traces {
                let a = &bank[trace.memory_id.parse::<usize>()?];
                traces.push(judge(&models, a, &b)?);
            }
            let mut bank_scores = Vec::new();
            for model in &models {
                let reviews = model
                    .review_traces(&b, &r, |id| {
                        bank.get(id.parse::<usize>().ok()?).map(String::as_str)
                    })
                    .context("missing source")?;
                bank_scores.push(reviews.agreement());
            }
            println!("{}", json!([r.familiarity, traces, bank_scores]));
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    match args.as_slice() {
        [cmd, mode, n] if cmd == "--train" => train(mode, n.parse()?),
        [cmd, folder] if matches!(cmd.as_str(), "--pairs" | "--bank") => {
            predict(cmd, Path::new(folder))
        }
        _ => anyhow::bail!("order_review --train MODE ROUNDS | --pairs MODELS | --bank MODELS"),
    }
}
