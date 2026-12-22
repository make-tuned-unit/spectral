//! Structural template normalization for recurring operational observations.
//!
//! Exact-byte episode and situation matching stays the primary, highest-certainty
//! tier. When an alert repeats with a different row count, latency, timestamp,
//! host index or request ID, normalizing variable parameters exposes the shared
//! template while preserving every concrete difference for caller inspection.
//!
//! Reversed decisions and role swaps are kept distinct: words, negations,
//! service prefixes (`prod-` vs `staging-`) and word order stay intact.

use std::sync::OnceLock;

use regex::Regex;

/// Normalized structural template plus the concrete variable values extracted
/// in order of appearance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedObservation {
    pub template: String,
    pub parameters: Vec<String>,
}

/// Concrete difference between an observed step and a historical record that
/// aligned through the same structural template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepVariation {
    /// Zero-based position inside the matched observation window.
    pub step: usize,
    /// Parameter pairs `(observed, prior)` that differed at the same placeholder.
    pub parameter_diffs: Vec<(String, String)>,
}

fn re_timestamp() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"\b\d{4}-\d{2}-\d{2}[tT ]\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:[zZ]|[+-]\d{2}:?\d{2})?\b",
        )
        .expect("valid timestamp regex")
    })
}

fn re_date() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b\d{4}-\d{2}-\d{2}\b").expect("valid date regex"))
}

fn re_uuid() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b")
            .expect("valid uuid regex")
    })
}

fn re_ipv4() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\b(?:\d{1,3}\.){3}\d{1,3}(?::\d{1,5})?\b").expect("valid ipv4 regex")
    })
}

fn is_hex_id(tok: &str) -> bool {
    if let Some(rest) = tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X")) {
        return rest.len() >= 4 && rest.bytes().all(|b| b.is_ascii_hexdigit());
    }
    if tok.len() < 8 || !tok.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let has_digit = tok.bytes().any(|b| b.is_ascii_digit());
    let has_alpha = tok.bytes().any(|b| matches!(b, b'a'..=b'f' | b'A'..=b'F'));
    has_digit && has_alpha
}

fn is_numeric_or_metric(tok: &str) -> bool {
    let trimmed = tok.trim_start_matches(['#', '+', '-', '$', 'v', 'V']);
    if trimmed.is_empty() || !trimmed.as_bytes()[0].is_ascii_digit() {
        return false;
    }
    // Accept digits, separators (`.`, `,`, `:`), and an optional short unit suffix
    // such as `ms`, `s`, `Mi`, `GB`, `MB`, `Ki`, `%`.
    let mut seen_unit = false;
    let mut unit_len = 0usize;
    for b in trimmed.bytes() {
        if b.is_ascii_digit() || matches!(b, b'.' | b',' | b':') {
            if seen_unit {
                return false;
            }
        } else if b.is_ascii_alphabetic() || b == b'%' {
            seen_unit = true;
            unit_len += 1;
            if unit_len > 4 {
                return false;
            }
        } else {
            return false;
        }
    }
    true
}

/// Split a hyphen/underscore-indexed identifier (`prod-3`, `worker_12`, `pod-7f9a1b2c`)
/// into its stable stem and trailing variable index/hash, keeping service names distinct.
fn split_indexed_ident(tok: &str) -> Option<(&str, &str, &str)> {
    let sep_pos = tok.rfind(['-', '_'])?;
    let stem = &tok[..=sep_pos];
    let tail = &tok[sep_pos + 1..];
    if stem.len() < 2 || tail.is_empty() {
        return None;
    }
    if tail.bytes().all(|b| b.is_ascii_digit()) {
        return Some((stem, "<num>", tail));
    }
    if is_hex_id(tail) {
        return Some((stem, "<id>", tail));
    }
    None
}

/// Normalize one observation into a deterministic structural template and list
/// of extracted variable parameters. In a template, a doubled opening
/// angle bracket represents one literal opening bracket in the source.
/// For example, `prod-<<num>` is text and `prod-<num>` carries a value.
pub fn normalize_template(text: &str) -> NormalizedObservation {
    let mut parameters = Vec::new();
    let template = normalize(text, |value| parameters.push(value.to_owned()));
    NormalizedObservation {
        template,
        parameters,
    }
}

/// Index construction and hashing need no copies of concrete values.
pub(super) fn template_only(text: &str) -> String {
    normalize(text, |_| {})
}

