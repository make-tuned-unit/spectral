//! Conservative checks for changes that can survive a high lexical score.
//! These veto identity. They cannot establish agreement or current truth.

use crate::{RecognitionResult, Verdict};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RecognitionConflict {
    Polarity,
    Value,
    Direction,
}

impl RecognitionResult {
    /// Compare against the actual winning bytes where a caller has access
    /// to them. The standalone fingerprint index does not store original text.
    pub fn check_winner(&mut self, observed: &str, prior: &str) {
        if !matches!(self.verdict, Verdict::Recognized { .. }) || observed == prior {
            return;
        }
        if let Some(change) = conflict(observed, prior) {
            self.conflict = Some(change);
            self.verdict = Verdict::Familiar;
        }
    }
}

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !(c.is_alphanumeric() || matches!(c, '\'' | '’' | '.' | '-' | '_')))
        .map(|w| w.trim_matches('.'))
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn negative(w: &str) -> bool {
    matches!(
        w,
        "not"
            | "no"
            | "never"
            | "against"
            | "without"
            | "cannot"
            | "denied"
            | "rejected"
            | "cancelled"
            | "canceled"
            | "refused"
            | "disabled"
    ) || w.ends_with("n't")
        || w.ends_with("n’t")
}

fn values(words: &[String]) -> Vec<&String> {
    words
        .iter()
        .filter(|w| w.chars().any(|c| c.is_numeric()))
        .collect()
}

const ANTONYM_PAIRS: &[(&[&str], &[&str])] = &[
    (
        &[
            "allow",
            "allowed",
            "permit",
            "permitted",
            "approve",
            "approved",
            "accept",
            "accepted",
        ],
        &[
            "deny",
            "denied",
            "block",
            "blocked",
            "reject",
            "rejected",
            "forbid",
            "forbidden",
            "revoke",
            "revoked",
        ],
    ),
    (&["enable", "enabled"], &["disable", "disabled"]),
    (
        &["increase", "increased", "raise", "raised", "higher"],
        &[
            "decrease",
            "decreased",
            "lower",
            "lowered",
            "reduce",
            "reduced",
        ],
    ),
    (
        &["start", "started", "resume", "resumed"],
        &[
            "stop", "stopped", "halt", "halted", "abort", "aborted", "pause", "paused",
        ],
    ),
    (
        &["succeed", "succeeded", "pass", "passed"],
        &["fail", "failed"],
    ),
    (
        &["keep", "kept", "retain", "retained"],
        &[
            "delete", "deleted", "remove", "removed", "drop", "dropped", "purge", "purged",
        ],
    ),
    (&["before"], &["after"]),
];

fn has_any(words: &[String], set: &[&str]) -> bool {
    words.iter().any(|w| set.contains(&w.as_str()))
}

fn antonym_flip(a: &[String], b: &[String]) -> bool {
    ANTONYM_PAIRS.iter().any(|&(pos, neg)| {
        let a_pos = has_any(a, pos);
        let a_neg = has_any(a, neg);
        let b_pos = has_any(b, pos);
        let b_neg = has_any(b, neg);
        (a_pos && !a_neg && b_neg && !b_pos) || (a_neg && !a_pos && b_pos && !b_neg)
    })
}

fn is_role_function_word(w: &str) -> bool {
    matches!(
        w,
        "a" | "an"
            | "the"
            | "and"
            | "or"
            | "but"
            | "to"
            | "from"
            | "by"
            | "in"
            | "on"
            | "at"
            | "of"
            | "for"
            | "with"
            | "into"
            | "onto"
            | "over"
            | "under"
            | "is"
            | "was"
            | "are"
            | "were"
            | "be"
            | "been"
            | "that"
            | "this"
            | "these"
            | "those"
            | "it"
            | "its"
    )
}

fn unique_positions(words: &[String]) -> std::collections::HashMap<&str, (usize, usize)> {
    let mut counts: std::collections::HashMap<&str, (usize, usize)> =
        std::collections::HashMap::new();
    for (pos, w) in words.iter().enumerate() {
        counts
            .entry(w.as_str())
            .and_modify(|e| e.0 += 1)
            .or_insert((1, pos));
    }
    counts
}

