//! A message's own calendar day can be copied into a reply even when
//! the only time mentioned in the message is a different, broader period.
use super::{CitedContext, DatedSource};
use crate::{resolve_relative_dates, ResolvedDate};
use chrono::{Datelike, NaiveDate, Weekday};
use regex::Regex;
use std::sync::OnceLock;

/// An alternative reading for review. Check that the phrase describes
/// the event in the question before adopting it. A match alone cannot
/// establish that link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeriodReading {
    /// The source phrase, lowercased with normalized whitespace.
    pub phrase: String,
    /// The cited message's own day, also the proposed answer being checked.
    pub recorded_on: NaiveDate,
    /// The period at the precision of the statement.
    pub suggestion: String,
}

impl CitedContext {
    /// Inspect a proposed event date against exactly one one-based citation.
    /// Only call this when observation dates represent utterance dates.
    /// The returned suggestion changes neither the answer nor use credit.
    /// No suggestion does not mean that the proposed date was verified.
    pub fn period_for_answer(
        &self,
        question: &str,
        number: usize,
        proposed: NaiveDate,
    ) -> Option<PeriodReading> {
        self.dated_source(number)?
            .period_for_answer(question, proposed)
    }
}

impl DatedSource<'_> {
    /// Check for a copied recording day in an English “when” answer.
    /// Keep only a single unqualified last/next period. Decline competing
    /// dates, quoted time frames and phrases needing another anchor.
    pub fn period_for_answer(self, question: &str, proposed: NaiveDate) -> Option<PeriodReading> {
        if proposed != self.date? {
            return None;
        }
        self.period_reading(&self.single_cue(question)?)
    }

    /// Both review paths must enforce the same source and ambiguity checks.
    pub(super) fn single_cue(self, question: &str) -> Option<ResolvedDate> {
        if !question
            .split_whitespace()
            .next()?
            .eq_ignore_ascii_case("when")
        {
            return None;
        }
        let mut matches = resolve_relative_dates(self.text, self.date?);
        if matches.len() != 1 {
            return None;
        }
        let hit = matches.pop()?;
        // Offsets belong to the lowercased string. Unicode case conversion
        // can change the byte length before the match.
        let text = self.text.to_lowercase();
        let (before, rest) = text.split_at(hit.offset);
        let after = rest.strip_prefix(&hit.phrase)?;
        (!conflicting_cues(before, after)).then_some(hit)
    }

    pub(super) fn period_reading(self, hit: &ResolvedDate) -> Option<PeriodReading> {
        let recorded_on = self.date?;
        let mut words = hit.phrase.split_whitespace();
        let direction = words.next()?;
        let unit = words.next()?;
        if words.next().is_some() || !matches!(direction, "last" | "next") {
            return None;
        }
        let relation = if direction == "last" {
            "before"
        } else {
            "after"
        };
        let suggestion = match unit {
            "weekend" if matches!(recorded_on.weekday(), Weekday::Sat | Weekday::Sun) => {
                return None;
            }
            // Never present the resolver's representative day as the
            // actual start, end or occurrence date of a week or weekend.
            "week" | "weekend" => {
                format!("the {unit} {relation} {}", recorded_on.format("%-d %B %Y"))
            }
            "month" => hit.resolved.format("%B %Y").to_string(),
            "year" => hit.resolved.format("%Y").to_string(),
            _ => return None,
        };
        Some(PeriodReading {
            phrase: format!("{direction} {unit}"),
            recorded_on,
            suggestion,
        })
    }
}

fn conflicting_cues(before: &str, after: &str) -> bool {
    static OTHER: OnceLock<Regex> = OnceLock::new();
    static UNCERTAIN: OnceLock<Regex> = OnceLock::new();
    static PREFIX: OnceLock<Regex> = OnceLock::new();
    static SUFFIX: OnceLock<Regex> = OnceLock::new();
    let other = OTHER.get_or_init(|| {
        Regex::new(concat!(
            r#"[\d"“”]|(?:^|\W)['‘]|['’](?:$|\W)|\b(?:"#,
            r"today|yesterday|tomorrow|tonight|now|ago|recently|later|earlier|",
            r"days?|weeks?|weekends?|months?|years?|mornings?|afternoons?|evenings?|nights?|",
            r"mon(?:day)?|tue(?:s|sday)?|wed(?:nesday)?|thu(?:rs|rsday)?|fri(?:day)?|",
            r"sat(?:urday)?|sun(?:day)?|jan(?:uary)?|feb(?:ruary)?|mar(?:ch)?|apr(?:il)?|",
            r"may|jun(?:e)?|jul(?:y)?|aug(?:ust)?|sep(?:t|tember)?|oct(?:ober)?|",
            r"nov(?:ember)?|dec(?:ember)?|noon|midnight|christmas|easter|thanksgiving)\b"
        ))
        .expect("calendar cue pattern")
    });
    let prefix = PREFIX.get_or_init(|| {
        Regex::new(concat!(
            r"\b(?:the|a|my|our|their|his|her|its|your|since|until|by|before|after|of|",
            r"(?:early|late|mid)(?:\s+in)?)\s*$"
        ))
        .expect("period prefix pattern")
    });
    let suffix = SUFFIX.get_or_init(|| {
        Regex::new(r"^[,\s]*(?:of|before|after|or|until|through|to|except|in)\b")
            .expect("period suffix pattern")
    });
    // A question or a denial is not a claim that an event happened.
    // Limit these checks to the sentence containing the period, so a
    // separate follow-up question does not suppress a clear statement.
    let uncertain = UNCERTAIN.get_or_init(|| {
        Regex::new(concat!(
            r"n['’]t\b|\b(?:no|not|never|neither|nor|without|maybe|might|perhaps|possibly|",
            r"probably|could|if|whether|around|approximately|roughly|almost|instead|except)\b"
        ))
        .expect("uncertainty pattern")
    });
    let boundary = ['.', '!', '?', '？', ';'];
    let start = before.rsplit(boundary).next().unwrap_or_default();
    let end = after.split_inclusive(boundary).next().unwrap_or_default();
    other.is_match(before)
        || other.is_match(after)
        || prefix.is_match(before)
        || suffix.is_match(after)
        || end.ends_with(['?', '？'])
        || uncertain.is_match(start)
        || uncertain.is_match(end)
}
