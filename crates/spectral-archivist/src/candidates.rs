//! Consolidation candidate detection.
//!
//! Finds memory pairs with the same visibility, wing, and hall that have moderate
//! content overlap (Jaccard between `overlap_min` and `overlap_max`),
//! indicating they cover related topics and could be merged.

use rusqlite::Connection;

/// A pair of memories eligible for LLM-mediated consolidation.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ConsolidationCandidate {
    pub wing: String,
    pub hall: String,
    pub key_a: String,
    pub key_b: String,
    pub content_a: String,
    pub content_b: String,
    pub overlap: f64,
}

/// Find consolidation candidates: pairs with overlap in \[overlap_min, overlap_max\].
pub fn find_consolidation_candidates(
    conn: &Connection,
    overlap_min: f64,
    overlap_max: f64,
    skip_prefixes: &[String],
    skip_contains: &[String],
) -> anyhow::Result<Vec<ConsolidationCandidate>> {
    let rows = crate::review::read(conn, false)?;
    let band = crate::review::Band {
        low: overlap_min,
        high: overlap_max,
        prefixes: skip_prefixes,
        contains: skip_contains,
    };
    Ok(crate::review::pairs(&crate::review::wings(&rows), None, Some(band)).1)
}
