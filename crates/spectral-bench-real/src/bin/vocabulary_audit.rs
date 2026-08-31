//! What can this brain's index actually match? — the vocabulary a query
//! expansion is allowed to draw on, and how much of a curated alias table is
//! dead against it.
//!
//! An alias table is written against a *guess* at the corpus. The terms that
//! miss are invisible at query time: they admit no row and score nothing, so
//! a table that is 60% dead looks exactly like one that is 0% dead. This is
//! the tool that tells the difference, before the table ships.
//!
//! Run:
//!   `cargo run -p spectral-bench-real --bin vocabulary_audit -- \
//!        --brain <brain-dir> [--aliases aliases.json] [--top 40]`
//!
//! Deterministic, $0, no LLM. Needs a writable brain dir (the vocabulary dump
//! creates a TEMP fts5vocab view).

use spectral_graph::brain::{Brain, BrainConfig};
use std::collections::BTreeMap;
use std::path::PathBuf;

struct Args {
    brain: PathBuf,
    aliases: Option<PathBuf>,
    top: usize,
}

fn parse_args() -> anyhow::Result<Args> {
    let argv: Vec<String> = std::env::args().collect();
    let get = |name: &str| -> Option<String> {
        argv.iter()
            .position(|a| a == name)
            .and_then(|i| argv.get(i + 1))
            .cloned()
    };
    let brain = get("--brain").ok_or_else(|| {
        anyhow::anyhow!("--brain <dir> is required (the directory holding memory.db)")
    })?;
    Ok(Args {
        brain: PathBuf::from(brain),
        aliases: get("--aliases").map(PathBuf::from),
        top: get("--top").and_then(|s| s.parse().ok()).unwrap_or(40usize),
    })
}

fn open(dir: &std::path::Path) -> anyhow::Result<Brain> {
    let ontology = dir.join("ontology.toml");
    if !ontology.exists() {
        std::fs::write(&ontology, "version = 1\n")?;
    }
    Ok(Brain::open(BrainConfig {
        data_dir: dir.to_path_buf(),
        ontology_path: ontology,
        ..Default::default()
    })?)
}

fn main() -> anyhow::Result<()> {
    let args = parse_args()?;
    let brain = open(&args.brain)?;

    let vocab = brain.index_vocabulary(args.top)?;
    println!("== index vocabulary (top {}, by documents) ==", args.top);
    for v in &vocab {
        println!(
            "  {:<24} {:>6} docs  {:>7} occurrences",
            v.term, v.documents, v.occurrences
        );
    }

    let Some(alias_path) = args.aliases else {
        return Ok(());
    };
    let table: BTreeMap<String, Vec<String>> =
        serde_json::from_str(&std::fs::read_to_string(&alias_path)?)?;

    // Every expansion the table can produce, deduplicated, probed against the
    // index exactly as the query path would match it.
    let mut candidates: Vec<String> = Vec::new();
    for expansions in table.values() {
        for exp in expansions {
            for t in exp.split(|c: char| !c.is_alphanumeric()) {
                if t.len() > 1 && !candidates.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                    candidates.push(t.to_string());
                }
            }
        }
    }
    let admitted = brain
        .filter_to_vocabulary(&candidates)?
        .ok_or_else(|| anyhow::anyhow!("this store exposes no vocabulary view"))?;
    let dead: Vec<&String> = candidates
        .iter()
        .filter(|c| !admitted.contains(c))
        .collect();

    println!("\n== alias table {} vs this index ==", alias_path.display());
    println!(
        "  {} keys, {} distinct expansion terms",
        table.len(),
        candidates.len()
    );
    println!(
        "  {} live ({:.1}%), {} dead ({:.1}%)",
        admitted.len(),
        100.0 * admitted.len() as f64 / candidates.len().max(1) as f64,
        dead.len(),
        100.0 * dead.len() as f64 / candidates.len().max(1) as f64,
    );
    if !dead.is_empty() {
        println!("  dead terms (never appended to a query against this brain):");
        for chunk in dead.chunks(8) {
            println!(
                "    {}",
                chunk
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }

    // Keys whose EVERY expansion is dead: hitting one of these is the
    // `NoVocabulary` case — the query expands to nothing at all.
    let mut fully_dead: Vec<&String> = Vec::new();
    for (key, expansions) in &table {
        let terms: Vec<String> = expansions
            .iter()
            .flat_map(|e| e.split(|c: char| !c.is_alphanumeric()))
            .filter(|t| t.len() > 1)
            .map(str::to_string)
            .collect();
        if !terms.is_empty() && terms.iter().all(|t| !admitted.contains(t)) {
            fully_dead.push(key);
        }
    }
    println!(
        "  {} of {} keys expand to NOTHING this index holds (the NoVocabulary case)",
        fully_dead.len(),
        table.len()
    );
    for chunk in fully_dead.chunks(8) {
        println!(
            "    {}",
            chunk
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(())
}
