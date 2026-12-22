//! SpectrogramAnalyzer: computes cognitive fingerprints for memories.

use std::collections::HashMap;

use chrono::Utc;
use spectral_ingest::Memory;

use crate::dimensions;
use crate::types::SpectralFingerprint;

/// Context for analysis, providing the existing corpus for novelty computation.
#[derive(Default)]
pub struct AnalysisContext {
    /// Concatenated content of existing memories in the same wing.
    /// Used for novelty scoring. Empty string if no context available.
    pub wing_corpus: String,
}

/// Configuration for the analyzer.
#[derive(Debug, Clone)]
pub struct AnalyzerConfig {
    /// Number of peak dimensions to include in the fingerprint.
    pub peak_dimension_count: usize,
}

impl Default for AnalyzerConfig {
    fn default() -> Self {
        Self {
            peak_dimension_count: 3,
        }
    }
}

/// Diagnostic introspection from the analysis pipeline (audit-only path).
#[derive(Debug, Clone)]
pub struct AnalysisIntrospection {
    /// Why the action_type was selected (e.g., "matched 'decided' keyword").
    pub action_type_rationale: String,
    /// Entities detected by the entity_density classifier.
    pub entities_detected: Vec<String>,
    /// Per-dimension calculation details.
    pub dimension_calculations: HashMap<String, String>,
    /// Rationale for which dimensions were selected as peaks.
    pub peak_selection_rationale: String,
}

/// Analyzes memories and produces cognitive spectral fingerprints.
pub struct SpectrogramAnalyzer {
    config: AnalyzerConfig,
}

struct Analysis {
    fingerprint: SpectralFingerprint,
    measurements: dimensions::Measurements,
    ranked: [(&'static str, f64); 6],
}

impl SpectrogramAnalyzer {
    pub fn new(config: AnalyzerConfig) -> Self {
        Self { config }
    }

    /// Analyze a memory and produce its spectral fingerprint.
    pub fn analyze(&self, memory: &Memory, context: &AnalysisContext) -> SpectralFingerprint {
        self.measure(memory, context, false).fingerprint
    }

    fn measure(&self, memory: &Memory, context: &AnalysisContext, explain: bool) -> Analysis {
        let m = dimensions::Measurements::measure(&memory.content, &context.wing_corpus, explain);
        let mut fp = SpectralFingerprint {
            memory_id: memory.id.clone(),
            entity_density: m.entity_density,
            action_type: m.action,
            decision_polarity: m.polarity.value(),
            causal_depth: m.causal_depth(),
            emotional_valence: m.emotional_valence(),
            temporal_specificity: m.temporal_specificity(),
            novelty: m.novelty.value(),
            peak_dimensions: Vec::new(),
            created_at: Utc::now(),
        };
        let mut ranked = [
            ("entity_density", fp.entity_density),
            ("decision_polarity", fp.decision_polarity.abs()),
            ("causal_depth", fp.causal_depth),
            ("emotional_valence", fp.emotional_valence.abs()),
            ("temporal_specificity", fp.temporal_specificity),
            ("novelty", fp.novelty),
        ];
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        fp.peak_dimensions = ranked
            .iter()
            .take(self.config.peak_dimension_count)
            .map(|(name, _)| name.to_string())
            .collect();
        Analysis {
            fingerprint: fp,
            measurements: m,
            ranked,
        }
    }

    /// Analyze with full introspection for audit purposes.
    /// Returns the fingerprint plus diagnostic details about every classification decision.
    pub fn analyze_with_introspection(
        &self,
        memory: &Memory,
        context: &AnalysisContext,
    ) -> (SpectralFingerprint, AnalysisIntrospection) {
        let Analysis {
            fingerprint: fp,
            measurements: m,
            ranked,
        } = self.measure(memory, context, true);
        let action_type_rationale = if m.keywords.is_empty() {
            "No action keyword matched. Classified as observation.".to_string()
        } else {
            format!("Matched {}", m.keywords.join(", "))
        };
        let entities_detected = dimensions::entities(&memory.content)
            .map(str::to_owned)
            .collect();
        let polarity = match (fp.action_type, m.polarity.veto) {
            (crate::ActionType::Decision, Some(phrase)) => format!("negated by ‘{phrase}’"),
            (crate::ActionType::Decision, None) => format!(
                "{} affirmative, {} negative",
                m.polarity.positive, m.polarity.negative
            ),
            _ => "only decisions receive polarity".to_owned(),
        };
        let per_sentence = |value: f64, count: usize| {
            format!(
                "{value:.3} ({count} markers in {} sentences, density / (density + 0.5))",
                m.sentences
            )
        };
        let novelty = if m.novelty.eligible == 0 {
            "0.500 (no terms longer than three bytes)".to_owned()
        } else {
            format!(
                "{:.3} ({} new / {} eligible terms in {} corpus bytes)",
                fp.novelty,
                m.novelty.new,
                m.novelty.eligible,
                context.wing_corpus.len()
            )
        };
        let dimension_calculations = HashMap::from([
            (
                "entity_density".into(),
                format!(
                    "{:.3} ({} entities / sqrt({} bytes), capped at 1)",
                    fp.entity_density,
                    m.entity_count,
                    memory.content.len().max(1)
                ),
            ),
            (
                "decision_polarity".into(),
                format!("{:.3} ({polarity})", fp.decision_polarity),
            ),
            (
                "causal_depth".into(),
                per_sentence(fp.causal_depth, m.causal),
            ),
            (
                "emotional_valence".into(),
                format!(
                    "{:.3} ({} positive, {} negative, balance over total)",
                    fp.emotional_valence, m.positive, m.negative
                ),
            ),
            (
                "temporal_specificity".into(),
                per_sentence(fp.temporal_specificity, m.temporal),
            ),
            ("novelty".into(), novelty),
        ]);

        let describe = |dims: &[(&str, f64)]| {
            dims.iter()
                .map(|(name, value)| format!("{name}={value:.3}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let (selected, rejected) = ranked.split_at(fp.peak_dimensions.len());
        let peak_selection_rationale = format!(
            "Selected [{}]. Rejected [{}].",
            describe(selected),
            describe(rejected)
        );

        let introspection = AnalysisIntrospection {
            action_type_rationale,
            entities_detected,
            dimension_calculations,
            peak_selection_rationale,
        };

        (fp, introspection)
    }
}

impl Default for SpectrogramAnalyzer {
    fn default() -> Self {
        Self::new(AnalyzerConfig::default())
    }
}
