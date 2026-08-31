//! Pre-retrieval query expansion via LLM-generated synonym/domain terms.
//!
//! Generates additional search terms to bridge FTS vocabulary gaps
//! (e.g. "siblings" → "sisters brothers family members").
//!
//! The model proposes terms from **general English**, not from the corpus: it
//! has never seen the brain being searched, so a proposal is a guess about
//! what the index might contain. [`constrain_to_vocabulary`] settles the guess
//! against the index before the terms reach the query, and reports what it
//! dropped — including the case where the model's whole proposal is absent, a
//! query that used to be indistinguishable from a successfully expanded one.

use crate::report::TokenUsage;
use anyhow::Result;
use spectral_graph::brain::Brain;

/// Configuration for query expansion.
#[derive(Debug, Clone)]
pub struct ExpansionConfig {
    /// Whether expansion is enabled.
    pub enabled: bool,
    /// Model to use for term generation (Haiku-class recommended).
    pub model: String,
    /// Base URL for API calls.
    pub base_url: String,
    /// API key.
    pub api_key: String,
    /// Maximum number of expansion terms to generate.
    pub max_terms: usize,
    /// Drop generated terms the brain's index cannot match, before they reach
    /// the query (`true`, the default). Set `false` to reproduce archived runs
    /// measured under the unconstrained expansion.
    pub constrain_to_vocabulary: bool,
}

impl Default for ExpansionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            model: "claude-haiku-4-5-20251001".into(),
            base_url: "https://api.anthropic.com".into(),
            api_key: String::new(),
            max_terms: 10,
            constrain_to_vocabulary: true,
        }
    }
}

/// What the vocabulary constraint did to one expanded query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstrainedExpansion {
    /// The query to retrieve with: the question, plus the surviving terms.
    pub query: String,
    /// Generated terms the index can match.
    pub admitted: Vec<String>,
    /// Generated terms absent from the index — dropped.
    pub rejected: Vec<String>,
    /// True when terms were generated and **none** of them exist in the
    /// index. The brain has no vocabulary for this expansion; the query falls
    /// back to the question alone, and a caller reporting "expanded" here
    /// would be reporting noise.
    pub no_vocabulary: bool,
}

/// Filter an expanded query down to terms the brain's index can actually
/// match, keeping `question` verbatim.
///
/// Works on the string shape `expand_query` produces (`"{question} {terms}"`)
/// and that the R14 frozen cache stores, so the live and replayed paths are
/// constrained identically. The question's own words are never dropped: a
/// user's query is not the expansion's to edit, and dropping from it would
/// change what an empty result means.
pub fn constrain_to_vocabulary(
    question: &str,
    expanded: &str,
    brain: &Brain,
) -> Result<ConstrainedExpansion> {
    let tail = expanded.strip_prefix(question).unwrap_or("").trim();
    let generated: Vec<String> = tail.split_whitespace().map(str::to_string).collect();
    if generated.is_empty() {
        return Ok(ConstrainedExpansion {
            query: question.to_string(),
            admitted: Vec::new(),
            rejected: Vec::new(),
            no_vocabulary: false,
        });
    }

    // `None` = the store cannot answer. Leave the expansion alone rather than
    // reading "don't know" as "not in the vocabulary".
    let Some(admitted) = brain.filter_to_vocabulary(&generated)? else {
        return Ok(ConstrainedExpansion {
            query: expanded.to_string(),
            admitted: generated,
            rejected: Vec::new(),
            no_vocabulary: false,
        });
    };

    let rejected: Vec<String> = generated
        .iter()
        .filter(|t| !admitted.contains(t))
        .cloned()
        .collect();
    let query = if admitted.is_empty() {
        question.to_string()
    } else {
        format!("{question} {}", admitted.join(" "))
    };
    eprintln!(
        "  [expansion] kept {}/{} generated terms [{}]; absent from index [{}]",
        admitted.len(),
        generated.len(),
        admitted.join(", "),
        rejected.join(", "),
    );
    Ok(ConstrainedExpansion {
        no_vocabulary: admitted.is_empty(),
        query,
        admitted,
        rejected,
    })
}

const EXPANSION_PROMPT: &str = "\
Generate {max_terms} single-word or short-phrase search terms that would help find \
the answer to this question in a text database. Focus on:
- Synonyms (e.g. siblings → sisters, brothers)
- Domain terms (e.g. bike expenses → helmet, tune-up, chain)
- Entity/ingredient names that might appear in relevant text
- Related concepts the user might have discussed

Question: {question}

