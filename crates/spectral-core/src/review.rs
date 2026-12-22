//! The portion of a visible memory needed for local, read-only review.
//! Eligibility is decided by the reader before a collection is summarized.

use crate::visibility::Visibility;

/// One source, including optional stored spectrogram dimensions. A missing
/// measurement is distinct from a measured zero. No field grants clearance.
#[derive(Debug, Clone)]
pub struct ReviewRecord {
    pub key: String,
    pub content: String,
    pub wing: Option<String>,
    pub hall: Option<String>,
    pub visibility: Visibility,
    pub decision_polarity: Option<f64>,
    pub entity_density: Option<f64>,
    pub temporal_specificity: Option<f64>,
}
