//! Source-local calendar readings for a cited answer. No query, current
//! clock or neighboring event can supply a missing source date.
use crate::{
    resolve_relative_dates, Brain, Certainty, DialogueTurn, EncounterMemory, Error, TurnReceipt,
    Visibility,
};
use chrono::NaiveDate;

mod event;
mod period;
mod reading;
pub use event::{DateBasis, EventDateReview, EventMismatch};
pub use period::PeriodReading;
pub use reading::{EventTimeContext, SourceTime, TimePrecision};

/// The ordinary dated view is the control. Calendar calculations are opt-in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CalendarMode {
    #[default]
    Recorded,
    WithHints,
}

/// One rendered snapshot and its stable source table. Keep this instance
/// until the reply is checked. Drop it on edits or changes of permission.
pub struct CitedContext {
    text: String,
    sources: Vec<DialogueTurn>,
}

impl CitedContext {
    pub(crate) fn from_turns(sources: Vec<DialogueTurn>, mode: CalendarMode) -> Self {
        let messages: Vec<_> = sources
            .iter()
            .map(|s| DatedSource {
                date: s.memory.created_at.as_deref().and_then(source_day),
                text: &s.memory.content,
            })
            .collect();
        let text = render(&messages, mode == CalendarMode::WithHints);
        Self { text, sources }
    }

    fn entry(&self, number: usize) -> Option<&DialogueTurn> {
        self.sources.get(number.checked_sub(1)?)
    }

    /// Numbered messages to pass to an actor. No evidence from other turns.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Resolve a one-based citation. Zero means no source. Resolving a
    /// citation does not establish support or report a use. For feedback,
    /// use [Self::feedback_key] after checking the cited statement.
    pub fn source(&self, number: usize) -> Option<&EncounterMemory> {
        Some(&self.entry(number)?.memory)
    }

    fn dated_source(&self, number: usize) -> Option<DatedSource<'_>> {
        let source = self.source(number)?;
        Some(DatedSource {
            date: source.created_at.as_deref().and_then(source_day),
            text: &source.content,
        })
    }

    /// The direct hit that brought a neighboring message into context.
    /// Direct hits and invalid citation numbers have no such anchor.
    pub fn via(&self, number: usize) -> Option<&str> {
        self.entry(number)?.via.as_deref()
    }

    /// Only a direct selection can earn credit through its citation. A
    /// neighbor never transfers credit to its anchor, even if the same
    /// record also appears farther down the retrieved list.
    pub fn feedback_key(&self, number: usize) -> Option<&str> {
        let source = self.entry(number)?;
        source.via.is_none().then_some(source.memory.key.as_str())
    }
}

fn source_day(timestamp: &str) -> Option<NaiveDate> {
    // Keep the recorded local day even when conversion to UTC crosses midnight.
    chrono::DateTime::parse_from_rfc3339(timestamp)
        .map(|t| t.date_naive())
        .or_else(|_| {
            chrono::NaiveDateTime::parse_from_str(timestamp, "%Y-%m-%d %H:%M:%S%.f")
                .map(|t| t.date())
        })
        .ok()
}

impl Brain {
    /// Read up to `limit` ranked sources at the requested clearance. A stale,
    /// hidden or missing member fails the prefix instead of renumbering it.
    /// Uses the observation timestamp of the current content, which may
    /// differ from a key's original creation date. Enable hints only if that
    /// timestamp represents when the statement was made.
    pub fn cited_context(
        &self,
        receipt: &TurnReceipt,
        visibility: Visibility,
        limit: usize,
        mode: CalendarMode,
    ) -> Result<CitedContext, Error> {
        let count = limit.min(receipt.delivered.len());
        let sources = self
            .inner
            .citation_sources(&receipt.id, visibility, count)?;
        for (rank, (expected, actual)) in receipt.delivered.iter().zip(&sources).enumerate() {
            if expected.rank != rank || expected.id != actual.id || expected.key != actual.key {
                return Err(Error::Schema(
                    "citation order differs from stored delivery".into(),
                ));
            }
        }
        let turns = sources
            .into_iter()
            .map(|memory| DialogueTurn { memory, via: None })
            .collect();
        Ok(CitedContext::from_turns(turns, mode))
    }
}

/// One source as it will be shown to the reader. Supply the original
/// utterance's calendar day, or None when the recording date is unknown.
#[derive(Clone, Copy)]
pub struct DatedSource<'a> {
    pub date: Option<NaiveDate>,
    pub text: &'a str,
}

/// Keep ambiguous calendar periods at their stated precision. A resolver's
/// representative weekend or weekday is never evidence for an exact date.
pub fn hints(text: &str, date: NaiveDate) -> Vec<String> {
    let mut result = Vec::new();
    for item in resolve_relative_dates(text, date) {
        let precision = if item.certainty == Certainty::Exact {
            "%-d %B %Y"
        } else if item
            .phrase
            .split_whitespace()
            .any(|s| matches!(s, "month" | "months"))
        {
            "%B %Y"
        } else if item
            .phrase
            .split_whitespace()
            .any(|s| matches!(s, "year" | "years"))
        {
            "%Y"
        } else {
            continue;
        };
        let phrase = item.phrase.split_whitespace().collect::<Vec<_>>().join(" ");
        let hint = format!("{phrase} = {}", item.resolved.format(precision));
        if !result.contains(&hint) {
            result.push(hint);
        }
    }
    result
}

/// Number the sources in the supplied order. Keep each source on one line
/// so a line break in quoted text cannot start another numbered record.
pub fn render(sources: &[DatedSource<'_>], with_hints: bool) -> String {
    let mut lines = Vec::with_capacity(sources.len());
    for (i, source) in sources.iter().enumerate() {
        let day = source
            .date
            .map(|d| d.format("%-d %B %Y").to_string())
            .unwrap_or_else(|| "undated".to_owned());
        let text = source.text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut line = format!("[{}] {day} | {text}", i + 1);
        if let Some(date) = source.date.filter(|_| with_hints) {
            let notes = hints(&text, date);
            if !notes.is_empty() {
                line.push_str(&format!(" [Calendar: {}]", notes.join("; ")));
            }
        }
        lines.push(line);
    }
    lines.join("\n")
}
