//! Duplicate detection via Jaccard similarity on word sets.

use rusqlite::Connection;
#[cfg(test)]
use std::collections::HashSet;

/// A pair of memories with high content overlap within the same wing.
#[derive(Debug, Clone, serde::Serialize)]
pub struct DuplicatePair {
    pub key_a: String,
    pub key_b: String,
    pub overlap: f64,
    pub wing: String,
}

/// Exhaustive reference used by the original boundary tests.
#[cfg(test)]
fn jaccard(text_a: &str, text_b: &str) -> f64 {
    let words_a: HashSet<&str> = text_a.split_whitespace().collect();
    let words_b: HashSet<&str> = text_b.split_whitespace().collect();
    if words_a.is_empty() || words_b.is_empty() {
        return 0.0;
    }
    let intersection = words_a.intersection(&words_b).count();
    let union = words_a.union(&words_b).count();
    intersection as f64 / union as f64
}

/// Find memory pairs with content overlap above `threshold` within each wing.
pub fn find_duplicates(conn: &Connection, threshold: f64) -> anyhow::Result<Vec<DuplicatePair>> {
    let rows = crate::review::read(conn, false)?;
    Ok(crate::review::pairs(&crate::review::wings(&rows), Some(threshold), None).0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jaccard_identical() {
        assert!((jaccard("hello world", "hello world") - 1.0).abs() < 0.001);
    }

    #[test]
    fn jaccard_disjoint() {
        assert!((jaccard("hello world", "foo bar")).abs() < 0.001);
    }

    #[test]
    fn jaccard_partial() {
        // {hello, world} ∩ {hello, there} = {hello}, union = {hello, world, there}
        assert!((jaccard("hello world", "hello there") - 1.0 / 3.0).abs() < 0.001);
    }

    #[test]
    fn jaccard_empty() {
        assert!((jaccard("", "hello")).abs() < 0.001);
    }
}
