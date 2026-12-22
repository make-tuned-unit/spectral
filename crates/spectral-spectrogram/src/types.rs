//! Core types for the cognitive spectrogram.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
pub use spectral_core::cognitive::{ActionType, CognitiveProfile};

/// A cognitive fingerprint of a memory across seven dimensions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpectralFingerprint {
    pub memory_id: String,
    pub entity_density: f64,
    pub action_type: ActionType,
    pub decision_polarity: f64,
    pub causal_depth: f64,
    pub emotional_valence: f64,
    pub temporal_specificity: f64,
    pub novelty: f64,
    /// Top 2-3 dimensions by magnitude.
    pub peak_dimensions: Vec<String>,
    pub created_at: DateTime<Utc>,
}

impl SpectralFingerprint {
    /// Project this persisted spectrogram into a compact [`CognitiveProfile`].
    pub fn to_cognitive_profile(&self) -> CognitiveProfile {
        CognitiveProfile {
            action_type: self.action_type,
            entity_density: self.entity_density as f32,
            decision_polarity: self.decision_polarity as f32,
            causal_depth: self.causal_depth as f32,
            emotional_valence: self.emotional_valence as f32,
            temporal_specificity: self.temporal_specificity as f32,
            change_signal: 0.0,
            preference_signal: 0.0,
            quantity_signal: 0.0,
            assertiveness: 0.85,
            is_question: false,
        }
    }
}