/// Detect a cross-pivot role inversion (`x < m < y` in `a`, `y < m < x` in `b`)
/// over words appearing uniquely in both texts, catching unequal-length swaps
/// such as `"Alice paid Bob yesterday"` vs `"Bob paid Alice"` without tripping
/// on clause fronting (`"A B C"` → `"C A B"`).
fn cross_pivot_inversion(a: &[String], b: &[String]) -> bool {
    let ua = unique_positions(a);
    let ub = unique_positions(b);
    let mut shared: Vec<(&str, usize, usize)> = ua
        .into_iter()
        .filter_map(|(w, (ca, pa))| {
            if ca != 1 || matches!(w, "a" | "an" | "the") {
                return None;
            }
            let &(cb, pb) = ub.get(w)?;
            (cb == 1).then_some((w, pa, pb))
        })
        .collect();
    if shared.len() < 3 {
        return false;
    }
    shared.sort_unstable_by_key(|&(_, pa, _)| pa);
    // Walk pivot `m` in the middle; look for content tokens `x` before `m` and
    // `y` after `m` in `a` that land strictly on opposite sides of `m` in `b`.
    for m in 1..shared.len() - 1 {
        let m_pb = shared[m].2;
        let left_after = shared[..m]
            .iter()
            .any(|&(w, _, pb)| !is_role_function_word(w) && pb > m_pb);
        if !left_after {
            continue;
        }
        let right_before = shared[m + 1..]
            .iter()
            .any(|&(w, _, pb)| !is_role_function_word(w) && pb < m_pb);
        if right_before {
            return true;
        }
    }
    false
}

/// Detect conservative polarity, numeric-value, or role-direction conflicts
/// between two texts that otherwise share high lexical overlap.
pub fn detect_conflict(observed: &str, prior: &str) -> Option<RecognitionConflict> {
    if observed == prior {
        return None;
    }
    conflict(observed, prior)
}

fn conflict(a: &str, b: &str) -> Option<RecognitionConflict> {
    let (a, b) = (words(a), words(b));
    let negations = |v: &[String]| v.iter().filter(|w| negative(w)).count();
    if negations(&a) != negations(&b) || antonym_flip(&a, &b) {
        return Some(RecognitionConflict::Polarity);
    }
    let (av, bv) = (values(&a), values(&b));
    if !av.is_empty() && !bv.is_empty() && av != bv {
        return Some(RecognitionConflict::Value);
    }
    // An exact permutation can exchange participants, direction, or the
    // clause to which a negation applies. Refuse to guess which one changed.
    if a.len() == b.len() && a != b {
        let (mut sa, mut sb) = (a.clone(), b.clone());
        sa.sort_unstable();
        sb.sort_unstable();
        if sa == sb {
            return Some(RecognitionConflict::Direction);
        }
    }
    if cross_pivot_inversion(&a, &b) {
        return Some(RecognitionConflict::Direction);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catches_antonym_reversals_without_tripping_on_balanced_text() {
        assert_eq!(
            detect_conflict(
                "We decided to block the nightly ledger export",
                "We decided to approve the nightly ledger export"
            ),
            Some(RecognitionConflict::Polarity)
        );
        assert_eq!(
            detect_conflict(
                "Decrease the export volume quota to stabilize staging",
                "Increase the export volume quota to stabilize staging"
            ),
            Some(RecognitionConflict::Polarity)
        );
        assert_eq!(
            detect_conflict(
                "Check before the release and verify after the release",
                "Check before the release and log after the release"
            ),
            None
        );
    }

    #[test]
    fn catches_unequal_length_role_swaps_without_tripping_on_fronting() {
        assert_eq!(
            detect_conflict("Bob paid Alice", "Alice paid Bob yesterday"),
            Some(RecognitionConflict::Direction)
        );
        assert_eq!(
            detect_conflict(
                "Migrated from SQLite to Postgres today",
                "Migrated from Postgres to SQLite"
            ),
            Some(RecognitionConflict::Direction)
        );
        // Clause fronting with an added modifier is a cyclic shift (not an
        // exact permutation and not a role swap across a pivot).
        assert_eq!(
            detect_conflict(
                "On Tuesday we moved the staging export",
                "We moved the staging export quickly on Tuesday"
            ),
            None
        );
    }
}
