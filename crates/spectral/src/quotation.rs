//! Locate an actor's proposed quotation in one original message.
//! This checks provenance only. A match is not proof of relevance or truth.

use crate::CitedContext;
use regex::Regex;
use std::ops::Range;
use std::sync::OnceLock;

/// Original words and their UTF-8 byte range in the stored message.
/// The range excludes any numbering or calendar hints added at delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quotation<'a> {
    pub text: &'a str,
    pub span: Range<usize>,
}

fn tokens() -> &'static Regex {
    static TOKENS: OnceLock<Regex> = OnceLock::new();
    TOKENS.get_or_init(|| Regex::new(r"\w+|[^\w\s]").expect("fixed quotation pattern"))
}

fn matches_word(expected: &str, actual: &str) -> bool {
    if actual.is_ascii() {
        expected.eq_ignore_ascii_case(actual)
    } else {
        expected == actual.to_lowercase()
    }
}

// A prefix table keeps repeated phrases linear. Retain only the starting
// positions of the last pattern-length tokens, even for a long source.
fn locate(source: &str, proposed: &str) -> Option<Range<usize>> {
    let pattern: Vec<_> = tokens()
        .find_iter(proposed)
        .map(|t| t.as_str().to_lowercase())
        .collect();
    let n = pattern.len();
    if n == 0 {
        return None;
    }
    let mut prefix = vec![0; n];
    for i in 1..n {
        let mut j = prefix[i - 1];
        while j > 0 && pattern[j] != pattern[i] {
            j = prefix[j - 1];
        }
        prefix[i] = j + usize::from(pattern[j] == pattern[i]);
    }
    let mut starts = vec![0; n];
    let mut matched = 0;
    for (i, token) in tokens().find_iter(source).enumerate() {
        starts[i % n] = token.start();
        loop {
            if matches_word(&pattern[matched], token.as_str()) {
                matched += 1;
                break;
            }
            if matched == 0 {
                break;
            }
            matched = prefix[matched - 1];
        }
        if matched == n {
            let start = starts[(i + 1) % n];
            let end = token.end();
            let left = source[..start].chars().next_back();
            let right = source[end..].chars().next();
            if [left, right].into_iter().flatten().all(char::is_whitespace) {
                return Some(start..end);
            }
            matched = prefix[n - 1];
        }
    }
    None
}

/// Find the first consecutive, whole whitespace-delimited span. Case and
/// whitespace around punctuation may differ. Words and punctuation must
/// all be present in the same order. Return the source's exact spelling.
pub fn find_quote<'a>(source: &'a str, proposed: &str) -> Option<Quotation<'a>> {
    let span = locate(source, proposed)?;
    Some(Quotation {
        text: &source[span.clone()],
        span,
    })
}

/// A labelled dialogue record in the form "speaker: statement".
/// A text label does not authenticate a speaker.
#[derive(Clone, Copy, Debug)]
pub struct DialogueLine<'a> {
    speaker: &'a str,
    statement: &'a str,
    offset: usize,
}

impl<'a> DialogueLine<'a> {
    /// Keep the original text, including punctuation and whitespace.
    pub fn parse(content: &'a str) -> Option<Self> {
        let (label, rest) = content.split_once(':')?;
        if label.trim().is_empty()
            || label.contains(['\r', '\n'])
            || !rest.starts_with(char::is_whitespace)
        {
            return None;
        }
        let statement = rest.trim_start();
        Some(Self {
            speaker: label,
            statement,
            offset: content.len() - statement.len(),
        })
    }

    /// Explicitly select the label as a separate field.
    pub fn speaker(&self) -> Quotation<'a> {
        Quotation {
            text: self.speaker,
            span: 0..self.speaker.len(),
        }
    }

    /// The words available to an extractive reader.
    pub fn statement(&self) -> &'a str {
        self.statement
    }

    /// Number whitespace-separated words from one for a reader that
    /// selects boundaries. The original statement stays unchanged.
    pub fn numbered_statement(&self) -> String {
        use std::fmt::Write;
        let mut text = String::with_capacity(self.statement.len());
        for (i, word) in self.statement.split_whitespace().enumerate() {
            if i > 0 {
                text.push(' ');
            }
            write!(&mut text, "{}:{word}", i + 1).expect("writing to a String");
        }
        text
    }

    /// Resolve one-based inclusive positions in the statement. Preserve
    /// the original spacing and the selected occurrence of repeated text.
    /// The speaker is a separate choice and cannot be selected by zero.
    pub fn words(&self, first: usize, last: usize) -> Option<Quotation<'a>> {
        static WORD: OnceLock<Regex> = OnceLock::new();
        let offset = first.checked_sub(1)?;
        let distance = last.checked_sub(first)?;
        let mut words = WORD
            .get_or_init(|| Regex::new(r"\S+").expect("fixed word pattern"))
            .find_iter(self.statement);
        let start = words.nth(offset)?;
        let end = if distance == 0 {
            start.end()
        } else {
            words.nth(distance - 1)?.end()
        };
        Some(Quotation {
            text: &self.statement[start.start()..end],
            span: start.start() + self.offset..end + self.offset,
        })
    }

    /// A statement quote cannot cross the speaker boundary. Byte offsets
    /// are absolute in the labelled message.
    pub fn quote(&self, proposed: &str) -> Option<Quotation<'a>> {
        let mut hit = find_quote(self.statement, proposed)?;
        hit.span = hit.span.start + self.offset..hit.span.end + self.offset;
        Some(hit)
    }
}

impl CitedContext {
    /// Search only the original record at the one-based citation.
    /// This does not report use or give a neighbor credit.
    pub fn quote(&self, number: usize, proposed: &str) -> Option<Quotation<'_>> {
        find_quote(&self.source(number)?.content, proposed)
    }

    /// Look up a labelled statement by number in this delivery.
    pub fn dialogue_line(&self, number: usize) -> Option<DialogueLine<'_>> {
        DialogueLine::parse(&self.source(number)?.content)
    }
}
