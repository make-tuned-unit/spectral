//! Check one cited source per request. No answer keys, ranks or IDs.
use anyhow::Result;
use chrono::NaiveDate;
use serde::Deserialize;
use serde_json::json;
use spectral::DatedSource;
use std::io::{self, BufRead, Write};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    question: String,
    text: String,
    date: NaiveDate,
    proposed: NaiveDate,
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let event = match args.next().as_deref() {
        None => false,
        Some("--event") if args.next().is_none() => true,
        _ => anyhow::bail!("usage: period_check [--event]"),
    };
    let mut out = io::BufWriter::new(io::stdout().lock());
    for line in io::stdin().lock().lines() {
        let p: Proposal = serde_json::from_str(&line?)?;
        let source = DatedSource {
            text: &p.text,
            date: Some(p.date),
        };
        if event {
            serde_json::to_writer(&mut out, &source.review_event_date(&p.question, p.proposed))?;
        } else {
            let reading = source.period_for_answer(&p.question, p.proposed).map(|r| {
                json!({"phrase": r.phrase, "recorded_on": r.recorded_on, "suggestion": r.suggestion})
            });
            serde_json::to_writer(&mut out, &reading)?;
        }
        writeln!(out)?;
    }
    out.flush()?;
    Ok(())
}
