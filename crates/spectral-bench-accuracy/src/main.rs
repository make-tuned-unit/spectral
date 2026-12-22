use anyhow::Result;
use clap::{Parser, Subcommand};
use spectral_bench_accuracy::*;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "spectral-bench-accuracy",
    about = "Accuracy benchmarks for Spectral agent memory (LongMemEval_S)"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the full evaluation
    Run {
        /// Path to the LongMemEval_S dataset JSON
        #[arg(long)]
        dataset: PathBuf,

        /// Working directory for brain instances and checkpoints
        #[arg(long, default_value = "eval-work")]
        work_dir: PathBuf,

        /// Maximum questions to evaluate (default: all)
        #[arg(long)]
        max_questions: Option<usize>,

        /// Categories to include (comma-separated)
        #[arg(long)]
        categories: Option<String>,

        /// Output file for the JSON report
        #[arg(long, default_value = "eval-report.json")]
        output: PathBuf,

        /// Confirm estimated cost (required if > $10)
        #[arg(long)]
        confirm_cost: bool,

        /// Harmony defaults to blind session IDs and speaker-labeled turns.
        #[arg(long, default_value = "per_turn", default_value_if("retrieval_path", "harmony", "per_turn_labeled"),
            value_parser = ["per_turn", "per_session", "per_turn_labeled"])]
        ingest_strategy: String,

        /// Retrieval path: tact, graph, topk_fts, cascade, or harmony.
        /// When explicitly set, overrides per-question shape routing.
        /// When omitted with --use-cascade, shape routing is active.
        #[arg(long)]
        retrieval_path: Option<String>,

        /// Write per-memory signal score records to this JSONL path
        #[arg(long)]
        dump_scores: Option<PathBuf>,

        /// Use cascade retrieval (L1→L2→L3) instead of direct recall
        #[arg(long)]
        use_cascade: bool,

        /// Rendering the actor sees: harness (default), tact-block, or
        /// session-grouped. R11 A/B (r11-render-ab-prereg-2026-08-05.md).
        #[arg(long, default_value = "harness")]
        render: String,

        /// Frozen expansion cache JSON {question_id: expanded_query} (R14).
        /// Replays the expansion-ON configuration deterministically at $0;
        /// a cache miss fails the question rather than silently expanding
        /// live. Generate with the expansion_cache bin. Incompatible with
        /// --no-expand-queries.
        #[arg(long)]
        expansion_cache: Option<PathBuf>,

        /// Actor model name
        #[arg(long, default_value = "claude-sonnet-4-6")]
        actor_model: String,

        /// Judge model name
        #[arg(long, default_value = "claude-sonnet-4-6")]
        judge_model: String,

        /// Base URL for API calls
        #[arg(long, default_value = "https://api.anthropic.com")]
        base_url: String,

        /// Actor/judge API format: "anthropic" (cloud) or "openai" (local
        /// OpenAI-compatible server, e.g. ollama at http://localhost:11434 —
        /// runs the accuracy loop fully on-device, no cloud dependency).
        #[arg(long, default_value = "anthropic")]
        actor_api: String,

        /// Maximum memories to pass to actor
        #[arg(long, default_value = "40")]
        max_results: usize,

        /// Path to descriptions JSON file (from `describe` subcommand).
        /// When provided, descriptions are applied to each question's brain
        /// after ingestion, enriching FTS indexing.
        #[arg(long)]
        descriptions: Option<PathBuf>,

        /// Filter questions by ID: a single ID, a comma-separated list, or
        /// "@path" to a file with one ID per line (targeted Tier-1 replays).
        #[arg(long)]
        question_id: Option<String>,

        /// Disable pre-retrieval query expansion (on by default).
        #[arg(long)]
        no_expand_queries: bool,

        /// Model for query expansion (default: haiku).
        #[arg(long, default_value = "claude-haiku-4-5-20251001")]
        expansion_model: String,

        /// Let generated expansion terms into the query even when the brain's
        /// index cannot match them (the pre-2026-08-31 behaviour). Only for
        /// reproducing archived runs.
        #[arg(long)]
        unconstrained_expansion: bool,
    },

    /// Pretty-print a previously saved JSON report
    Report {
        /// Path to the JSON report file
        #[arg(long)]
        path: PathBuf,
    },

    /// Paired A/B comparison of two saved reports: clean-intersection join,
    /// per-arm accuracy with Wilson 95% CIs, discordant pairs, exact McNemar.
    /// Analysis tool, not a gate — always exits 0.
    Compare {
        /// Report A (baseline) JSON
        a: PathBuf,

        /// Report B (candidate) JSON
        b: PathBuf,
    },

    /// Deep-inspect a single question: ingest, recall, enumerate all memories
    Inspect {
        /// Path to the LongMemEval_S dataset JSON
        #[arg(long)]
        dataset: PathBuf,

        /// Question ID to inspect
        #[arg(long)]
        question_id: String,

        /// Working directory
        #[arg(long, default_value = "eval-work")]
        work_dir: PathBuf,

        /// Output JSON file
        #[arg(long, default_value = "inspect.json")]
        output: PathBuf,

        /// Path to descriptions JSON file (from `describe` subcommand).
        /// When provided, descriptions are applied after ingestion to
        /// enrich FTS indexing before retrieval.
        #[arg(long)]
        descriptions: Option<PathBuf>,

        /// Retrieval path: cascade (default) or local.
        /// cascade matches bench --use-cascade behavior.
        /// local uses legacy recall_local for debugging.
        #[arg(long, default_value = "cascade")]
        retrieval_path: String,
    },

    /// Generate search-indexing descriptions for bench memories via LLM API
    Describe {
        /// Path to the LongMemEval_S dataset JSON
        #[arg(long)]
        dataset: PathBuf,

        /// Output JSON file for descriptions
        #[arg(long, default_value = "bench_descriptions.json")]
        output: PathBuf,

        /// Force regeneration of all descriptions (default: skip existing)
        #[arg(long)]
        regenerate: bool,

        /// Ingestion strategy: per_turn or per_session
        #[arg(long, default_value = "per_turn")]
        ingest_strategy: String,

        /// Model for description generation
        #[arg(long, default_value = "claude-haiku-4-5-20251001")]
        model: String,

        /// Base URL for API calls
        #[arg(long, default_value = "https://api.anthropic.com")]
        base_url: String,

        /// Maximum questions to process (default: all)
        #[arg(long)]
        max_questions: Option<usize>,

        /// Categories to include (comma-separated)
        #[arg(long)]
        categories: Option<String>,

        /// API format: anthropic (default) or openai (for Ollama, vLLM, etc.).
        /// Use openai with --base-url http://localhost:11434 for Ollama.
        #[arg(long, default_value = "anthropic")]
        api_format: String,
    },

    /// Replay actor (and judge) over a saved bench report with a new prompt template.
    /// Holds retrieval constant — only the actor prompt changes.
    ReplayActor {
        /// Path to the saved bench report JSON.
        #[arg(long)]
        report: PathBuf,

        /// Path to the actor prompt template to test.
        #[arg(long)]
        actor_prompt: Option<PathBuf>,

        /// Optional: file with question IDs to replay (one per line).
        #[arg(long)]
        question_ids: Option<PathBuf>,

        /// Output file for the replayed report.
        #[arg(long, default_value = "replay-report.json")]
        output: PathBuf,

        /// Skip actor, re-run only judge over stored predictions.
        #[arg(long)]
        judge_only: bool,

        /// Actor model name.
        #[arg(long, default_value = "claude-sonnet-4-6")]
        actor_model: String,

        /// Judge model name.
        #[arg(long, default_value = "claude-sonnet-4-6")]
        judge_model: String,

        /// Base URL for API calls.
        #[arg(long, default_value = "https://api.anthropic.com")]
        base_url: String,

        /// Actor/judge API format: "anthropic" (cloud) or "openai" (local
        /// OpenAI-compatible server, e.g. ollama at http://127.0.0.1:11434 —
        /// replays run fully on-device, $0).
        #[arg(long, default_value = "anthropic")]
        actor_api: String,
    },

    /// Tier-0 retrieval oracle: retrieval-only metrics over the dataset.
    /// Zero LLM calls. Emits per-question JSONL (answer-key recall, rank,
    /// context tokens, context hash) for paired comparison between configs.
    Oracle {
        /// Path to the LongMemEval_S dataset JSON
        #[arg(long)]
        dataset: PathBuf,

        /// Working directory for brain instances (brains are kept for reuse)
        #[arg(long, default_value = "oracle-work")]
        work_dir: PathBuf,

        /// Output JSONL path for per-question rows
        #[arg(long, default_value = "oracle-rows.jsonl")]
        output: PathBuf,

        /// Config label recorded on every row (e.g. baseline, stemming)
        #[arg(long, default_value = "baseline")]
        label: String,

        /// Maximum questions to evaluate (default: all)
        #[arg(long)]
        max_questions: Option<usize>,

        /// Categories to include (comma-separated)
        #[arg(long)]
        categories: Option<String>,

        /// Filter to a single question by ID
        #[arg(long)]
        question_id: Option<String>,

        /// Harmony defaults to blind session IDs and speaker-labeled turns.
        #[arg(long, default_value = "per_turn", default_value_if("retrieval_path", "harmony", "per_turn_labeled"),
            value_parser = ["per_turn", "per_session", "per_turn_labeled"])]
        ingest_strategy: String,

        /// Explicit retrieval path (tact, graph, topk_fts, cascade, harmony).
        /// Omit for per-question shape routing (published configuration).
        #[arg(long)]
        retrieval_path: Option<String>,

        /// Maximum memories to retrieve (non-cascade paths)
        #[arg(long, default_value = "40")]
        max_results: usize,

        /// Re-ingest brains even if they exist on disk.
        /// Required after any ingest-affecting change (wing rules, stemming).
        #[arg(long)]
        fresh_brains: bool,

        /// Delete brain dirs after the run instead of keeping them for reuse
        #[arg(long)]
        no_keep_brains: bool,

        /// JSON map {question_id: expanded_query} to replay frozen expansion
        #[arg(long)]
        expansion_cache: Option<PathBuf>,
        /// R38: JSON map {memory_key: description} applied after ingest
        /// (with SPECTRAL_BENCH_SPECTROGRAM set, fingerprints are recomputed
        /// over content+description). Requires --fresh-brains.
        #[arg(long)]
        descriptions: Option<PathBuf>,
    },

    /// Backfill R15 evidence-turn recall onto ARCHIVED oracle rows, offline.
    ///
    /// Rescores `retrieved_keys` against the dataset's `has_answer` labels.
    /// No retrieval, no ingest, no LLM — $0. The input file is never
    /// rewritten; pass `--out` to write a sidecar alongside it.
    OracleEvidence {
        /// Path to the LongMemEval_S dataset JSON (the label source)
        #[arg(long)]
        dataset: PathBuf,

        /// Archived oracle rows (JSONL) to rescore
        #[arg(long)]
        rows: PathBuf,

        /// Optional second archived row file to treat as the baseline arm.
        /// Both arms are backfilled, then diffed on the evidence metric —
        /// this is how an archived prereg gets a real evidence delta.
        #[arg(long)]
        baseline: Option<PathBuf>,

        /// Ingestion strategy the archived run used: per_turn or per_session.
        /// Evidence recall is only defined for per_turn.
        #[arg(long, default_value = "per_turn")]
        ingest_strategy: String,

        /// Optional sidecar JSONL to write (never overwrites --rows)
        #[arg(long)]
        out: Option<PathBuf>,
    },

    /// Paired diff of two oracle JSONL files (candidate vs baseline).
    OracleDiff {
        /// Baseline oracle rows (JSONL)
        #[arg(long)]
        baseline: PathBuf,

        /// Candidate oracle rows (JSONL)
        #[arg(long)]
        candidate: PathBuf,
    },

    /// Dry-run: ingest one question, retrieve, but don't call LLMs
    DryRun {
        /// Path to the LongMemEval_S dataset JSON
        #[arg(long)]
        dataset: PathBuf,

        /// Working directory
        #[arg(long, default_value = "eval-work")]
        work_dir: PathBuf,
    },

    /// Pre-flight spot-check: ingest questions and verify wing/hall/spectrogram/fingerprint population.
    /// Reports PASS/FAIL per check. Does not call LLMs.
    Preflight {
        /// Path to the LongMemEval_S dataset JSON
        #[arg(long)]
        dataset: PathBuf,

        /// Working directory
        #[arg(long, default_value = "eval-work")]
        work_dir: PathBuf,

        /// Question ID to check (default: first multi-session question)
        #[arg(long)]
        question_id: Option<String>,

        /// Check ALL questions in the dataset (overrides --question-id)
        #[arg(long)]
        all: bool,
    },
}

