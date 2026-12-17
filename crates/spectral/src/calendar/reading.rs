//! Read a dated statement at its own precision, before a reader proposes
//! an answer. All evidence stays attached to one citation.
use super::{CitedContext, DatedSource, EventMismatch};
use crate::{Certainty, ResolvedDate};
use chrono::{Datelike, NaiveDate, Weekday};
use serde::Serialize;
use std::ops::Range;

/// Precision of a source statement. Only Day supplies an exact calendar day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TimePrecision {
    Day,
    Weekday,
    Weekend,
    Week,
    Month,
    Year,
}

/// An advisory reading with the original UTF-8 byte range of the time
/// phrase. Inspect the matching words and surrounding statement before use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SourceTime {
    pub recorded_on: NaiveDate,
    pub span: Range<usize>,
    pub precision: TimePrecision,
    pub matched: Vec<(String, String)>,
    pub missing: Vec<String>,
    pub decision: Result<String, EventMismatch>,
}

impl SourceTime {
    /// A renderer suffix. Withheld suggestions never reach the reader.
    pub fn annotation(&self) -> Option<String> {
        self.decision
            .as_ref()
            .ok()
            .map(|value| format!(" [Event time: {value}]"))
    }
}

/// The exact messages shown to an actor and the choices offered alongside
/// them. Drop the snapshot when the underlying records or permissions change.
pub struct EventTimeContext<'a> {
    context: &'a CitedContext,
    text: String,
    readings: Vec<Option<SourceTime>>,
}

impl EventTimeContext<'_> {
    /// Numbered lines with any supported time readings appended.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Original source and feedback table. No new delivery is created.
    pub fn context(&self) -> &CitedContext {
        self.context
    }

    /// Inspect the time phrase, recognition evidence or reason for withholding.
    pub fn reading(&self, number: usize) -> Option<&SourceTime> {
        self.readings.get(number.checked_sub(1)?)?.as_ref()
    }

    /// Resolve an actor's explicit, one-based choice. Only a time offered at
    /// this exact citation is eligible. Never parse a value from message text.
    pub fn selected_time(&self, number: usize) -> Option<&str> {
        self.reading(number)?.decision.as_deref().ok()
    }

    /// Whether a reader can select any time in this context.
    pub fn has_times(&self) -> bool {
        self.readings.iter().flatten().any(|r| r.decision.is_ok())
    }
}

impl CitedContext {
    /// Check a single one-based source without querying, reordering or
    /// reporting use. An absent reading leaves the event time unverified.
    pub fn event_time(&self, question: &str, number: usize) -> Option<SourceTime> {
        self.dated_source(number)?.event_time(question)
    }

    /// Append supported readings to the original numbered lines. Use only
    /// when the stored dates are the dates the statements were made.
    pub fn with_event_times(&self, question: &str) -> EventTimeContext<'_> {
        let mut text = String::with_capacity(self.text().len());
        let mut readings = Vec::with_capacity(self.sources.len());
        for (i, line) in self.text().lines().enumerate() {
            if i > 0 {
                text.push('\n');
            }
            text.push_str(line);
            let reading = self.event_time(question, i + 1);
            if let Some(note) = reading.as_ref().and_then(SourceTime::annotation) {
                text.push_str(&note);
            }
            readings.push(reading);
        }
        EventTimeContext {
            context: self,
            text,
            readings,
        }
    }
}

impl DatedSource<'_> {
    /// Read the sole time cue for an English “when” question. Reject
    /// conflicting anchors and preserve ambiguous weekdays as relations.
    /// A withheld decision identifies a cue without asserting event support.
    pub fn event_time(self, question: &str) -> Option<SourceTime> {
        let recorded_on = self.date?;
        let hit = self.single_cue(question)?;
        let (precision, answer) = self.read_time(&hit)?;
        let evidence = self.event_evidence(question, &hit)?;
        Some(SourceTime {
            recorded_on,
            span: evidence.span,
            precision,
            matched: evidence.matched,
            missing: evidence.missing,
            decision: evidence.support.map(|()| answer),
        })
    }

    fn read_time(self, hit: &ResolvedDate) -> Option<(TimePrecision, String)> {
        let day = self.date?;
        let anchor = day.format("%-d %B %Y");
        // "The Friday before" needs an external reference event.
        if hit.phrase.ends_with("before") {
            return None;
        }
        if hit.certainty == Certainty::Exact {
            return Some((
                TimePrecision::Day,
                hit.resolved.format("%-d %B %Y").to_string(),
            ));
        }
        let words = hit.phrase.split_whitespace().collect::<Vec<_>>();
        if let Some(period) = self.period_reading(hit) {
            let unit = match *words.last()? {
                "week" => TimePrecision::Week,
                "weekend" => TimePrecision::Weekend,
                "month" => TimePrecision::Month,
                "year" => TimePrecision::Year,
                _ => return None,
            };
            return Some((unit, period.suggestion));
        }
        let result = match words.as_slice() {
            ["this", "week"] => (TimePrecision::Week, format!("the week of {anchor}")),
            ["this", "month"] | [_, "month" | "months", "ago"] => (
                TimePrecision::Month,
                hit.resolved.format("%B %Y").to_string(),
            ),
            ["this", "year"] | [_, "year" | "years", "ago"] => {
                (TimePrecision::Year, hit.resolved.format("%Y").to_string())
            }
            ["past", "weekend"] if !matches!(day.weekday(), Weekday::Sat | Weekday::Sun) => (
                TimePrecision::Weekend,
                format!("the weekend before {anchor}"),
            ),
            // Do not turn a weekend at a boundary into a weekday.
            [_, "weekend"] => return None,
            ["last" | "past", name] | ["next", name] | ["this", "coming", name] => {
                let weekday = crate::temporal::weekday_from(name)?;
                if weekday != hit.resolved.weekday() {
                    return None;
                }
                let relation = if matches!(words[0], "last" | "past") {
                    "before"
                } else {
                    "after"
                };
                (
                    TimePrecision::Weekday,
                    format!("the {} {relation} {anchor}", hit.resolved.format("%A")),
                )
            }
            _ => return None,
        };
        Some(result)
    }
}