Output ONLY the terms, one per line, no numbering, no explanation.";

/// Generate expansion terms for a question via LLM.
pub fn expand_query(
    question: &str,
    config: &ExpansionConfig,
) -> Result<(String, Option<TokenUsage>)> {
    if !config.enabled {
        return Ok((question.to_string(), None));
    }

    let prompt = EXPANSION_PROMPT
        .replace("{max_terms}", &config.max_terms.to_string())
        .replace("{question}", question);

    let client = reqwest::blocking::Client::new();
    let body = serde_json::json!({
        "model": config.model,
        "max_tokens": 200,
        "messages": [{"role": "user", "content": prompt}]
    });

    let resp = client
        .post(format!("{}/v1/messages", config.base_url))
        .header("x-api-key", &config.api_key)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .json(&body)
        .send()?;

    let status = resp.status();
    if !status.is_success() {
        let body_text = resp.text().unwrap_or_default();
        return Err(anyhow::anyhow!(
            "Expansion API returned {}: {}",
            status,
            body_text.chars().take(300).collect::<String>()
        ));
    }

    let json: serde_json::Value = resp.json()?;

    let usage = json.get("usage").map(|u| TokenUsage {
        input_tokens: u.get("input_tokens").and_then(|v| v.as_u64()),
        output_tokens: u.get("output_tokens").and_then(|v| v.as_u64()),
    });

    let terms_text = crate::actor::extract_text(&json).unwrap_or_default();

    // Combine original question with expansion terms
    let terms: Vec<&str> = terms_text
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .take(config.max_terms)
        .collect();

    if terms.is_empty() {
        return Ok((question.to_string(), usage));
    }

    eprintln!("  [expansion] +{} terms: {}", terms.len(), terms.join(", "));
    Ok((format!("{} {}", question, terms.join(" ")), usage))
}

#[cfg(test)]
mod tests {
    use super::*;

    use spectral_core::visibility::Visibility;
    use spectral_graph::brain::BrainConfig;

    /// A brain holding one sentence, to probe generated terms against.
    fn brain_with(content: &str) -> (tempfile::TempDir, Brain) {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path().join("brain");
        std::fs::create_dir_all(&dir).unwrap();
        let ontology = tmp.path().join("ontology.toml");
        std::fs::write(&ontology, "version = 1\n").unwrap();
        let brain = Brain::open(BrainConfig {
            data_dir: dir,
            ontology_path: ontology,
            ..Default::default()
        })
        .unwrap();
        brain.remember("m1", content, Visibility::Private).unwrap();
        (tmp, brain)
    }

    #[test]
    fn generated_terms_absent_from_the_index_never_reach_the_query() {
        let (_tmp, brain) = brain_with("Alice rode her bicycle to the tune-up shop");
        let c = constrain_to_vocabulary(
            "How much on bike expenses?",
            "How much on bike expenses? bicycle helmet chain tune-up",
            &brain,
        )
        .unwrap();
        assert_eq!(
            c.admitted,
            vec!["bicycle".to_string(), "tune-up".to_string()]
        );
        assert_eq!(c.rejected, vec!["helmet".to_string(), "chain".to_string()]);
        assert_eq!(c.query, "How much on bike expenses? bicycle tune-up");
        assert!(!c.no_vocabulary);
    }

    #[test]
    fn an_entirely_absent_expansion_reports_no_vocabulary_and_keeps_the_question() {
        let (_tmp, brain) = brain_with("Alice rode her bicycle to the shop");
        let c = constrain_to_vocabulary(
            "How much on bike expenses?",
            "How much on bike expenses? helmet chain derailleur",
            &brain,
        )
        .unwrap();
        assert!(c.no_vocabulary, "nothing generated exists in this brain");
        assert!(c.admitted.is_empty());
        assert_eq!(c.query, "How much on bike expenses?");
    }

    #[test]
    fn a_question_that_was_never_expanded_is_returned_untouched() {
        let (_tmp, brain) = brain_with("Alice rode her bicycle to the shop");
        let q = "How much on bike expenses?";
        let c = constrain_to_vocabulary(q, q, &brain).unwrap();
        assert_eq!(c.query, q);
        assert!(
            !c.no_vocabulary,
            "no terms proposed is not a vocabulary miss"
        );
    }

    #[test]
    fn disabled_expansion_returns_original() {
        let config = ExpansionConfig::default();
        let (result, usage) = expand_query("How many siblings?", &config).unwrap();
        assert_eq!(result, "How many siblings?");
        assert!(usage.is_none());
    }
}