#[test]
fn harmony_uses_blind_sessions_by_default() {
    for subcommand in ["run", "oracle"] {
        for (route, expected) in [("harmony", "per_turn_labeled"), ("cascade", "per_turn")] {
            let args = Cli::try_parse_from([
                "bench",
                subcommand,
                "--dataset",
                "sample.json",
                "--retrieval-path",
                route,
            ])
            .unwrap();
            match args.command {
                Command::Run {
                    ingest_strategy, ..
                }
                | Command::Oracle {
                    ingest_strategy, ..
                } => assert_eq!(ingest_strategy, expected),
                _ => unreachable!(),
            }
        }
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Command::Run {
            dataset,
            work_dir,
            max_questions,
            categories,
            output,
            confirm_cost,
            ingest_strategy,
            retrieval_path,
            dump_scores,
            use_cascade,
            actor_model,
            judge_model,
            base_url,
            actor_api,
            max_results,
            descriptions,
            question_id,
            no_expand_queries,
            expansion_model,
            render,
            expansion_cache,
            unconstrained_expansion,
        } => {
            if expansion_cache.is_some() && no_expand_queries {
                anyhow::bail!(
                    "--expansion-cache replays expansion ON; combining it with \
                     --no-expand-queries is contradictory — pick one"
                );
            }
            let ds = spectral_bench_accuracy::dataset::load_dataset(&dataset)?;
            // Pre-flight count must honor --question-id so the estimate (and
            // the --confirm-cost guard) reflects the questions actually run.
            let filtered_len = match &question_id {
                Some(qid) => {
                    let ids = eval::parse_question_id_filter(qid);
                    ds.iter().filter(|q| ids.contains(&q.question_id)).count()
                }
                None => ds.len(),
            };
            let question_count = max_questions.unwrap_or(filtered_len).min(filtered_len);
            let estimated_cost =
                eval::estimate_cost_for_models(question_count, &actor_model, &judge_model);

            eprintln!("Dataset: {} questions", ds.len());
            eprintln!("Evaluating: {question_count} questions");
            eprintln!("Estimated cost: ${estimated_cost:.2}");

            if estimated_cost > 10.0 && !confirm_cost {
                eprintln!("Cost exceeds $10. Pass --confirm-cost to proceed.");
                std::process::exit(1);
            }

            let cats = categories
                .map(|s| {
                    s.split(',')
                        .map(|c| Category::from_question_type(c.trim()))
                        .collect::<Result<Vec<_>>>()
                })
                .transpose()?;

            let strategy = match ingest_strategy.as_str() {
                "per_session" => ingest::IngestStrategy::PerSession,
                "per_turn_labeled" => ingest::IngestStrategy::PerTurnLabeled,
                _ => ingest::IngestStrategy::PerTurn,
            };

            // Parse explicit retrieval path if provided.
            let explicit_path = retrieval_path.as_ref().map(|rp| match rp.as_str() {
                "tact" => retrieval::RetrievalPath::Tact,
                "graph" => retrieval::RetrievalPath::Graph,
                "topk_fts" => retrieval::RetrievalPath::TopkFts,
                "cascade" => retrieval::RetrievalPath::Cascade,
                "harmony" => retrieval::RetrievalPath::Harmony,
                other => {
                    eprintln!(
                        "Unknown retrieval path: {other}. Valid: tact, graph, topk_fts, cascade, harmony"
                    );
                    std::process::exit(1);
                }
            });

            // Precedence for retrieval routing:
            // 1. Explicit --retrieval-path X → all questions use X (shape routing disabled).
            // 2. --use-cascade without explicit path → shape routing active.
            // 3. Neither → default (topk_fts).
            let (ret_path, retrieval_path_override) = match (explicit_path, use_cascade) {
                (Some(path), _) => (path, Some(path)),
                (None, true) => (retrieval::RetrievalPath::Cascade, None),
                (None, false) => (
                    retrieval::RetrievalPath::TopkFts,
                    Some(retrieval::RetrievalPath::TopkFts),
                ),
            };

            let config = EvalConfig {
                dataset_path: dataset,
                work_dir,
                max_questions,
                categories: cats,
                ingest_strategy: strategy,
                retrieval: RetrievalConfig { max_results },
                retrieval_path: ret_path,
                use_cascade,
                dump_scores_path: dump_scores,
                retrieval_path_override,
                question_id,
                render_mode: match render.as_str() {
                    "harness" => eval::RenderMode::Harness,
                    "tact-block" => eval::RenderMode::TactBlock,
                    "session-grouped" => eval::RenderMode::SessionGrouped,
                    other => anyhow::bail!("unknown --render mode: {other}"),
                },
                expansion_cache,
                ..Default::default()
            };

            // Local (OpenAI-compatible) runs use OPENAI_API_KEY if set, else a
            // dummy — ollama and most local servers ignore it. Cloud runs need
            // ANTHROPIC_API_KEY.
            let is_openai = actor_api == "openai";
            let api_key = if is_openai {
                std::env::var("OPENAI_API_KEY").unwrap_or_else(|_| "local".into())
            } else {
                std::env::var("ANTHROPIC_API_KEY")
                    .map_err(|_| anyhow::anyhow!("ANTHROPIC_API_KEY not set"))?
            };
            let (actor, judge): (Box<dyn actor::Actor>, Box<dyn judge::Judge>) = if is_openai {
                eprintln!(
                    "Local OpenAI-compatible actor/judge at {base_url} \
                     (fully on-device — no cloud dependency)"
                );
                (
                    Box::new(actor::OpenAiActor::new(
                        api_key.clone(),
                        actor_model,
                        base_url.clone(),
                    )),
                    Box::new(judge::OpenAiJudge::new(
                        api_key.clone(),
                        judge_model,
                        base_url.clone(),
                    )),
                )
            } else {
                (
                    Box::new(AnthropicActor::new(
                        api_key.clone(),
                        actor_model,
                        base_url.clone(),
                    )),
                    Box::new(AnthropicJudge::new(
                        api_key.clone(),
                        judge_model,
                        base_url.clone(),
                    )),
                )
            };

            let mut eval = AccuracyEval::new(config, actor, judge);
            if let Some(ref desc_path) = descriptions {
                let descs = spectral_bench_accuracy::describe::load_descriptions(desc_path)?;
                eprintln!(
                    "Loaded {} descriptions from {}",
                    descs.len(),
                    desc_path.display()
                );
                eval = eval.with_descriptions(descs);
            }
            if !no_expand_queries {
                eprintln!("Query expansion enabled (model: {expansion_model})");
                eval = eval.with_expansion(spectral_bench_accuracy::expansion::ExpansionConfig {
                    enabled: true,
                    model: expansion_model,
                    base_url,
                    api_key,
                    max_terms: 10,
                    constrain_to_vocabulary: !unconstrained_expansion,
                });
            }
            let report = eval.run()?;

            println!("{}", report.summary());
            report::save_report(&report, &output)?;
            eprintln!("\nReport saved to {}", output.display());
        }

        Command::Report { path } => {
            let report = report::load_report(&path)?;
            println!("{}", report.summary());
        }

        Command::Compare { a, b } => {
            spectral_bench_accuracy::compare::run_compare(&a, &b)?;
        }

        Command::Inspect {
            dataset,
            question_id,
            work_dir,
            output,
            descriptions,
            retrieval_path,
        } => {
            let ds = spectral_bench_accuracy::dataset::load_dataset(&dataset)?;
            let question = ds
                .iter()
                .find(|q| q.question_id == question_id)
                .ok_or_else(|| anyhow::anyhow!("question_id {question_id} not found in dataset"))?;

            let descs = descriptions
                .as_ref()
                .map(|p| {
                    let d = spectral_bench_accuracy::describe::load_descriptions(p)?;
                    eprintln!("Loaded {} descriptions from {}", d.len(), p.display());
                    Ok::<_, anyhow::Error>(d)
                })
                .transpose()?;

            let ret_path = match retrieval_path.as_str() {
                "local" => spectral_bench_accuracy::inspect::InspectRetrievalPath::Local,
                "cascade" => spectral_bench_accuracy::inspect::InspectRetrievalPath::Cascade,
                other => {
                    eprintln!("Unknown retrieval path: {other}. Valid: cascade, local");
                    std::process::exit(1);
                }
            };

            std::fs::create_dir_all(&work_dir)?;
            eprintln!("Inspecting question {question_id} (retrieval: {retrieval_path})...");
            let result = spectral_bench_accuracy::inspect::inspect_question(
                question,
                &work_dir,
                &RetrievalConfig::default(),
                descs.as_ref(),
                ret_path,
            )?;

            let json = serde_json::to_string_pretty(&result)?;
            std::fs::write(&output, &json)?;

            eprintln!(
                "Total memories in haystack: {}",
                result.haystack_memory_count
            );
            eprintln!("Top-20 retrieved: {}", result.retrieved_top_20.len());
            eprintln!("All memories enumerated: {}", result.all_memories.len());
            eprintln!("\nInspect output saved to {}", output.display());
        }

        Command::Describe {
            dataset,
            output,
            regenerate,
            ingest_strategy,
            model,
            base_url,
            max_questions,
            categories,
            api_format,
        } => {
            let ds = spectral_bench_accuracy::dataset::load_dataset(&dataset)?;

            let cats = categories
                .map(|s| {
                    s.split(',')
                        .map(|c| Category::from_question_type(c.trim()))
                        .collect::<Result<Vec<_>>>()
                })
                .transpose()?;

            let mut questions: Vec<&spectral_bench_accuracy::dataset::Question> =
                ds.iter().collect();
            if let Some(ref cat_filter) = cats {
                let cat_strs: std::collections::HashSet<String> =
                    cat_filter.iter().map(|c| c.as_str().to_string()).collect();
                questions.retain(|q| {
                    Category::from_question_type(&q.question_type)
                        .map(|cat| cat_strs.contains(cat.as_str()))
                        .unwrap_or(false)
                });
            }
            if let Some(max) = max_questions {
                questions.truncate(max);
            }

            let strategy = match ingest_strategy.as_str() {
                "per_session" => ingest::IngestStrategy::PerSession,
                _ => ingest::IngestStrategy::PerTurn,
            };

            // Load existing descriptions for idempotence
            let existing = spectral_bench_accuracy::describe::load_descriptions(&output)?;
            eprintln!(
                "Loaded {} existing descriptions from {}",
                existing.len(),
                output.display()
            );

            // Collect all memory keys and content from the dataset
            let mut all_memories: Vec<(String, String)> = Vec::new();
            for question in &questions {
                for (idx, session) in question.haystack_sessions.iter().enumerate() {
                    let session_id = question
                        .haystack_session_ids
                        .get(idx)
                        .map(|s| s.as_str())
                        .unwrap_or("unknown");

                    match strategy {
                        ingest::IngestStrategy::PerTurn
                        | ingest::IngestStrategy::PerTurnLabeled => {
                            for (turn_idx, turn) in session.iter().enumerate() {
                                let key = format!("{session_id}:turn:{turn_idx}:{}", turn.role);
                                all_memories.push((key, turn.content.clone()));
                            }
                        }
                        ingest::IngestStrategy::PerSession => {
                            let content: String = session
                                .iter()
                                .map(|t| format!("{}: {}", t.role, t.content))
                                .collect::<Vec<_>>()
                                .join("\n");
                            let key = format!("{session_id}:session");
                            all_memories.push((key, content));
                        }
                    }
                }
            }

            // Dedup by key (same session may appear in multiple questions)
            let mut seen = std::collections::HashSet::new();
            all_memories.retain(|(key, _)| seen.insert(key.clone()));

            eprintln!(
                "Dataset: {} questions, {} unique memories to describe",
                questions.len(),
                all_memories.len()
            );

            let generator: Box<dyn spectral_bench_accuracy::describe::DescriptionGenerator> =
                match api_format.as_str() {
                    "openai" => Box::new(spectral_bench_accuracy::describe::OpenAIDescriber::new(
                        model, base_url,
                    )),
                    "anthropic" => {
                        let api_key = std::env::var("ANTHROPIC_API_KEY")
                            .map_err(|_| anyhow::anyhow!("ANTHROPIC_API_KEY not set"))?;
                        Box::new(spectral_bench_accuracy::describe::AnthropicDescriber::new(
                            api_key, model, base_url,
                        ))
                    }
                    other => {
                        eprintln!("Unknown API format: {other}. Valid: anthropic, openai");
                        std::process::exit(1);
                    }
                };

            let descriptions =
                spectral_bench_accuracy::describe::generate_descriptions_incremental(
                    &all_memories,
                    &existing,
                    regenerate,
                    generator.as_ref(),
                    Some(&output),
                    100,
                )?;

            eprintln!(
                "\nDescriptions saved to {} ({} total)",
                output.display(),
                descriptions.len()
            );
        }

        Command::ReplayActor {
            report,
            actor_prompt,
            question_ids,
            output,
            judge_only,
            actor_model,
            judge_model,
            base_url,
            actor_api,
        } => {
            let config = spectral_bench_accuracy::replay::ReplayConfig {
                report_path: report,
                actor_prompt,
                question_ids_path: question_ids,
                output_path: output,
                judge_only,
                actor_model,
                judge_model,
                base_url,
                actor_api,
            };
            spectral_bench_accuracy::replay::run_replay(&config)?;
        }

        Command::Oracle {
            dataset,
            work_dir,
            output,
            label,
            max_questions,
            categories,
            question_id,
            ingest_strategy,
            retrieval_path,
            max_results,
            fresh_brains,
            no_keep_brains,
            expansion_cache,
            descriptions,
        } => {
            let cats = categories
                .map(|s| {
                    s.split(',')
                        .map(|c| Category::from_question_type(c.trim()))
                        .collect::<Result<Vec<_>>>()
                })
                .transpose()?;

            let strategy = match ingest_strategy.as_str() {
                "per_session" => ingest::IngestStrategy::PerSession,
                "per_turn_labeled" => ingest::IngestStrategy::PerTurnLabeled,
                _ => ingest::IngestStrategy::PerTurn,
            };

            let path_override = retrieval_path.as_ref().map(|rp| match rp.as_str() {
                "tact" => retrieval::RetrievalPath::Tact,
                "graph" => retrieval::RetrievalPath::Graph,
                "topk_fts" => retrieval::RetrievalPath::TopkFts,
                "cascade" => retrieval::RetrievalPath::Cascade,
                "harmony" => retrieval::RetrievalPath::Harmony,
                other => {
                    eprintln!(
                        "Unknown retrieval path: {other}. Valid: tact, graph, topk_fts, cascade, harmony"
                    );
                    std::process::exit(1);
                }
            });

            let config = spectral_bench_accuracy::oracle::OracleConfig {
                dataset_path: dataset,
                work_dir,
                output: output.clone(),
                max_questions,
                categories: cats,
                question_id,
                ingest_strategy: strategy,
                retrieval: RetrievalConfig { max_results },
                retrieval_path_override: path_override,
                reuse_brains: !fresh_brains,
                keep_brains: !no_keep_brains,
                label,
                expansion_cache,
                descriptions,
            };

            eprintln!("Oracle run (zero LLM calls)...");
            let rows = spectral_bench_accuracy::oracle::run_oracle(&config)?;
            spectral_bench_accuracy::oracle::print_summary(&rows);
            eprintln!("\nRows written to {}", output.display());
        }

        Command::OracleEvidence {
            dataset,
            rows,
            baseline,
            ingest_strategy,
            out,
        } => {
            let strategy = match ingest_strategy.as_str() {
                "per_session" => ingest::IngestStrategy::PerSession,
                _ => ingest::IngestStrategy::PerTurn,
            };
            let questions = spectral_bench_accuracy::dataset::load_dataset(&dataset)?;
            let archived = spectral_bench_accuracy::oracle::load_rows(&rows)?;
            eprintln!(
                "rescoring {} archived rows from {} against has_answer labels in {}",
                archived.len(),
                rows.display(),
                dataset.display()
            );
            let backfilled =
                spectral_bench_accuracy::oracle::backfill_evidence(&questions, &archived, strategy);
            spectral_bench_accuracy::oracle::print_summary(&backfilled);

            if let Some(base_path) = baseline {
                let base_rows = spectral_bench_accuracy::oracle::load_rows(&base_path)?;
                let base_backfilled = spectral_bench_accuracy::oracle::backfill_evidence(
                    &questions, &base_rows, strategy,
                );
                eprintln!(
                    "\nbaseline arm: {} ({} rows)",
                    base_path.display(),
                    base_backfilled.len()
                );
                spectral_bench_accuracy::oracle::print_diff(&base_backfilled, &backfilled);
            }

            if let Some(path) = out {
                if path == rows {
                    anyhow::bail!(
                        "--out must not be --rows: archived evidence is append-only, never rewritten"
                    );
                }
                let mut f = std::io::BufWriter::new(std::fs::File::create(&path)?);
                for row in spectral_bench_accuracy::oracle::evidence_sidecar(&backfilled) {
                    serde_json::to_writer(&mut f, &row)?;
                    std::io::Write::write_all(&mut f, b"\n")?;
                }
                std::io::Write::flush(&mut f)?;
                eprintln!("\nsidecar written to {}", path.display());
            }
        }

        Command::OracleDiff {
            baseline,
            candidate,
        } => {
            let base = spectral_bench_accuracy::oracle::load_rows(&baseline)?;
            let cand = spectral_bench_accuracy::oracle::load_rows(&candidate)?;
            eprintln!("baseline: {} ({} rows)", baseline.display(), base.len());
            eprintln!("candidate: {} ({} rows)", candidate.display(), cand.len());
            spectral_bench_accuracy::oracle::print_summary(&cand);
            spectral_bench_accuracy::oracle::print_diff(&base, &cand);
        }

        Command::DryRun { dataset, work_dir } => {
            let ds = spectral_bench_accuracy::dataset::load_dataset(&dataset)?;
            let question = ds.first().ok_or_else(|| anyhow::anyhow!("empty dataset"))?;

            eprintln!("Dry-run: ingesting question {}", question.question_id);
            let brain_dir = work_dir.join(format!("dryrun_{}", question.question_id));
            let brain =
                ingest::ingest_question(question, &brain_dir, ingest::IngestStrategy::PerTurn)?;

            let memories =
                retrieval::retrieve(&brain, &question.question, &RetrievalConfig::default())?;
            eprintln!(
                "Retrieved {} memories for: {}",
                memories.len(),
                question.question
            );
            for (i, m) in memories.iter().enumerate().take(5) {
                eprintln!("  {}: {}", i + 1, &m[..m.len().min(120)]);
            }
            eprintln!("\nDry-run complete. No LLM calls made.");
            let _ = std::fs::remove_dir_all(&brain_dir);
        }
        Command::Preflight {
            dataset,
            work_dir,
            question_id,
            all,
        } => {
            let ds = spectral_bench_accuracy::dataset::load_dataset(&dataset)?;
            std::fs::create_dir_all(&work_dir)?;

            let questions: Vec<&spectral_bench_accuracy::dataset::Question> = if all {
                ds.iter().collect()
            } else {
                let q = match &question_id {
                    Some(id) => ds
                        .iter()
                        .find(|q| q.question_id == *id)
                        .ok_or_else(|| anyhow::anyhow!("question_id {id} not found"))?,
                    None => ds
                        .iter()
                        .find(|q| {
                            q.question_type == "multi-session" && q.haystack_sessions.len() >= 3
                        })
                        .or_else(|| ds.first())
                        .ok_or_else(|| anyhow::anyhow!("empty dataset"))?,
                };
                vec![q]
            };

            eprintln!(
                "Preflight: checking {} question(s) from dataset ({} total)",
                questions.len(),
                ds.len()
            );

            let mut total_memories: i64 = 0;
            let mut total_null_wings: i64 = 0;
            let mut total_null_halls: i64 = 0;
            let mut total_spectrograms: i64 = 0;
            let mut total_fingerprints: i64 = 0;
            let mut total_null_buckets: i64 = 0;
            let mut total_unknown_buckets: i64 = 0;
            let mut wing_counts: std::collections::HashMap<String, i64> =
                std::collections::HashMap::new();
            let mut hall_counts: std::collections::HashMap<String, i64> =
                std::collections::HashMap::new();
            let mut bucket_counts: std::collections::HashMap<String, i64> =
                std::collections::HashMap::new();
            let mut failed_questions: Vec<String> = Vec::new();

            let pb = indicatif::ProgressBar::new(questions.len() as u64);
            pb.set_style(
                indicatif::ProgressStyle::default_bar()
                    .template("{spinner:.green} [{bar:40.cyan/blue}] {pos}/{len} ({eta})")
                    .unwrap()
                    .progress_chars("#>-"),
            );

            for question in &questions {
                let brain_dir = work_dir.join(format!("preflight_{}", question.question_id));
                let _ = std::fs::remove_dir_all(&brain_dir);

                match ingest::ingest_question(question, &brain_dir, ingest::IngestStrategy::PerTurn)
                {
                    Ok(_brain) => {}
                    Err(e) => {
                        failed_questions
                            .push(format!("{}: ingest error: {e}", question.question_id));
                        pb.inc(1);
                        let _ = std::fs::remove_dir_all(&brain_dir);
                        continue;
                    }
                }

                let db_path = brain_dir.join("memory.db");
                let conn = match rusqlite::Connection::open_with_flags(
                    &db_path,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                ) {
                    Ok(c) => c,
                    Err(e) => {
                        failed_questions
                            .push(format!("{}: db open error: {e}", question.question_id));
                        pb.inc(1);
                        let _ = std::fs::remove_dir_all(&brain_dir);
                        continue;
                    }
                };

                let mem_count: i64 =
                    conn.query_row("SELECT COUNT(*) FROM memories", [], |r| r.get(0))?;
                total_memories += mem_count;

                let nw: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM memories WHERE wing IS NULL",
                    [],
                    |r| r.get(0),
                )?;
                let nh: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM memories WHERE hall IS NULL",
                    [],
                    |r| r.get(0),
                )?;
                total_null_wings += nw;
                total_null_halls += nh;

                let mut stmt = conn
                    .prepare("SELECT COALESCE(wing, 'NULL'), COUNT(*) FROM memories GROUP BY 1")?;
                let rows =
                    stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
                for row in rows {
                    let (wing, count) = row?;
                    *wing_counts.entry(wing).or_insert(0) += count;
                }

                let mut stmt = conn
                    .prepare("SELECT COALESCE(hall, 'NULL'), COUNT(*) FROM memories GROUP BY 1")?;
                let rows =
                    stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
                for row in rows {
                    let (hall, count) = row?;
                    *hall_counts.entry(hall).or_insert(0) += count;
                }

                let has_spec: bool = conn
                    .query_row(
                        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='memory_spectrogram'",
                        [],
                        |r| r.get::<_, i64>(0),
                    )
                    .map(|c| c > 0)?;
                if has_spec {
                    let sc: i64 =
                        conn.query_row("SELECT COUNT(*) FROM memory_spectrogram", [], |r| {
                            r.get(0)
                        })?;
                    total_spectrograms += sc;
                }

                let has_fp: bool = conn
                    .query_row(
                        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='constellation_fingerprints'",
                        [],
                        |r| r.get::<_, i64>(0),
                    )
                    .map(|c| c > 0)?;
                if has_fp {
                    let fp: i64 = conn.query_row(
                        "SELECT COUNT(*) FROM constellation_fingerprints",
                        [],
                        |r| r.get(0),
                    )?;
                    total_fingerprints += fp;

                    let nb: i64 = conn.query_row(
                        "SELECT COUNT(*) FROM constellation_fingerprints WHERE time_delta_bucket IS NULL",
                        [],
                        |r| r.get(0),
                    )?;
                    let ub: i64 = conn.query_row(
                        "SELECT COUNT(*) FROM constellation_fingerprints WHERE time_delta_bucket = 'unknown'",
                        [],
                        |r| r.get(0),
                    )?;
                    total_null_buckets += nb;
                    total_unknown_buckets += ub;

                    let mut stmt = conn.prepare(
                        "SELECT COALESCE(time_delta_bucket, 'NULL'), COUNT(*) FROM constellation_fingerprints GROUP BY 1",
                    )?;
                    let rows =
                        stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
                    for row in rows {
                        let (bucket, count) = row?;
                        *bucket_counts.entry(bucket).or_insert(0) += count;
                    }
                }

                let _ = std::fs::remove_dir_all(&brain_dir);
                pb.inc(1);
            }

            pb.finish_and_clear();

            eprintln!(
                "\n=== PREFLIGHT SPOT-CHECK ({} questions) ===",
                questions.len()
            );
            eprintln!("Total memories: {total_memories}");

            eprintln!("\nWing distribution:");
            let mut wings: Vec<_> = wing_counts.iter().collect();
            wings.sort_by(|a, b| b.1.cmp(a.1));
            for (wing, count) in &wings {
                eprintln!("  {wing}: {count}");
            }

            eprintln!("\nHall distribution:");
            let mut halls: Vec<_> = hall_counts.iter().collect();
            halls.sort_by(|a, b| b.1.cmp(a.1));
            for (hall, count) in &halls {
                eprintln!("  {hall}: {count}");
            }

            eprintln!("\nSpectrograms: {total_spectrograms} / {total_memories}");

            eprintln!("\nFingerprints: {total_fingerprints}");
            if !bucket_counts.is_empty() {
                eprintln!("time_delta_bucket distribution:");
                let mut buckets: Vec<_> = bucket_counts.iter().collect();
                buckets.sort_by(|a, b| b.1.cmp(a.1));
                for (bucket, count) in &buckets {
                    eprintln!("  {bucket}: {count}");
                }
            }

            eprintln!("\n=== PREFLIGHT SUMMARY ===");
            let mut pass = true;

            if total_null_wings > 0 {
                eprintln!("FAIL: {total_null_wings} memories with NULL wing");
                pass = false;
            } else {
                eprintln!("PASS: All {total_memories} memories have wing assigned");
            }

            if total_null_halls > 0 {
                eprintln!("FAIL: {total_null_halls} memories with NULL hall");
                pass = false;
            } else {
                eprintln!("PASS: All {total_memories} memories have hall assigned");
            }

            // Spectrogram coverage: reports actual state. When enable_spectrogram
            // is false (current default), this will correctly show 0/N and WARN
            // rather than FAIL — spectrograms are optional until explicitly enabled.
            if total_spectrograms == total_memories && total_memories > 0 {
                eprintln!(
                    "PASS: All memories have spectrograms ({total_spectrograms}/{total_memories})"
                );
            } else if total_spectrograms == 0 {
                eprintln!(
                    "WARN: No spectrograms computed (0/{total_memories}) — enable_spectrogram is off"
                );
            } else {
                eprintln!(
                    "WARN: Partial spectrogram coverage ({total_spectrograms}/{total_memories})"
                );
            }

            if total_null_buckets > 0 {
                eprintln!("FAIL: {total_null_buckets} fingerprints with NULL time_delta_bucket");
                pass = false;
            }
            if total_unknown_buckets > 0 {
                eprintln!(
                    "FAIL: {total_unknown_buckets} fingerprints with 'unknown' time_delta_bucket"
                );
                pass = false;
            }
            if total_null_buckets == 0 && total_unknown_buckets == 0 && total_fingerprints > 0 {
                eprintln!(
                    "PASS: All {total_fingerprints} fingerprints have valid time_delta_bucket"
                );
            }

            if !failed_questions.is_empty() {
                eprintln!("\nFailed questions ({}):", failed_questions.len());
                for f in &failed_questions {
                    eprintln!("  {f}");
                }
                pass = false;
            }

            if pass {
                eprintln!("\nAll pre-flight checks passed.");
            } else {
                eprintln!("\nPre-flight checks FAILED. Review issues above.");
                std::process::exit(1);
            }
        }
    }

    Ok(())
}
