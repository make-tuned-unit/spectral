//! SHA-256 constellation fingerprint generation.
//!
//! CRITICAL: The hash algorithm must be byte-identical to production
//! `constellation.py` and `tact_retrieval.py`.
//!
//! Input:  `"{anchor_hall}|{target_hall}|{wing}|{bucket}"` encoded as UTF-8.
//! Output: first 16 hex characters of the SHA-256 digest (lowercase).

use sha2::{Digest, Sha256};

use crate::TimeBucket;

/// Compute a constellation fingerprint hash.
///
/// Byte-identical to `make_fingerprint_hash()` in `constellation.py`.
pub fn make_fingerprint_hash(
    anchor_hall: &str,
    target_hall: &str,
    wing: &str,
    bucket: TimeBucket,
) -> String {
    let raw = format!(
        "{}|{}|{}|{}",
        anchor_hall,
        target_hall,
        wing,
        bucket.as_str()
    );
    let digest = Sha256::digest(raw.as_bytes());
    format!(
        "{:016x}",
        u64::from_be_bytes(
            digest[..8]
                .try_into()
                .expect("SHA-256 always produces >= 8 bytes"),
        )
    )
}

/// Canonical gap bucket label for Shazam-style cross-memory landmark pairs.
pub fn landmark_gap_bucket(turn_gap: usize) -> &'static str {
    match turn_gap {
        0..=2 => "near",
        3..=6 => "mid",
        7..=16 => "wide",
        _ => "cross",
    }
}

/// Shazam-style cross-memory temporal landmark constellation hash over two
/// distinctive content landmarks separated by a temporal/turn gap bucket.
/// Byte-identical to `spectral_tact::make_landmark_constellation_hash`.
pub fn make_landmark_constellation_hash(
    landmark_a: &str,
    landmark_b: &str,
    gap_bucket: &str,
) -> String {
    let (lo, hi) = if landmark_a <= landmark_b {
        (landmark_a, landmark_b)
    } else {
        (landmark_b, landmark_a)
    };
    let raw = format!("lm|{lo}|{hi}|{gap_bucket}");
    let digest = Sha256::digest(raw.as_bytes());
    format!(
        "{:016x}",
        u64::from_be_bytes(
            digest[..8]
                .try_into()
                .expect("SHA-256 always produces >= 8 bytes"),
        )
    )
}

/// All known hall types used to generate query fingerprint hashes.
pub const ALL_HALLS: &[&str] = &["fact", "preference", "discovery", "advice", "event", "none"];

/// All time buckets.
pub const ALL_BUCKETS: &[TimeBucket] = &[
    TimeBucket::SameDay,
    TimeBucket::SameWeek,
    TimeBucket::SameMonth,
    TimeBucket::Older,
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Golden test: this exact input/output is verified against production brain.db.
    #[test]
    fn golden_hash_fact_fact_polaris_media_same_day() {
        let hash = make_fingerprint_hash("fact", "fact", "polaris-media", TimeBucket::SameDay);
        assert_eq!(hash, "9c9cebd7800f89d2");
    }

    #[test]
    fn hash_deterministic() {
        let h1 = make_fingerprint_hash("fact", "discovery", "alice", TimeBucket::SameWeek);
        let h2 = make_fingerprint_hash("fact", "discovery", "alice", TimeBucket::SameWeek);
        assert_eq!(h1, h2);
    }

    #[test]
    fn hash_different_inputs() {
        let h1 = make_fingerprint_hash("fact", "discovery", "alice", TimeBucket::SameWeek);
        let h2 = make_fingerprint_hash("discovery", "fact", "alice", TimeBucket::SameWeek);
        assert_ne!(h1, h2, "order of anchor/target hall matters");
    }

    #[test]
    fn hash_length_always_16() {
        for hall in ALL_HALLS {
            for bucket in ALL_BUCKETS {
                let h = make_fingerprint_hash(hall, hall, "test-wing", *bucket);
                assert_eq!(h.len(), 16, "hash for {hall}/{bucket} has wrong length");
            }
        }
    }

    #[test]
    fn hash_is_lowercase_hex() {
        let h = make_fingerprint_hash("fact", "event", "apollo", TimeBucket::Older);
        assert!(
            h.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "hash must be lowercase hex: {h}"
        );
    }
}
