//! Non-destructive contradiction and supersession surfacing over delivered hits.
//!
//! Nothing here deletes, hides, or reorders delivered memories. It flags pairs
//! of retrieved hits that appear to supersede an earlier personal state
//! assertion or reverse each other's polarity or argument direction so the
//! actor sees the tension explicitly instead of guessing.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDateTime, Utc};
use spectral_ingest::MemoryHit;
use spectral_recognition::{detect_conflict, RecognitionConflict};

use crate::supersession::topic_key;

/// Why two delivered hits are flagged as conflicting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HitConflictKind {
    /// A later hit in a distinct episode/session restates the same
    /// conservatively-extracted attribute (e.g. "my editor").
    Superseded { topic: String },
    /// Two lexically aligned hits carry a deterministic polarity flip or
    /// role-direction swap from `spectral_recognition::detect_conflict`.
    Reversed(RecognitionConflict),
}

/// One surfaced contradiction or supersession between two delivered hits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitConflict {
    /// Chronologically earlier hit key (or earlier in delivery order when
    /// timestamps are absent or tied).
    pub older_key: String,
    /// Chronologically later hit key.
    pub newer_key: String,
    pub kind: HitConflictKind,
}

/// Minimum shared normalized content words before checking polarity/direction.
const MIN_SHARED_CONTENT_WORDS: usize = 2;
/// Minimum content-word Jaccard similarity before checking polarity/direction.
const MIN_CONTENT_JACCARD: f64 = 0.45;
/// Bound pairwise inspection on unusually large deliveries.
pub(super) const MAX_INSPECTED_HITS: usize = 64;

/// Inspect a delivered shortlist for conservative supersessions and deterministic
/// polarity/direction reversals. Pure read — never modifies or drops `hits`.
///
/// Orders hits by `created_at`, the only time a hit carries. A turn knows when
/// each current text was observed and uses that, so a corrected memory counts
/// from its correction.
pub fn detect_hit_conflicts(hits: &[MemoryHit]) -> Vec<HitConflict> {
    detect_hit_conflicts_at(hits, &HashMap::new())
}

/// As [`detect_hit_conflicts`], with the observation times known by memory ID.
pub(super) fn detect_hit_conflicts_at(
    hits: &[MemoryHit],
    observed: &HashMap<String, String>,
) -> Vec<HitConflict> {
    let n = hits.len().min(MAX_INSPECTED_HITS);
    if n < 2 {
        return Vec::new();
    }

    let times: Vec<Option<DateTime<Utc>>> = hits[..n]
        .iter()
        .map(|h| parse_time(observed.get(&h.id).or(h.created_at.as_ref())?))
        .collect();
    let sessions: Vec<String> = hits[..n].iter().map(session_of).collect();
    let topics: Vec<Option<String>> = hits[..n]
        .iter()
        .map(|h| topic_key(strip_speaker_prefix(&h.content)))
        .collect();
    let bodies: Vec<&str> = hits[..n]
        .iter()
        .map(|h| strip_speaker_prefix(&h.content).trim())
        .collect();
    let word_sets: Vec<HashSet<String>> = bodies.iter().map(|b| content_word_set(b)).collect();

    let mut out = Vec::new();
    let mut seen_pairs: HashSet<(String, String)> = HashSet::new();

    // Pass 1: conservative cross-session attribute supersessions with strict
    // chronological ordering so undated/same-time elaborations are never flagged.
    for i in 0..n {
        let Some(topic_i) = topics[i].as_deref() else {
            continue;
        };
        for j in (i + 1)..n {
            if topics[j].as_deref() != Some(topic_i) {
                continue;
            }
            if sessions[i] == sessions[j] || bodies[i].eq_ignore_ascii_case(bodies[j]) {
                continue;
            }
            let (Some(ti), Some(tj)) = (times[i], times[j]) else {
                continue;
            };
            if ti == tj {
                continue;
            }
            let (older, newer) = if ti < tj { (i, j) } else { (j, i) };
            let pair = (hits[older].key.clone(), hits[newer].key.clone());
            if seen_pairs.insert(pair.clone()) {
                out.push(HitConflict {
                    older_key: pair.0,
                    newer_key: pair.1,
                    kind: HitConflictKind::Superseded {
                        topic: topic_i.to_owned(),
                    },
                });
            }
        }
    }

    // Pass 2: high-overlap lexical pairs with a deterministic polarity flip or
    // argument-direction swap.
    for i in 0..n {
        if word_sets[i].len() < MIN_SHARED_CONTENT_WORDS {
            continue;
        }
        for j in (i + 1)..n {
            if word_sets[j].len() < MIN_SHARED_CONTENT_WORDS {
                continue;
            }
            if bodies[i].eq_ignore_ascii_case(bodies[j]) {
                continue;
            }
            let shared = word_sets[i].intersection(&word_sets[j]).count();
            if shared < MIN_SHARED_CONTENT_WORDS {
                continue;
            }
            let union = word_sets[i].len() + word_sets[j].len() - shared;
            if union == 0 || (shared as f64 / union as f64) < MIN_CONTENT_JACCARD {
                continue;
            }
            let (older, newer) = match (times[i], times[j]) {
                (Some(ti), Some(tj)) if ti < tj => (i, j),
                (Some(ti), Some(tj)) if tj < ti => (j, i),
                _ => (i, j),
            };
            let pair = (hits[older].key.clone(), hits[newer].key.clone());
            if seen_pairs.contains(&pair) {
                continue;
            }
            if let Some(conflict) = detect_conflict(bodies[older], bodies[newer]) {
                seen_pairs.insert(pair.clone());
                out.push(HitConflict {
                    older_key: pair.0,
                    newer_key: pair.1,
                    kind: HitConflictKind::Reversed(conflict),
                });
            }
        }
    }

    out
}

