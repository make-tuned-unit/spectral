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

fn conflict(a: &str, b: &str) -> Option<RecognitionConflict> {
    let (a, b) = (words(a), words(b));
    let negations = |v: &[String]| v.iter().filter(|w| negative(w)).count();
    if negations(&a) != negations(&b) {
        return Some(RecognitionConflict::Polarity);
    }
    let (av, bv) = (values(&a), values(&b));
    if !av.is_empty() && !bv.is_empty() && av != bv {
        return Some(RecognitionConflict::Value);
    }
    // An exact permutation can exchange participants, direction, or the
    // clause to which a negation applies. Refuse to guess which one changed.
    if a.len() == b.len() && a != b {
        let (mut a, mut b) = (a, b);
        a.sort_unstable();
        b.sort_unstable();
        if a == b {
            return Some(RecognitionConflict::Direction);
        }
    }
    None
}
