//! Gap detection: find wings missing summaries, facts, or people.

use regex::Regex;
use rusqlite::Connection;
use std::sync::OnceLock;

/// Report of detected gaps across all wings.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct GapReport {
    /// Wings with enough memories but no summary/index key.
    pub missing_summaries: Vec<(String, usize)>,
    /// Wings with no fact-hall memories.
    pub no_facts: Vec<(String, usize)>,
    /// Wings with no capitalized names in content.
    pub no_people: Vec<(String, usize)>,
    /// Known projects not represented as wings.
    pub unmapped_projects: Vec<String>,
}

static NAME_RE: OnceLock<Regex> = OnceLock::new();

fn name_regex() -> &'static Regex {
    NAME_RE.get_or_init(|| Regex::new(r"\b([A-Z][a-z]+(?:\s+[A-Z][a-z]+)*)\b").unwrap())
}

/// Common non-name capitalized words to filter out.
const STOPWORDS: &[&str] = &[
    "The",
    "This",
    "That",
    "These",
    "Those",
    "When",
    "Where",
    "What",
    "Which",
    "How",
    "Why",
    "Yes",
    "No",
    "True",
    "False",
    "None",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

fn mentions_person(text: &str) -> bool {
    name_regex().find_iter(text).any(|m| {
        let name = m.as_str();
        name.len() > 2 && !STOPWORDS.contains(&name)
    })
}

// Preserve the original SQLite LIKE patterns, including the one-character
// wildcard in "%_summary", "%_project" and "index_%".
fn summary(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    (key.len() > 7 && (key.ends_with("project") || key.ends_with("summary")))
        || (key.len() > 5 && key.starts_with("index"))
}

/// Detect gaps in wings with more than `min_memories` memories.
/// If `known_projects` is provided, checks for unmapped projects.
pub fn find_gaps(
    conn: &Connection,
    min_memories: usize,
    known_projects: Option<&[String]>,
) -> anyhow::Result<GapReport> {
    let rows = crate::review::read(conn, false)?;
    Ok(detect(
        &crate::review::wings(&rows),
        min_memories,
        known_projects,
    ))
}

pub(super) fn detect(
    groups: &crate::review::Wings<'_>,
    min_memories: usize,
    known_projects: Option<&[String]>,
) -> GapReport {
    let mut report = GapReport::default();
    for (&wing, rows) in groups {
        if rows.len() <= min_memories {
            continue;
        }
        if !rows.iter().any(|r| summary(&r.key)) {
            report.missing_summaries.push((wing.into(), rows.len()));
        }
        if !rows.iter().any(|r| r.hall.as_deref() == Some("fact")) {
            report.no_facts.push((wing.into(), rows.len()));
        }
        if !rows.iter().any(|r| mentions_person(&r.content)) {
            report.no_people.push((wing.into(), rows.len()));
        }
    }
    for project in known_projects.unwrap_or_default() {
        let name = project.to_lowercase();
        if !groups.contains_key(name.as_str())
            && !groups.contains_key(name.replace('-', "_").as_str())
        {
            report.unmapped_projects.push(name);
        }
    }
    report
}
