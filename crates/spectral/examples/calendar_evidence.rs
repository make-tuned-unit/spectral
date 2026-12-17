//! Label-blind renderer for scripts/calendar_answers.py.
use anyhow::Result;
use chrono::NaiveDate;
use serde::Deserialize;
use serde_json::json;
use spectral::calendar::{render, DatedSource};
use std::io::{self, BufRead, Write};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    date: NaiveDate,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Timing {
    question: String,
    source: Source,
}

fn main() -> Result<()> {
    let timing = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [flag] if flag == "--event-time" => true,
        _ => anyhow::bail!("usage: calendar_evidence [--event-time]"),
    };
    let mut out = io::BufWriter::new(io::stdout().lock());
    for line in io::stdin().lock().lines() {
        if timing {
            let request: Timing = serde_json::from_str(&line?)?;
            let source = DatedSource {
                date: Some(request.source.date),
                text: &request.source.text,
            };
            let reading = source.event_time(&request.question);
            let annotation = reading.as_ref().and_then(|r| r.annotation());
            writeln!(
                out,
                "{}",
                json!({"reading":reading,"annotation":annotation})
            )?;
            continue;
        }
        let rows: Vec<Source> = serde_json::from_str(&line?)?;
        let sources: Vec<_> = rows
            .iter()
            .map(|r| DatedSource {
                date: Some(r.date),
                text: &r.text,
            })
            .collect();
        writeln!(
            out,
            "{}",
            json!({"dated":render(&sources,false),"calendar":render(&sources,true)})
        )?;
    }
    out.flush()?;
    Ok(())
}