fn strip_speaker_prefix(text: &str) -> &str {
    let Some((prefix, rest)) = text.split_once(": ") else {
        return text;
    };
    let is_role = matches!(
        prefix.to_ascii_lowercase().as_str(),
        "user" | "human" | "assistant" | "ai" | "system"
    );
    let is_name = prefix.starts_with(char::is_uppercase)
        && prefix.chars().count() <= 31
        && prefix
            .chars()
            .all(|c| c.is_alphanumeric() || " .'-_".contains(c));
    if is_role || is_name {
        rest
    } else {
        text
    }
}

fn parse_time(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.to_utc())
        .or_else(|_| {
            NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f").map(|dt| dt.and_utc())
        })
        .ok()
}

fn session_of(hit: &MemoryHit) -> String {
    hit.episode_id
        .clone()
        .or_else(|| hit.key.split(':').next().map(|s| s.to_string()))
        .unwrap_or_default()
}

fn content_word_set(text: &str) -> HashSet<String> {
    const STOP: &[&str] = &[
        "the", "and", "for", "that", "this", "with", "from", "are", "was", "were", "have", "has",
        "had", "but", "you", "your", "our", "their", "his", "her", "its", "can", "will", "would",
        "could", "should", "about", "into", "over", "after", "before", "does", "did", "not",
        "never", "dont", "doesn", "doesnt", "didnt", "cant", "cannot", "wont", "isnt", "arent",
        "wasnt", "werent", "without", "neither", "nor", "none", "false", "true", "now", "still",
    ];
    let mut out = HashSet::new();
    for raw in text.split(|c: char| !c.is_alphanumeric()) {
        if raw.len() < 3 {
            continue;
        }
        let mut lower = raw.to_lowercase();
        if STOP.contains(&lower.as_str()) {
            continue;
        }
        if lower.len() > 3
            && lower.ends_with('s')
            && !lower.ends_with("ss")
            && !lower.ends_with("us")
            && !lower.ends_with("is")
        {
            lower.pop();
        }
        out.insert(lower);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(key: &str, episode: &str, created_at: &str, content: &str) -> MemoryHit {
        MemoryHit {
            id: key.into(),
            key: key.into(),
            content: content.into(),
            wing: None,
            hall: None,
            signal_score: 1.0,
            visibility: "private".into(),
            hits: 1,
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: Some(created_at.into()),
            last_reinforced_at: None,
            episode_id: Some(episode.into()),
            declarative_density: None,
            description: None,
            source_brain_id: None,
            signature: None,
        }
    }

    #[test]
    fn flags_cross_session_supersession_and_polarity_reversal() {
        let hits = vec![
            hit(
                "k1",
                "ep1",
                "2026-01-01T10:00:00Z",
                "User: My editor is Vim",
            ),
            hit(
                "k2",
                "ep2",
                "2026-02-01T10:00:00Z",
                "User: My editor is Helix",
            ),
            hit(
                "k3",
                "ep3",
                "2026-01-05T10:00:00Z",
                "User: We enabled strict TLS validation for checkout",
            ),
            hit(
                "k4",
                "ep4",
                "2026-02-05T10:00:00Z",
                "User: We disabled strict TLS validation for checkout",
            ),
        ];
        let conflicts = detect_hit_conflicts(&hits);
        assert!(conflicts.iter().any(|c| {
            c.older_key == "k1"
                && c.newer_key == "k2"
                && c.kind
                    == HitConflictKind::Superseded {
                        topic: "editor".into(),
                    }
        }));
        assert!(conflicts.iter().any(|c| {
            c.older_key == "k3"
                && c.newer_key == "k4"
                && c.kind == HitConflictKind::Reversed(RecognitionConflict::Polarity)
        }));
    }

    #[test]
    fn does_not_flag_unrelated_hits_or_same_session_elaboration() {
        let hits = vec![
            hit("k1", "ep1", "2026-01-01T10:00:00Z", "My laptop is old"),
            hit(
                "k2",
                "ep1",
                "2026-01-01T10:05:00Z",
                "My laptop is a Framework 13",
            ),
            hit(
                "k3",
                "ep2",
                "2026-02-01T10:00:00Z",
                "We deployed the billing service without incident",
            ),
        ];
        assert!(detect_hit_conflicts(&hits).is_empty());
    }
}
