//! Asymmetric cognitive resonance for Spectrography v2.
//!
//! Core cognitive profile and query-target primitives live in
//! `spectral_core::cognitive` so `ConversationIndex` slots can precompute and
//! hold [`CognitiveProfile`] directly in memory with zero per-query text fetches.

pub use spectral_core::cognitive::{CognitiveProfile, QuerySpectralTarget, SpectralAlignment};

use crate::types::SpectralFingerprint;

/// Convert a legacy persisted [`SpectralFingerprint`] into a compact
/// [`CognitiveProfile`].
pub fn profile_from_fingerprint(fp: &SpectralFingerprint) -> CognitiveProfile {
    fp.to_cognitive_profile()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asymmetric_target_matches_answer_not_echo_question() {
        let q = "Why did we decide not to use Postgres for billing?";
        let target = QuerySpectralTarget::from_query(q);
        assert!(target.active);
        assert!(target.causal > 0.5);
        assert!(target.want_decision > 0.5);

        let answer = CognitiveProfile::from_text(
            "Ana: We decided against Postgres for billing because connection pooling starved workers.",
        );
        let chatter = CognitiveProfile::from_text("Ben: Postgres 16 came out recently.");
        let echo_q = CognitiveProfile::from_text("Ben: Why did we decide about Postgres?");

        let s_ans = target.resonance_score(&answer);
        let s_chat = target.resonance_score(&chatter);
        let s_echo = target.resonance_score(&echo_q);

        assert!(
            s_ans > s_chat + 0.3,
            "answer ({s_ans}) should strongly beat generic chatter ({s_chat})"
        );
        assert!(
            s_ans > s_echo + 0.3,
            "declarative answer ({s_ans}) should beat echoing question ({s_echo})"
        );
    }

    #[test]
    fn temporal_target_lifts_dated_answer_over_vague_mention() {
        let target = QuerySpectralTarget::from_query("When did Caroline visit the support group?");
        assert!(target.active && target.temporal > 0.5);

        let dated = CognitiveProfile::from_text(
            "Caroline: I went to the LGBTQ support group yesterday on May 7, 2023.",
        );
        let vague = CognitiveProfile::from_text(
            "Caroline: The support group has been really welcoming.",
        );
        assert!(target.resonance_score(&dated) > target.resonance_score(&vague) + 0.3);
    }

    #[test]
    fn neutral_query_abstains_cleanly() {
        let target = QuerySpectralTarget::from_query("ferry harbor");
        assert!(!target.active);
        let prof = CognitiveProfile::from_text("The ferry leaves the harbor at nine.");
        assert_eq!(target.resonance_score(&prof), 0.0);
    }
}