fn normalize(text: &str, mut parameter: impl FnMut(&str)) -> String {
    // Keep structured spans separate from user text. A literal control
    // sequence in a log must never be interpreted as a parameter index.
    let mut spans: Vec<(usize, usize, &'static str)> = Vec::new();
    let mut collect = |re: &Regex, tag| {
        for m in re.find_iter(text) {
            spans.push((m.start(), m.end(), tag));
        }
    };
    // These separators and minimum byte lengths are mandatory for each
    // literal. Most operational messages never need a regex search.
    if text.len() >= 10 && text.contains('-') {
        if text.len() >= 19 && text.contains(':') {
            collect(re_timestamp(), "<time>");
        }
        if text.len() >= 36 {
            collect(re_uuid(), "<id>");
        }
        collect(re_date(), "<date>");
    }
    if text.len() >= 7 && text.contains('.') {
        collect(re_ipv4(), "<ip>");
    }
    // Longest match first on overlapping starts (timestamps outrank bare dates).
    spans.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
    let mut cursor = 0usize;
    let mut out = String::with_capacity(text.len());
    for (start, end, tag) in spans {
        if start < cursor {
            continue;
        }
        push_tokens(&text[cursor..start], &mut out, &mut parameter);
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(tag);
        parameter(&text[start..end]);
        cursor = end;
    }
    push_tokens(&text[cursor..], &mut out, &mut parameter);
    out
}

fn push_lowercase(out: &mut String, word: &str) {
    // Reserve a single '<' for placeholders. A literal tag in a guide
    // must not vote with a real value, even inside an indexed name.
    if word.contains('<') {
        out.push_str(&word.to_lowercase().replace('<', "<<"));
    } else if word.is_ascii() {
        let start = out.len();
        out.push_str(word);
        out[start..].make_ascii_lowercase();
    } else {
        out.push_str(&word.to_lowercase());
    }
}

fn push_tokens(text: &str, out: &mut String, parameter: &mut impl FnMut(&str)) {
    for raw in text.split_whitespace() {
        // Preserve leading/trailing punctuation minimally by stripping outer
        // punctuation only for matching while keeping the normalized token clean.
        let core =
            raw.trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')' | '[' | ']' | '"' | '\''));
        let core = core.trim_end_matches(['.', ':', '!', '?']);
        if core.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        if is_hex_id(core) {
            out.push_str("<id>");
            parameter(core);
        } else if is_numeric_or_metric(core) {
            out.push_str("<num>");
            parameter(core);
        } else if let Some((stem, tag, tail)) = split_indexed_ident(core) {
            push_lowercase(out, stem);
            out.push_str(tag);
            parameter(tail);
        } else {
            push_lowercase(out, core);
        }
    }
}

/// Compare two observations that share a normalized template and return every
/// placeholder position whose concrete value differed.
pub fn parameter_diffs(observed: &str, prior: &str) -> Vec<(String, String)> {
    normalize_template(observed).diffs_from(prior)
}

impl NormalizedObservation {
    pub(super) fn diffs_from(&self, prior: &str) -> Vec<(String, String)> {
        let b = normalize_template(prior);
        if self.template != b.template || self.parameters.len() != b.parameters.len() {
            return Vec::new();
        }
        self.parameters
            .iter()
            .zip(b.parameters)
            .filter_map(|(x, y)| (x != &y).then(|| (x.clone(), y)))
            .collect()
    }
}

/// BLAKE3 hex digest of one observation's normalized structural template.
pub fn template_step_hash(text: &str) -> String {
    let template = template_only(text);
    let digest = blake3::hash(template.as_bytes());
    if template.contains('<') {
        blake3::Hash::from(blake3::derive_key(
            "spectral.situation.template-step.v2",
            digest.as_bytes(),
        ))
        .to_hex()
        .to_string()
    } else {
        digest.to_hex().to_string()
    }
}

/// Order-sensitive BLAKE3 digest of an observation window's normalized templates.
pub fn template_situation_hash(observations: &[&str]) -> [u8; 32] {
    template_hashes(observations).0
}

/// The v1 key cannot distinguish literal tags from substituted values.
/// Keep unambiguous keys unchanged. An old ambiguous key may only be
/// used for an explicit unlink or together with independent exact proof.
pub(super) fn template_hashes(observations: &[&str]) -> ([u8; 32], Option<[u8; 32]>) {
    let mut h = blake3::Hasher::new_derive_key("spectral.situation.template-observations.v1");
    let mut old = None;
    let mut tagged = false;
    let append = |state: &mut blake3::Hasher, text: &str| {
        state.update(&(text.len() as u64).to_le_bytes());
        state.update(text.as_bytes());
    };
    for text in observations {
        let template = template_only(text);
        if template.contains('<') {
            tagged = true;
            if template.contains("<<") {
                let v1 = old.get_or_insert_with(|| h.clone());
                append(v1, &template.replace("<<", "<"));
                append(&mut h, &template);
                continue;
            }
        }
        if let Some(v1) = &mut old {
            append(v1, &template);
        }
        append(&mut h, &template);
    }
    let digest = *h.finalize().as_bytes();
    if !tagged {
        return (digest, None);
    }
    let v1 = old.map_or(digest, |h| *h.finalize().as_bytes());
    (
        blake3::derive_key("spectral.situation.template-observations.v2", &digest),
        Some(v1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_control_sequences_cannot_reference_structured_parameters() {
        let obs = normalize_template(
            "row 2 \x1f0\x1f [2026-01-01T11:02:00Z] \x1f999\x1f 10.0.0.1 prod-4",
        );
        assert_eq!(
            obs.template,
            "row <num> \x1f0\x1f <time> \x1f999\x1f <ip> prod-<num>"
        );
        assert_eq!(
            obs.parameters,
            ["2", "2026-01-01T11:02:00Z", "10.0.0.1", "4"]
        );
    }

    #[test]
    fn normalizes_operational_variables_and_keeps_service_stems_distinct() {
        let a = normalize_template(
            "Export of ledger 88213 failed after 4471ms writing 219 rows on prod-3 at 2026-01-01T11:02:00Z",
        );
        let b = normalize_template(
            "Export of ledger 99104 failed after 3102ms writing 844 rows on prod-7 at 2026-02-14T09:15:30Z",
        );
        assert_eq!(a.template, b.template);
        assert_eq!(
            parameter_diffs(
                "Export failed at row 219 on prod-3",
                "Export failed at row 844 on prod-7"
            ),
            vec![("219".into(), "844".into()), ("3".into(), "7".into()),]
        );
        // Different service prefix stays distinct.
        let staging = normalize_template("Export failed at row 219 on staging-3");
        let prod = normalize_template("Export failed at row 219 on prod-3");
        assert_ne!(staging.template, prod.template);
    }

    #[test]
    fn literal_tags_never_alias_a_value_at_any_offset() {
        for (literal, sample) in [
            ("<num>", "18"),
            ("prod-<NUM>", "prod-17"),
            ("<Ip>", "10.0.0.1"),
            ("<date>", "2026-01-01"),
            ("<time>", "2026-01-01T11:02:00Z"),
            ("<id>", "0xdeadbeef"),
            ("<box>-<num>", "<box>-8"),
            ("<<tag>-<num>", "<<tag>-8"),
        ] {
            assert_ne!(template_only(literal), template_only(sample));
            assert_ne!(template_step_hash(literal), template_step_hash(sample));
            let (a, legacy) = template_hashes(&["start", literal, "row 12", literal, "ok"]);
            let (b, prior) = template_hashes(&["start", sample, "row 12", sample, "ok"]);
            assert!(legacy.is_some());
            assert_eq!(legacy, prior);
            assert_ne!(a, b);
            assert_ne!(legacy, Some(a));
            assert_ne!(legacy, Some(b));
        }
        assert_eq!(template_only("prod-<NUM>"), "prod-<<num>");
        assert_ne!(template_only("<<id>"), template_only("<id>"));
        let (plain, old) = template_hashes(&["Start", "Ready"]);
        assert!(old.is_none());
        let mut check =
            blake3::Hasher::new_derive_key("spectral.situation.template-observations.v1");
        for step in ["start", "ready"] {
            check.update(&(step.len() as u64).to_le_bytes());
            check.update(step.as_bytes());
        }
        assert_eq!(&plain, check.finalize().as_bytes());
    }

    #[test]
    fn keeps_polarity_and_word_order_distinct() {
        let approve = normalize_template("We decided to approve the export at row 219");
        let deny = normalize_template("We decided not to approve the export at row 219");
        assert_ne!(approve.template, deny.template);
        let ab = normalize_template("Alice transferred 500 to Bob");
        let ba = normalize_template("Bob transferred 500 to Alice");
        assert_ne!(ab.template, ba.template);
    }
}
