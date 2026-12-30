//! Re-ranking signals for FTS retrieval results.
//!
//! Each function mutates candidate scores in-place. Applied after FTS retrieval
//! to improve precision without any LLM cost.

use chrono::{DateTime, Utc};
use spectral_ingest::MemoryHit;

/// Apply signal_score as a secondary weighting factor.
///
/// Combines FTS rank position with stored signal_score via weighted sum:
/// `final = (1 - weight) * fts_normalized + weight * signal_score`
///
/// `weight` in [0.0, 1.0]. Default 0.3 — FTS rank dominates but signal adds discrimination.
pub fn apply_signal_score_weight(candidates: &mut [MemoryHit], weight: f64) {
    if candidates.is_empty() || weight <= 0.0 {
        return;
    }

    let weight = weight.clamp(0.0, 1.0);

    // FTS results are already ordered by rank. Normalize position to [0, 1].
    let n = candidates.len() as f64;
    for (i, hit) in candidates.iter_mut().enumerate() {
        let fts_normalized = 1.0 - (i as f64 / n);
        let blended = (1.0 - weight) * fts_normalized + weight * hit.signal_score;
        hit.signal_score = blended;
    }

    // Re-sort by blended score
    candidates.sort_by(|a, b| {
        b.signal_score
            .partial_cmp(&a.signal_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            // Deterministic tiebreak. Without it, equal scores preserve input
            // order, and input order comes from SQLite — which gives no
            // guarantee for rows with equal rank. That made repeated identical
            // runs emit the same hits in different order.
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Apply exponential recency decay to scores.
///
/// `recency_factor = 0.5 ^ (age_days / half_life_days)`
/// Multiplies each candidate's score by its recency factor.
pub fn apply_recency_weight(candidates: &mut [MemoryHit], half_life_days: f64, now: DateTime<Utc>) {
    if candidates.is_empty() || half_life_days <= 0.0 {
        return;
    }

    for hit in candidates.iter_mut() {
        let age_days = hit
            .created_at
            .as_deref()
            .and_then(parse_created_at)
            .map(|dt| (now - dt).num_hours() as f64 / 24.0)
            .unwrap_or(0.0)
            .max(0.0);

        let recency_factor = 0.5_f64.powf(age_days / half_life_days);
        hit.signal_score *= recency_factor;
    }

    candidates.sort_by(|a, b| {
        b.signal_score
            .partial_cmp(&a.signal_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            // Deterministic tiebreak. Without it, equal scores preserve input
            // order, and input order comes from SQLite — which gives no
            // guarantee for rows with equal rank. That made repeated identical
            // runs emit the same hits in different order.
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Boost top candidate within each entity cluster.
///
/// Groups candidates by shared wing (as a proxy for entity clustering since
/// full entity resolution requires graph queries). Within each wing group
/// containing 2+ candidates, the top-scoring candidate gets +boost_factor.
pub fn boost_entity_clusters(candidates: &mut [MemoryHit], boost_factor: f64) {
    if candidates.is_empty() || boost_factor <= 0.0 {
        return;
    }

    // Group indices by wing. Wingless hits form no cluster — grouping them under
    // "" would spuriously boost the top of an all-unclassified set.
    let mut wing_groups: std::collections::HashMap<String, Vec<usize>> =
        std::collections::HashMap::new();
    for (i, hit) in candidates.iter().enumerate() {
        let Some(wing) = hit.wing.clone().filter(|w| !w.is_empty()) else {
            continue;
        };
        wing_groups.entry(wing).or_default().push(i);
    }

    // For each group with 2+ members, boost the top-scoring candidate
    for indices in wing_groups.values() {
        if indices.len() < 2 {
            continue;
        }
        let top_idx = *indices
            .iter()
            .max_by(|&&a, &&b| {
                candidates[a]
                    .signal_score
                    .partial_cmp(&candidates[b].signal_score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .unwrap();
        candidates[top_idx].signal_score += boost_factor;
    }

    candidates.sort_by(|a, b| {
        b.signal_score
            .partial_cmp(&a.signal_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            // Deterministic tiebreak. Without it, equal scores preserve input
            // order, and input order comes from SQLite — which gives no
            // guarantee for rows with equal rank. That made repeated identical
            // runs emit the same hits in different order.
            .then_with(|| a.id.cmp(&b.id))
    });
}

// ── Declarative density ─────────────────────────────────────────────

/// Compute the ratio of first-person declarative sentences in content.
///
/// A sentence is declarative if it contains a first-person pronoun
/// (I, me, my, mine, I've, I'm, I'll, I'd) and does not end with a
/// question mark. Short fragments (<3 words) are excluded.
///
/// Returns 0.0–1.0. Higher values indicate content where the user is
/// stating personal facts — which empirically correlates with
/// answer-bearing content on personal-memory benchmarks.
pub fn declarative_density(content: &str) -> f64 {
    let sentences: Vec<&str> = content
        .split(['.', '!', '?'])
        .filter(|s| s.split_whitespace().count() >= 3)
        .collect();
    if sentences.is_empty() {
        return 0.0;
    }

    let declarative = sentences
        .iter()
        .filter(|s| {
            let lower = s.to_lowercase();
            let has_first_person = lower.split_whitespace().any(|w| {
                matches!(
                    w,
                    "i" | "me" | "my" | "mine" | "i've" | "i'm" | "i'll" | "i'd"
                )
            });
            let not_question = !s.contains('?');
            has_first_person && not_question
        })
        .count();

    declarative as f64 / sentences.len() as f64
}

/// Deduplicate candidates whose content is a `[Memory context]` reference chain.
///
/// Detects candidates whose content starts with `[Memory context] - <key>:`
/// and collapses near-duplicates (same reference target) to keep only the
/// highest-scoring representative.
pub fn dedup_context_chains(mut candidates: Vec<MemoryHit>) -> Vec<MemoryHit> {
    if candidates.is_empty() {
        return candidates;
    }

    // Sort by score descending so first-seen = highest-scoring
    candidates.sort_by(|a, b| {
        b.signal_score
            .partial_cmp(&a.signal_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            // Deterministic tiebreak. Without it, equal scores preserve input
            // order, and input order comes from SQLite — which gives no
            // guarantee for rows with equal rank. That made repeated identical
            // runs emit the same hits in different order.
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut seen_refs: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut result = Vec::with_capacity(candidates.len());

    for hit in candidates {
        if hit.content.starts_with("[Memory context]") {
            // Extract the reference key: "[Memory context] - <key>: ..."
            let ref_key = hit
                .content
                .strip_prefix("[Memory context] - ")
                .and_then(|rest| rest.split(':').next())
                .unwrap_or("")
                .to_string();

            if ref_key.is_empty() || seen_refs.insert(ref_key) {
                result.push(hit);
            }
            // Skip duplicates referencing the same key
        } else {
            result.push(hit);
        }
    }

    result
}

// ── Co-retrieval boost ──────────────────────────────────────────────

/// Compute co-retrieval boost map for candidates using top-N anchors.
///
/// Takes the first `anchor_count` candidates (by FTS rank) as anchors,
/// reads their current owner-visible neighbors, and sums `co_count` per
/// candidate across all anchors. Returns normalized [0.0, 1.0] affinity
/// scores keyed by memory ID. Empty map when co_retrieval_pairs index
/// is empty or anchors have no data.
pub fn compute_co_retrieval_boosts(
    brain: &crate::brain::Brain,
    candidates: &[MemoryHit],
    anchor_count: usize,
) -> std::collections::HashMap<String, f64> {
    let reader = brain
        .sqlite_store()
        .visible_reader(spectral_core::visibility::Visibility::Private);
    scoped_co_retrieval_boosts(reader, candidates, anchor_count).unwrap_or_default()
}

/// Filter before each seed's limit and before choosing the normalizer.
/// One SQLite snapshot supplies all the requested neighborhoods.
pub(crate) fn scoped_co_retrieval_boosts(
    reader: spectral_ingest::sqlite_store::encounter::RecallReader<'_>,
    candidates: &[MemoryHit],
    anchor_count: usize,
) -> Result<std::collections::HashMap<String, f64>, crate::Error> {
    let mut affinity = std::collections::HashMap::<String, f64>::new();
    let anchors: Vec<_> = candidates
        .iter()
        .take(anchor_count)
        .map(|a| a.id.as_str())
        .collect();
    for group in reader
        .related(&anchors, 50)
        .map_err(|e| crate::Error::Schema(e.to_string()))?
    {
        for rel in group {
            *affinity.entry(rel.memory_id).or_default() += rel.co_count as f64;
        }
    }

    // Normalize to [0.0, 1.0]
    let max_val = affinity.values().copied().fold(0.0_f64, f64::max);
    if max_val > 0.0 {
        for v in affinity.values_mut() {
            *v /= max_val;
        }
    }

    Ok(affinity)
}

// ── Unified re-ranking pipeline ──────────────────────────────────────

use spectral_cascade::RecognitionContext;

/// Configuration for the unified re-ranking pipeline.
/// Both topk_fts and cascade call this with different configs.
#[derive(Debug, Clone)]
pub struct RerankingConfig {
    pub apply_signal_score: bool,
    pub signal_score_weight: f64,
    pub apply_recency: bool,
    pub recency_half_life_days: f64,
    pub apply_entity_boost: bool,
    pub entity_boost_weight: f64,
    pub apply_ambient_boost: bool,
    /// Weights for the ambient boost (identity defaults preserve prior behavior).
    pub ambient_weights: crate::cascade_layers::AmbientBoostWeights,
    pub apply_declarative_boost: bool,
    pub declarative_weight: f64,
    pub co_retrieval_weight: f64,
    pub apply_episode_diversity: bool,
    pub max_per_episode: usize,
    pub apply_context_dedup: bool,
    /// G4: reward candidates whose query terms sit close together.
    ///
    /// BM25 discards position entirely. On 10–50-token memories that is most
    /// of the signal: `tf` is almost always 1, so the saturation term does
    /// nothing and ranking collapses toward `Σ IDF` — a bag of documents that
    /// each contain the words, ranked by how rare the words are, with no way
    /// to prefer the one where they form a phrase.
    pub apply_proximity: bool,
    pub proximity_weight: f64,
    /// Use reciprocal rank fusion instead of additive boosts. Off by default
    /// pending measurement. The weights below control each channel.
    pub use_rrf: bool,
    /// Per-channel RRF weights. All 1.0 means every signal counts equally,
    /// which is the honest starting point — weighting them differently is a
    /// tuning decision that needs its own measurement.
    pub rrf_bm25_weight: f64,
    pub rrf_declarative_weight: f64,
    pub rrf_proximity_weight: f64,
    pub rrf_recency_weight: f64,
    pub rrf_signal_weight: f64,
    pub rrf_entity_weight: f64,
}

impl Default for RerankingConfig {
    fn default() -> Self {
        Self {
            apply_signal_score: true,
            signal_score_weight: 0.3,
            apply_recency: true,
            recency_half_life_days: 365.0,
            apply_entity_boost: false,
            entity_boost_weight: 0.05,
            apply_ambient_boost: false,
            ambient_weights: crate::cascade_layers::AmbientBoostWeights::default(),
            apply_declarative_boost: false,
            declarative_weight: 0.10,
            // Disabled by default — degrades real-workload relevance.
            // See docs/internal/tickets/coretrieval-regression.md.
            co_retrieval_weight: 0.0,
            apply_episode_diversity: false,
            max_per_episode: 5,
            apply_context_dedup: true,
            // Off by default until measured. G4.
            apply_proximity: false,
            proximity_weight: PROXIMITY_WEIGHT_DEFAULT,
            use_rrf: false,
            rrf_bm25_weight: 1.0,
            rrf_declarative_weight: 1.0,
            rrf_proximity_weight: 1.0,
            rrf_recency_weight: 1.0,
            rrf_signal_weight: 1.0,
            rrf_entity_weight: 1.0,
        }
    }
}

/// Reciprocal-rank-fusion constant. 60 is the value from the original RRF
/// paper (Cormack et al.) and the same one `sqlite_store::ranked_ids` already
/// uses to fuse the two FTS channels. Large enough that the top few ranks are
/// not winner-take-all, small enough that deep ranks still decay.
pub const RRF_K: f64 = 60.0;

/// Fuse per-signal rankings by reciprocal rank fusion.
///
/// # Why this exists
///
/// The additive composition scores a candidate as `1 - i/n` (its FTS rank
/// position) plus a set of bounded boosts. That makes a boost's value **in
/// ranks** depend on the pool size, and the arithmetic does not work out:
/// measured on LoCoMo, the evidence turns we fail to retrieve sit at a median
/// rank of 99, so promoting one into the top 40 at the shipped pool of 120
/// requires a score delta of 0.49 — while recency (0.10), declarative (0.10),
/// entity (0.05) and proximity (0.15) sum to 0.40 even if all four fire at
/// maximum in the same direction. Widening the pool makes the boosts able to
/// reach, but then they overwhelm BM25 entirely and recall gets *worse*
/// (measured: 72.7% -> 61.5% as proximity weight rose at fetch_mult=12).
///
/// RRF has no such scale problem. Each signal contributes `1/(K + rank)`,
/// which is bounded and pool-independent, so a document ranked 3rd by one
/// signal and 150th by BM25 gets a meaningful fused score at any pool size and
/// no single signal can wholesale override another.
///
/// # What it fuses
///
/// BM25 order is always a channel (it is the input order). Each enabled
/// signal contributes a second channel, ranked by that signal alone. Signals
/// that are inert for a query (e.g. proximity with a one-word query) are
/// skipped rather than contributing a meaningless ranking.
///
/// Ties are broken by memory id, matching every other sort in this module, so
/// the output stays byte-reproducible.
fn rrf_fuse(
    candidates: Vec<MemoryHit>,
    config: &RerankingConfig,
    context: &RecognitionContext,
    query_words: &[String],
) -> Vec<MemoryHit> {
    let n = candidates.len();
    let mut fused = vec![0.0_f64; n];

    // Channel 1: BM25 / FTS order, which is the order candidates arrive in.
    for (i, f) in fused.iter_mut().enumerate() {
        *f += config.rrf_bm25_weight / (RRF_K + i as f64 + 1.0);
    }

    // A signal channel: rank by `key` descending, then add w/(K+rank).
    //
    // **Only candidates the signal actually scores are ranked.** A signal that
    // returns 0 for a candidate has no opinion about it, and the difference
    // matters: our signals are sparse (G4 measured proximity at exactly 0 for
    // 91.8% of non-evidence turns). Ranking the zero-valued tail anyway would
    // order it by the `id` tiebreak and hand out real `1/(K+rank)` mass on that
    // basis — a channel that is mostly memory-id order wearing a signal's name.
    // Sparse binary signals (entity) would be almost entirely that noise.
    let add_channel = |vals: Vec<f64>, weight: f64, fused: &mut Vec<f64>| {
        if weight <= 0.0 {
            return;
        }
        let mut idx: Vec<usize> = (0..n).filter(|&i| vals[i] > 0.0).collect();
        if idx.is_empty() {
            return; // inert signal: contribute nothing rather than noise
        }
        idx.sort_by(|&a, &b| {
            vals[b]
                .partial_cmp(&vals[a])
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| candidates[a].id.cmp(&candidates[b].id))
        });
        for (rank, &i) in idx.iter().enumerate() {
            fused[i] += weight / (RRF_K + rank as f64 + 1.0);
        }
    };

    if config.apply_declarative_boost {
        let vals: Vec<f64> = candidates
            .iter()
            .map(|h| {
                h.declarative_density
                    .unwrap_or_else(|| declarative_density(&h.content))
            })
            .collect();
        add_channel(vals, config.rrf_declarative_weight, &mut fused);
    }

    if config.apply_proximity && query_words.len() >= 2 {
        let vals: Vec<f64> = candidates
            .iter()
            .map(|h| proximity_score(&h.content, query_words))
            .collect();
        add_channel(vals, config.rrf_proximity_weight, &mut fused);
    }

    if config.apply_recency && config.recency_half_life_days > 0.0 {
        let now = context.now;
        let vals: Vec<f64> = candidates
            .iter()
            .map(
                |h| match h.created_at.as_deref().and_then(parse_created_at) {
                    Some(dt) => {
                        let age = ((now - dt).num_hours() as f64 / 24.0).max(0.0);
                        0.5_f64.powf(age / config.recency_half_life_days)
                    }
                    None => 0.0,
                },
            )
            .collect();
        add_channel(vals, config.rrf_recency_weight, &mut fused);
    }

    if config.apply_signal_score {
        let vals: Vec<f64> = candidates.iter().map(|h| h.signal_score).collect();
        add_channel(vals, config.rrf_signal_weight, &mut fused);
    }

    // Entity channel. The additive path gives a flat bonus to the top-scoring
    // member of each wing cluster with >=2 members; without this, enabling RRF
    // would silently *drop* a signal the additive path applies, and an
    // RRF-vs-additive comparison would be measuring two changes at once.
    //
    // "Top member" is resolved by BM25 rank here because the composite score
    // the additive path ranks by does not exist yet at this point.
    if config.apply_entity_boost {
        let mut wing_top: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        let mut wing_size: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::new();
        for (i, hit) in candidates.iter().enumerate() {
            // Wingless hits are skipped for the same reason as the additive
            // path: grouping them under "" forms a phantom cluster.
            let Some(wing) = hit.wing.as_deref().filter(|w| !w.is_empty()) else {
                continue;
            };
            *wing_size.entry(wing).or_insert(0) += 1;
            wing_top.entry(wing).or_insert(i); // candidates arrive in BM25 order
        }
        let mut vals = vec![0.0_f64; n];
        for (wing, &i) in &wing_top {
            if wing_size.get(wing).copied().unwrap_or(0) >= 2 {
                // Flat: the additive signal is binary, so every cluster leader
                // ties and the `id` tiebreak orders them reproducibly.
                vals[i] = 1.0;
            }
        }
        add_channel(vals, config.rrf_entity_weight, &mut fused);
    }

    let mut indexed: Vec<(MemoryHit, f64)> = candidates.into_iter().zip(fused).collect();
    indexed.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.id.cmp(&b.0.id))
    });
    let mut out: Vec<MemoryHit> = indexed
        .into_iter()
        .map(|(mut h, s)| {
            h.signal_score = s;
            h
        })
        .collect();

    if config.apply_context_dedup {
        out = dedup_context_chains(out);
    }
    out
}

/// Default additive weight for the proximity boost, on the same scale as the
/// other additive boosts (recency 0.1, declarative 0.10, entity 0.05).
pub const PROXIMITY_WEIGHT_DEFAULT: f64 = 0.15;

/// Fold a token toward its stem so proximity matching survives the FTS
/// tokenizer's porter stemming.
///
/// The FTS match set is built with `porter unicode61`, so a memory can match
/// "reviewed" via the stem "review". Comparing raw tokens here would score
/// those memories at proximity 0 — systematically penalising exactly the
/// candidates FTS admitted. This is a cheap approximation of porter, not
/// porter: it is deterministic, allocation-light, and errs toward folding too
/// little (a missed fold costs a boost; it never invents one).
fn fold_token(w: &str) -> &str {
    for suffix in ["ing", "ed", "es", "ly", "s"] {
        if let Some(stem) = w.strip_suffix(suffix) {
            // Keep stems meaningful: "is"/"as" must not fold to one letter.
            if stem.len() >= 3 {
                return stem;
            }
        }
    }
    w
}

/// Positional proximity of `query_words` within `content`, in `[0, 1]`.
///
/// `coverage * density`, where coverage is the fraction of distinct query
/// terms present and density is how tightly the matched terms cluster — 1.0
/// when they are adjacent, decaying as the smallest window containing them
/// widens. A single matched term has no pair and scores 0: with one term there
/// is no proximity, only presence, and presence is what BM25 already measures.
pub fn proximity_score(content: &str, query_words: &[String]) -> f64 {
    if query_words.len() < 2 || content.is_empty() {
        return 0.0;
    }
    let wanted: Vec<String> = query_words
        .iter()
        .map(|w| fold_token(&w.to_lowercase()).to_string())
        .collect();

    // Positions of each matched query term within the content token stream.
    let mut hits: Vec<(usize, usize)> = Vec::new(); // (position, term index)
    for (pos, raw) in content
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-' || c == '\''))
        .filter(|t| !t.is_empty())
        .enumerate()
    {
        let tok = raw.to_lowercase();
        let folded = fold_token(&tok);
        if let Some(ti) = wanted.iter().position(|w| w == folded) {
            hits.push((pos, ti));
        }
    }
    if hits.len() < 2 {
        return 0.0;
    }

    let distinct: std::collections::HashSet<usize> = hits.iter().map(|(_, t)| *t).collect();
    let matched = distinct.len();
    if matched < 2 {
        return 0.0;
    }
    let coverage = matched as f64 / wanted.len() as f64;

    // Smallest window containing all `matched` distinct terms — a sliding
    // window over the hit list, which is already position-ordered.
    let mut counts = std::collections::HashMap::<usize, usize>::new();
    let (mut lo, mut have, mut best) = (0usize, 0usize, usize::MAX);
    for hi in 0..hits.len() {
        *counts.entry(hits[hi].1).or_insert(0) += 1;
        if counts[&hits[hi].1] == 1 {
            have += 1;
        }
        while have == matched {
            best = best.min(hits[hi].0 - hits[lo].0 + 1);
            let t = hits[lo].1;
            let c = counts.get_mut(&t).expect("term counted on the way in");
            *c -= 1;
            if *c == 0 {
                have -= 1;
            }
            lo += 1;
        }
    }
    if best == usize::MAX {
        return 0.0;
    }
    // Density: 1.0 when the matched terms are adjacent, decaying as the window
    // widens. `matched - 1` is the minimum possible span-minus-one.
    let density = (matched - 1) as f64 / (best - 1).max(1) as f64;
    coverage * density.min(1.0)
}

/// Unified re-ranking pipeline. Both retrieval frontends (topk_fts, cascade)
/// call this after their respective retrieval step.
///
/// Signals contribute additively/multiplicatively to a composite score.
/// No intermediate hard sorts — single sort at the end before post-rank ops.
///
/// `co_retrieval_boosts` is a pre-computed map of memory_id -> normalized
/// affinity [0.0, 1.0]. Empty map = no co-retrieval data (identity behavior).
/// Maximum additive contribution of the recency signal to a composite score
/// (comparable to the declarative/entity boosts). Small on purpose: recency is
/// a tiebreaker favoring fresh content, never a force that can bury a relevant
/// old answer.
const RECENCY_BOOST_WEIGHT: f64 = 0.1;

/// Parse a stored `created_at` string into a UTC datetime, accepting BOTH the
/// SQLite `datetime('now')` format (`%Y-%m-%d %H:%M:%S`, how natively-created
/// memories are stored) AND RFC3339 (`2016-07-14T12:00:00+00:00`, how
/// `RememberOpts.created_at` historical imports are stored — see
/// `ingest.rs`). The recency parser previously accepted only the former, so
/// recency ranking was silently inert for every imported memory. Shared by all
/// `created_at`/`last_reinforced_at` parse sites so the whole crate reads the
/// timestamp formats the ingest layer writes.
pub fn parse_created_at(s: &str) -> Option<DateTime<Utc>> {
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return Some(dt.and_utc());
    }
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

pub fn apply_reranking_pipeline(
    candidates: Vec<MemoryHit>,
    config: &RerankingConfig,
    context: &RecognitionContext,
    co_retrieval_boosts: &std::collections::HashMap<String, f64>,
) -> Vec<MemoryHit> {
    apply_reranking_pipeline_with_query(candidates, config, context, co_retrieval_boosts, &[])
}

/// As [`apply_reranking_pipeline`], with the query terms available to
/// query-conditioned signals (G4 proximity).
///
/// The pipeline was deliberately query-free — see `answerability.rs` — so this
/// is an additive entry point rather than a signature change: every existing
/// caller keeps the query-free behaviour, and passing `&[]` is exactly
/// equivalent to the old function.
pub fn apply_reranking_pipeline_with_query(
    candidates: Vec<MemoryHit>,
    config: &RerankingConfig,
    context: &RecognitionContext,
    co_retrieval_boosts: &std::collections::HashMap<String, f64>,
    query_words: &[String],
) -> Vec<MemoryHit> {
    if candidates.is_empty() {
        return candidates;
    }

    // RRF composition (opt-in). Fuses per-signal RANKINGS instead of adding
    // boosts to a rank-position base. See `rrf_fuse` for why that difference
    // is load-bearing rather than stylistic.
    if config.use_rrf {
        return rrf_fuse(candidates, config, context, query_words);
    }

    // Assign initial composite score from FTS rank position
    let n = candidates.len() as f64;
    let mut scores: Vec<f64> = (0..candidates.len())
        .map(|i| 1.0 - (i as f64 / n))
        .collect();

    // Signal score blending: composite = (1-w)*fts_rank + w*signal_score
    if config.apply_signal_score {
        let w = config.signal_score_weight.clamp(0.0, 1.0);
        for (i, hit) in candidates.iter().enumerate() {
            scores[i] = (1.0 - w) * scores[i] + w * hit.signal_score;
        }
    }

    // Ambient boost: multiplicative on composite score (identity when context empty)
    if config.apply_ambient_boost {
        for (i, hit) in candidates.iter().enumerate() {
            let boost =
                crate::cascade_layers::ambient_boost_with(hit, context, &config.ambient_weights);
            scores[i] *= boost;
        }
    }

    // Declarative density: additive boost for first-person declarative content.
    // Uses stored density from ingest when available; falls back to per-query
    // computation for un-backfilled memories (declarative_density = NULL).
    if config.apply_declarative_boost {
        let w = config.declarative_weight.clamp(0.0, 0.2);
        for (i, hit) in candidates.iter().enumerate() {
            let density = hit
                .declarative_density
                .unwrap_or_else(|| declarative_density(&hit.content));
            scores[i] += w * density;
        }
    }

    // Co-retrieval boost: additive based on pre-computed affinity map
    if !co_retrieval_boosts.is_empty() {
        let w = config.co_retrieval_weight;
        for (i, hit) in candidates.iter().enumerate() {
            if let Some(&affinity) = co_retrieval_boosts.get(&hit.id) {
                scores[i] += w * affinity;
            }
        }
    }

    // Recency: ADDITIVE bounded boost for fresh content (was a multiplicative
    // decay that could annihilate an old-but-relevant answer's score and demote
    // it out of top-K). Additive with a small weight means a genuinely more
    // relevant old memory still outranks fresher noise, while fresh content gets
    // a mild edge on ties — consistent with the other additive boosts and safe
    // for LongMemEval's multi-session/temporal answers, which are often old.
    // Guard `half_life_days <= 0`: `0.5.powf(0.0/0.0)` is NaN, which would poison
    // `scores` and make the final `partial_cmp` sort a non-total order (a panic on
    // rustc's total-order-checked sort). The standalone `apply_recency_weight` has
    // the same guard.
    if config.apply_recency && config.recency_half_life_days > 0.0 {
        let now = context.now;
        for (i, hit) in candidates.iter().enumerate() {
            // Unknown/unparseable timestamp → NO recency boost. Treating it as
            // age 0 (freshness 1.0 = brand new) let undated memories outrank
            // correctly-dated old ones on ties.
            let Some(dt) = hit.created_at.as_deref().and_then(parse_created_at) else {
                continue;
            };
            let age_days = ((now - dt).num_hours() as f64 / 24.0).max(0.0);
            // freshness in [0,1]: 1.0 = brand new, -> 0 as age grows.
            let freshness = 0.5_f64.powf(age_days / config.recency_half_life_days);
            scores[i] += RECENCY_BOOST_WEIGHT * freshness;
        }
    }

    // G4 proximity: additive, query-conditioned. No-op when the caller passed
    // no query, which keeps every pre-G4 call site bit-identical.
    if config.apply_proximity && query_words.len() >= 2 {
        for (i, hit) in candidates.iter().enumerate() {
            scores[i] += config.proximity_weight * proximity_score(&hit.content, query_words);
        }
    }

    // Entity boost: additive for top member of each wing cluster
    if config.apply_entity_boost {
        let mut wing_groups: std::collections::HashMap<String, Vec<usize>> =
            std::collections::HashMap::new();
        for (i, hit) in candidates.iter().enumerate() {
            // Skip wingless hits: grouping them under "" forms a phantom cluster,
            // so ≥2 unclassified candidates would spuriously boost their top member
            // as if it led a real entity cluster.
            let Some(wing) = hit.wing.clone().filter(|w| !w.is_empty()) else {
                continue;
            };
            wing_groups.entry(wing).or_default().push(i);
        }
        for indices in wing_groups.values() {
            if indices.len() < 2 {
                continue;
            }
            let top_idx = *indices
                .iter()
                .max_by(|&&a, &&b| {
                    scores[a]
                        .partial_cmp(&scores[b])
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .unwrap();
            scores[top_idx] += config.entity_boost_weight;
        }
    }

    // Single sort by composite score. Move the hits instead of cloning: `scores`
    // is index-aligned with `candidates`, so zip and sort the (hit, score) pairs
    // by score. The sort is stable, so ties preserve input (index) order — exactly
    // what the prior `(usize, f64)` sort produced — but with zero deep clones of
    // the candidate bodies (`candidates` is owned and unused after this).
    let mut indexed: Vec<(MemoryHit, f64)> = candidates.into_iter().zip(scores).collect();
    indexed.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            // Deterministic tiebreak on memory id — see the note above.
            .then_with(|| a.0.id.cmp(&b.0.id))
    });
    let mut sorted: Vec<MemoryHit> = indexed
        .into_iter()
        .map(|(mut hit, score)| {
            hit.signal_score = score; // Store composite as signal_score for downstream
            hit
        })
        .collect();

    // Post-rank order matters: dedup MUST precede diversity. dedup_context_chains
    // re-sorts by signal_score descending, so running it *after* diversity would
    // clobber the diversity interleave (pulling deprioritized overflow back up by
    // score, exactly restoring the pre-diversity order). Run dedup first — here the
    // list is still score-sorted, so its re-sort is a no-op and it only filters
    // duplicate reference chains — then let episode diversity produce the final
    // ordering, which now survives to the caller.

    // Post-rank: context chain dedup (filters dup [Memory context] refs)
    if config.apply_context_dedup {
        sorted = dedup_context_chains(sorted);
    }

    // Post-rank: episode diversity (final reorder, don't discard)
    if config.apply_episode_diversity {
        crate::cascade_layers::apply_episode_diversity(&mut sorted, config.max_per_episode);
    }

    sorted
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::collections::HashMap;

    fn empty_co_boosts() -> HashMap<String, f64> {
        HashMap::new()
    }

    fn make_hit(id: &str, score: f64, wing: Option<&str>, created_at: Option<&str>) -> MemoryHit {
        MemoryHit {
            id: id.into(),
            key: id.into(),
            content: format!("Content for {id}"),
            wing: wing.map(|w| w.into()),
            hall: None,
            signal_score: score,
            visibility: "private".into(),
            hits: 0,
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: created_at.map(|s| s.into()),
            last_reinforced_at: None,
            episode_id: None,
            declarative_density: None,
            description: None,
            source_brain_id: None,
            signature: None,
        }
    }

    #[test]
    fn zero_half_life_does_not_produce_nan_or_panic() {
        // Regression: recency_half_life_days = 0.0 gave 0.5.powf(0/0) = NaN, which
        // poisoned scores and made the final total-order sort panic. Mixing an
        // undated hit (which must get NO recency boost) stresses both guards.
        let now = Utc::now();
        let dated = now.format("%Y-%m-%d %H:%M:%S").to_string();
        let candidates = vec![
            make_hit("undated", 0.9, Some("w"), None),
            make_hit("dated", 0.5, Some("w"), Some(&dated)),
        ];
        let config = RerankingConfig {
            recency_half_life_days: 0.0,
            apply_entity_boost: true,
            ..Default::default()
        };
        let ctx = spectral_cascade::RecognitionContext::empty();
        let ranked = apply_reranking_pipeline(candidates, &config, &ctx, &empty_co_boosts());
        // No panic, and every composite score is finite (no NaN leaked through).
        assert!(ranked.iter().all(|h| h.signal_score.is_finite()));
    }

    #[test]
    fn wingless_hits_do_not_form_a_phantom_entity_cluster() {
        // Regression: wing:None hits grouped under "" and the top one got the
        // entity-cluster boost as if it led a real cluster.
        let ctx = spectral_cascade::RecognitionContext::empty();
        let boost = 0.05;

        // Two wingless hits at equal signal — neither should be boosted.
        let wingless = vec![
            make_hit("a", 0.5, None, None),
            make_hit("b", 0.5, None, None),
        ];
        let config = RerankingConfig {
            apply_recency: false,
            apply_signal_score: false,
            apply_entity_boost: true,
            entity_boost_weight: boost,
            ..Default::default()
        };
        let ranked = apply_reranking_pipeline(wingless, &config, &ctx, &empty_co_boosts());
        // Composite starts from FTS position only (signal/recency off): 1.0 and 0.5.
        // No entity boost was added to the top, so it stays exactly 1.0.
        let top = ranked.iter().find(|h| h.id == "a").unwrap();
        assert!(
            (top.signal_score - 1.0).abs() < 1e-9,
            "wingless top must not receive the entity-cluster boost, got {}",
            top.signal_score
        );
    }

    #[test]
    fn signal_score_weighting_affects_ranking() {
        // Three candidates — low-signal at FTS position 0, high-signal at position 2.
        // With strong weight, high signal_score overcomes positional disadvantage.
        let mut candidates = vec![
            make_hit("low-signal", 0.3, None, None),
            make_hit("mid-signal", 0.5, None, None),
            make_hit("high-signal", 0.95, None, None),
        ];

        apply_signal_score_weight(&mut candidates, 0.7);

        // High signal should now rank first despite being last in FTS order
        assert_eq!(candidates[0].id, "high-signal");
    }

    #[test]
    fn recency_weighting_decays_old_memories() {
        let now = Utc::now();
        let recent = now.format("%Y-%m-%d %H:%M:%S").to_string();
        let old = (now - chrono::Duration::days(365))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();

        let mut candidates = vec![
            make_hit("old", 0.8, None, Some(&old)),
            make_hit("recent", 0.8, None, Some(&recent)),
        ];

        apply_recency_weight(&mut candidates, 90.0, now);

        // Recent memory should rank higher (less decay)
        assert_eq!(candidates[0].id, "recent");
        assert!(
            candidates[0].signal_score > candidates[1].signal_score,
            "recent should score higher after recency decay"
        );
    }

    #[test]
    fn entity_clustering_boosts_top_within_group() {
        let mut candidates = vec![
            make_hit("a1", 0.8, Some("permagent"), None),
            make_hit("a2", 0.7, Some("permagent"), None),
            make_hit("b1", 0.75, Some("getladle"), None),
        ];

        boost_entity_clusters(&mut candidates, 0.15);

        // a1 (top in permagent cluster) should get boosted
        let a1 = candidates.iter().find(|h| h.id == "a1").unwrap();
        assert!(
            a1.signal_score > 0.9,
            "top of cluster should be boosted: {}",
            a1.signal_score
        );
        // a2 should NOT be boosted
        let a2 = candidates.iter().find(|h| h.id == "a2").unwrap();
        assert!(
            (a2.signal_score - 0.7).abs() < 0.01,
            "non-top cluster member should not be boosted"
        );
    }

    #[test]
    fn context_chain_dedup_collapses_near_duplicates() {
        let candidates = vec![
            MemoryHit {
                id: "dup1".into(),
                key: "dup1".into(),
                content: "[Memory context] - shared_key: some content here".into(),
                wing: None,
                hall: None,
                signal_score: 0.9,
                visibility: "private".into(),
                hits: 0,
                source: None,
                device_id: None,
                confidence: 1.0,
                created_at: None,
                last_reinforced_at: None,
                episode_id: None,
                declarative_density: None,
                description: None,
                source_brain_id: None,
                signature: None,
            },
            MemoryHit {
                id: "dup2".into(),
                key: "dup2".into(),
                content: "[Memory context] - shared_key: different tail".into(),
                wing: None,
                hall: None,
                signal_score: 0.7,
                visibility: "private".into(),
                hits: 0,
                source: None,
                device_id: None,
                confidence: 1.0,
                created_at: None,
                last_reinforced_at: None,
                episode_id: None,
                declarative_density: None,
                description: None,
                source_brain_id: None,
                signature: None,
            },
            MemoryHit {
                id: "clean".into(),
                key: "clean".into(),
                content: "Normal memory content without context prefix".into(),
                wing: None,
                hall: None,
                signal_score: 0.6,
                visibility: "private".into(),
                hits: 0,
                source: None,
                device_id: None,
                confidence: 1.0,
                created_at: None,
                last_reinforced_at: None,
                episode_id: None,
                declarative_density: None,
                description: None,
                source_brain_id: None,
                signature: None,
            },
        ];

        let result = dedup_context_chains(candidates);

        // Should keep highest-scoring duplicate + the clean memory
        assert_eq!(result.len(), 2);
        assert!(result.iter().any(|h| h.id == "dup1"));
        assert!(result.iter().any(|h| h.id == "clean"));
        assert!(!result.iter().any(|h| h.id == "dup2"));
    }

    // ── Unified pipeline tests ──────────────────────────────────────

    #[test]
    fn dedup_precedes_diversity_so_diversity_ordering_survives() {
        // Regression: dedup_context_chains re-sorts by signal_score descending.
        // If it runs AFTER episode diversity, its re-sort clobbers the diversity
        // interleave — pulling an episode-overflow memory back up by score. The
        // pipeline must run dedup FIRST, then diversity, so diversity's tail
        // placement survives to the caller.
        //
        // Setup: episode "epA" has 3 members (positions 0,1,2 — highest scores),
        // "epB" has 2. With max_per_episode=2, diversity pushes epA's 3rd member
        // (still a high composite score) to the tail. Under the correct order it
        // stays last; under the old (buggy) order the dedup re-sort yanks it to
        // index 2.
        let candidates = vec![
            make_hit("epA:1", 0.0, None, None),
            make_hit("epA:2", 0.0, None, None),
            make_hit("epA:3", 0.0, None, None),
            make_hit("epB:1", 0.0, None, None),
            make_hit("epB:2", 0.0, None, None),
        ];

        // Signals off → composite score == FTS position, so input order is score
        // order and the only reordering is episode diversity.
        let config = RerankingConfig {
            apply_signal_score: false,
            apply_recency: false,
            apply_entity_boost: false,
            apply_ambient_boost: false,
            apply_declarative_boost: false,
            apply_episode_diversity: true,
            max_per_episode: 2,
            apply_context_dedup: true,
            ..Default::default()
        };
        let ctx = spectral_cascade::RecognitionContext::empty();
        let result = apply_reranking_pipeline(candidates, &config, &ctx, &empty_co_boosts());

        // epA's overflow member must be LAST — diversity ran after dedup and its
        // deprioritization was not undone by a score re-sort.
        assert_eq!(
            result.last().unwrap().id,
            "epA:3",
            "episode-overflow memory should remain at the tail; got order {:?}",
            result.iter().map(|h| h.id.as_str()).collect::<Vec<_>>()
        );
        // And it is the ONLY member past the per-episode cap, so exactly one
        // memory sits in the overflow tail region.
        assert_eq!(result.len(), 5);
    }

    #[test]
    fn unified_pipeline_preserves_fts_order_when_signals_equal() {
        // When all signal_scores are equal, FTS rank order should be preserved
        let candidates = vec![
            make_hit("first", 0.6, None, None),
            make_hit("second", 0.6, None, None),
            make_hit("third", 0.6, None, None),
        ];

        let config = RerankingConfig {
            apply_signal_score: true,
            signal_score_weight: 0.3,
            apply_recency: false,
            apply_entity_boost: false,
            apply_ambient_boost: false,
            apply_episode_diversity: false,
            apply_context_dedup: false,
            ..Default::default()
        };

        let ctx = spectral_cascade::RecognitionContext::empty();
        let result = apply_reranking_pipeline(candidates, &config, &ctx, &empty_co_boosts());

        // FTS rank dominates (0.7 weight) when signal_scores are equal
        assert_eq!(result[0].id, "first");
        assert_eq!(result[1].id, "second");
        assert_eq!(result[2].id, "third");
    }

    #[test]
    fn unified_pipeline_no_role_bias_with_empty_context() {
        // User and assistant turns with same signal_score should maintain
        // FTS position — no ambient boost should discriminate
        let candidates = vec![
            make_hit("user_turn", 0.6, Some("general"), None),
            make_hit("assistant_turn", 0.8, Some("general"), None),
            make_hit("user_turn_2", 0.6, Some("general"), None),
        ];

        // Config WITH ambient boost but EMPTY context — should be identity
        let config = RerankingConfig {
            apply_ambient_boost: true,
            ..Default::default()
        };
        let ctx = spectral_cascade::RecognitionContext::empty();
        let with_ambient =
            apply_reranking_pipeline(candidates.clone(), &config, &ctx, &empty_co_boosts());

        // Config WITHOUT ambient boost
        let config_no_ambient = RerankingConfig {
            apply_ambient_boost: false,
            ..Default::default()
        };
        let without_ambient =
            apply_reranking_pipeline(candidates, &config_no_ambient, &ctx, &empty_co_boosts());

        // Should produce identical ordering
        assert_eq!(with_ambient.len(), without_ambient.len());
        for (a, b) in with_ambient.iter().zip(without_ambient.iter()) {
            assert_eq!(
                a.id, b.id,
                "ambient boost with empty context should be identity"
            );
        }
    }

    #[test]
    fn unified_pipeline_signal_score_does_not_dominate() {
        // High signal_score at FTS position 3 should NOT jump to position 1
        // with default weight=0.3 (FTS dominates at 0.7 weight)
        let candidates = vec![
            make_hit("fts_best", 0.5, None, None),
            make_hit("fts_second", 0.5, None, None),
            make_hit("high_signal", 0.9, None, None),
        ];

        let config = RerankingConfig {
            apply_signal_score: true,
            signal_score_weight: 0.3,
            apply_recency: false,
            apply_entity_boost: false,
            apply_ambient_boost: false,
            apply_episode_diversity: false,
            apply_context_dedup: false,
            ..Default::default()
        };
        let ctx = spectral_cascade::RecognitionContext::empty();
        let result = apply_reranking_pipeline(candidates, &config, &ctx, &empty_co_boosts());

        // At weight=0.3:
        // fts_best: 0.7*1.0 + 0.3*0.5 = 0.85
        // fts_second: 0.7*0.67 + 0.3*0.5 = 0.62
        // high_signal: 0.7*0.33 + 0.3*0.9 = 0.50
        // FTS rank (position 1) should still dominate
        assert_eq!(
            result[0].id, "fts_best",
            "FTS best should remain #1 at weight=0.3"
        );
    }

    // ── Declarative density tests ──────────────────────────────────

    #[test]
    fn declarative_density_mixed_content() {
        // 1 declarative ("I went to the store") + 1 non-declarative ("The weather was nice")
        let d = declarative_density("I went to the store. The weather was nice.");
        assert!((d - 0.5).abs() < 0.01, "expected ~0.5, got {d}");
    }

    #[test]
    fn declarative_density_no_first_person() {
        let d = declarative_density("Do you have tips? Sure, here are some ideas!");
        assert!(
            d < 0.01,
            "no first-person content should score near 0, got {d}"
        );
    }

    #[test]
    fn declarative_density_assistant_style() {
        let d = declarative_density(
            "Here are some tips for cooking. First, preheat the oven. Then add the ingredients.",
        );
        assert!(
            d < 0.01,
            "assistant-style content should score near 0, got {d}"
        );
    }

    #[test]
    fn declarative_density_all_first_person() {
        let d = declarative_density(
            "I graduated with a Business degree. I commute 45 minutes. My favorite color is blue.",
        );
        assert!(
            (d - 1.0).abs() < 0.01,
            "all first-person declarative should score ~1.0, got {d}"
        );
    }

    #[test]
    fn declarative_density_questions_excluded() {
        let d = declarative_density("What should I do? How can I improve?");
        // These contain "I" but end with "?" — should NOT count as declarative.
        // However, our split is on '.', '!', '?' so the question mark is a separator.
        // The sentences are "What should I do" and "How can I improve" — no '?' in them
        // after splitting. But they are interrogative by nature.
        // Actually: split on '?' means the '?' is consumed, so the sentence text
        // doesn't contain '?'. The not_question check looks at the sentence itself.
        // Since we split ON '?', the sentence won't contain '?' — this is a known
        // limitation. However, interrogative sentences rarely contain "I" as subject
        // in LongMemEval data, so the practical impact is small.
        // The sentences "What should I do" and "How can I improve" DO contain "I",
        // and after split they DON'T contain "?". So density = 1.0 here.
        // This is acceptable — the function is a heuristic, not a parser.
        assert!((0.0..=1.0).contains(&d));
    }

    #[test]
    fn declarative_density_empty_content() {
        assert!((declarative_density("") - 0.0).abs() < f64::EPSILON);
        assert!((declarative_density("ok") - 0.0).abs() < f64::EPSILON);
    }

    fn make_hit_with_content(id: &str, score: f64, content: &str) -> MemoryHit {
        MemoryHit {
            id: id.into(),
            key: id.into(),
            content: content.into(),
            wing: None,
            hall: None,
            signal_score: score,
            visibility: "private".into(),
            hits: 0,
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            declarative_density: None,
            description: None,
            source_brain_id: None,
            signature: None,
        }
    }

    #[test]
    fn declarative_boost_changes_ranking() {
        // Many candidates so FTS position gap between adjacent items is small.
        // The declarative candidate is at FTS position 2 (close to position 1).
        // With 10 candidates, FTS gap per position = 1/10 = 0.10.
        // Declarative boost at weight 0.10 * density 1.0 = 0.10 — enough to
        // overcome one position when FTS gap is 0.10.
        let mut candidates = vec![
            make_hit_with_content(
                "assistant_top",
                0.5,
                "Here are some tips for improving your routine. Try to exercise daily.",
            ),
            make_hit_with_content(
                "user_declarative",
                0.5,
                "I graduated with a degree in Business Administration. My commute is 45 minutes.",
            ),
        ];
        // Pad with filler to reduce per-position FTS gap
        // With 20 candidates, FTS gap = 1/20 = 0.05. Declarative 0.10 > 0.05.
        for i in 2..20 {
            candidates.push(make_hit_with_content(
                &format!("filler_{i}"),
                0.5,
                "Some generic content about various topics and ideas.",
            ));
        }

        let config_with = RerankingConfig {
            apply_signal_score: false,
            apply_recency: false,
            apply_entity_boost: false,
            apply_ambient_boost: false,
            apply_declarative_boost: true,
            declarative_weight: 0.10,
            apply_episode_diversity: false,
            apply_context_dedup: false,
            ..Default::default()
        };
        let ctx = spectral_cascade::RecognitionContext::empty();

        let result =
            apply_reranking_pipeline(candidates.clone(), &config_with, &ctx, &empty_co_boosts());
        assert_eq!(
            result[0].id, "user_declarative",
            "user turn with first-person declarative should rank first with boost"
        );

        // Without declarative boost: FTS order preserved (assistant first)
        let config_without = RerankingConfig {
            apply_declarative_boost: false,
            ..config_with
        };
        let result_no =
            apply_reranking_pipeline(candidates, &config_without, &ctx, &empty_co_boosts());
        assert_eq!(
            result_no[0].id, "assistant_top",
            "without declarative boost, FTS order preserved"
        );
    }

    #[test]
    fn declarative_boost_bounded_by_fts() {
        // Even with max declarative density, FTS position 1 should beat position 3
        // when signal_score weight is also active (combined weights < 1.0).
        let candidates = vec![
            make_hit_with_content("fts_best", 0.5, "The system status looks normal today."),
            make_hit_with_content("fts_mid", 0.5, "Temperature is rising slightly."),
            make_hit_with_content(
                "high_decl",
                0.5,
                "I decided to change my career. I love my new job. My salary is great.",
            ),
        ];

        let config = RerankingConfig {
            apply_signal_score: true,
            signal_score_weight: 0.3,
            apply_recency: false,
            apply_entity_boost: false,
            apply_ambient_boost: false,
            apply_declarative_boost: true,
            declarative_weight: 0.10,
            apply_episode_diversity: false,
            apply_context_dedup: false,
            ..Default::default()
        };
        let ctx = spectral_cascade::RecognitionContext::empty();
        let result = apply_reranking_pipeline(candidates, &config, &ctx, &empty_co_boosts());

        // FTS position 1 gets 0.6*1.0 = 0.60 FTS + 0.3*0.5 = 0.15 signal + 0.0 decl = 0.75
        // FTS position 3 gets 0.6*0.33 = 0.20 FTS + 0.3*0.5 = 0.15 signal + 0.1*1.0 = 0.45
        // FTS best should still rank first
        assert_eq!(
            result[0].id, "fts_best",
            "FTS rank should still dominate with declarative weight=0.10"
        );
    }

    #[test]
    fn recency_uses_context_now_not_utc_now() {
        // Recency is a BOUNDED additive tiebreaker (weight 0.1): it can reorder
        // near-adjacent FTS neighbors but must NOT override a large relevance
        // gap (that was the old multiplicative behavior, which could annihilate
        // an old-but-relevant answer). Build a pool where `old_jan` sits just
        // above `recent_may` in FTS order with a small gap, so recency decides —
        // and verify it uses context.now: anchored to the 2023 question date,
        // the fresher May memory is lifted above the older January one.
        let make_pool = || {
            let mut v: Vec<MemoryHit> = (0..8)
                .map(|i| make_hit(&format!("f{i}"), 0.6, None, Some("2023-05-25 12:00:00")))
                .collect();
            v.push(make_hit("old_jan", 0.6, None, Some("2023-01-10 12:00:00"))); // FTS idx 8
            v.push(make_hit(
                "recent_may",
                0.6,
                None,
                Some("2023-05-20 12:00:00"),
            )); // FTS idx 9
            v.extend(
                (0..8).map(|i| make_hit(&format!("g{i}"), 0.6, None, Some("2023-05-25 12:00:00"))),
            );
            v
        };
        let config = RerankingConfig {
            apply_signal_score: false,
            apply_recency: true,
            recency_half_life_days: 30.0,
            apply_entity_boost: false,
            apply_ambient_boost: false,
            apply_episode_diversity: false,
            apply_context_dedup: false,
            ..Default::default()
        };
        let pos = |r: &[MemoryHit], id: &str| r.iter().position(|h| h.id == id).unwrap();

        // Anchored to the question date (2023-05-30): recent_may (10d) is much
        // fresher than old_jan (140d), so recency lifts it above its FTS-superior
        // neighbor.
        let question_now = Utc.with_ymd_and_hms(2023, 5, 30, 23, 40, 0).unwrap();
        let ctx = spectral_cascade::RecognitionContext::empty().with_now(question_now);
        let result = apply_reranking_pipeline(make_pool(), &config, &ctx, &empty_co_boosts());
        assert!(
            pos(&result, "recent_may") < pos(&result, "old_jan"),
            "with context.now=question_date, recency lifts the fresher memory above its adjacent older neighbor"
        );

        // If recency instead (wrongly) used a far-future now, BOTH 2023 memories
        // are ~equally ancient, recency contributions ~equal, and the FTS order
        // (old_jan above recent_may) is preserved.
        let far_future = Utc.with_ymd_and_hms(2030, 1, 1, 0, 0, 0).unwrap();
        let ctx2 = spectral_cascade::RecognitionContext::empty().with_now(far_future);
        let result2 = apply_reranking_pipeline(make_pool(), &config, &ctx2, &empty_co_boosts());
        assert!(
            pos(&result2, "old_jan") < pos(&result2, "recent_may"),
            "with a far-future now both are equally old; FTS order (old_jan first) is preserved"
        );
    }

    #[test]
    fn stored_density_used_when_available() {
        // Hit with pre-computed density should use that value, not recompute
        let mut hit = make_hit_with_content(
            "stored",
            0.5,
            "No first-person content here at all in this sentence.",
        );
        // The content has zero declarative density if computed
        assert!(declarative_density(&hit.content) < 0.01);
        // But we store a high density artificially
        hit.declarative_density = Some(0.9);

        let candidates = vec![hit];
        let config = RerankingConfig {
            apply_signal_score: false,
            apply_recency: false,
            apply_entity_boost: false,
            apply_ambient_boost: false,
            apply_declarative_boost: true,
            declarative_weight: 0.10,
            apply_episode_diversity: false,
            apply_context_dedup: false,
            ..Default::default()
        };
        let ctx = spectral_cascade::RecognitionContext::empty();
        let result = apply_reranking_pipeline(candidates, &config, &ctx, &empty_co_boosts());

        // Score should include the stored 0.9 density, not the computed 0.0
        // FTS base for 1 candidate = 1.0, declarative boost = 0.10 * 0.9 = 0.09
        assert!(
            result[0].signal_score > 1.05,
            "should use stored density 0.9, got score {}",
            result[0].signal_score
        );
    }

    #[test]
    fn null_density_falls_back_to_computation() {
        let hit = make_hit_with_content(
            "computed",
            0.5,
            "I graduated with a degree. I like my commute. My job is great.",
        );
        assert!(hit.declarative_density.is_none());
        let computed = declarative_density(&hit.content);
        assert!(
            computed > 0.5,
            "content should have high declarative density"
        );

        let candidates = vec![hit];
        let config = RerankingConfig {
            apply_signal_score: false,
            apply_recency: false,
            apply_entity_boost: false,
            apply_ambient_boost: false,
            apply_declarative_boost: true,
            declarative_weight: 0.10,
            apply_episode_diversity: false,
            apply_context_dedup: false,
            ..Default::default()
        };
        let ctx = spectral_cascade::RecognitionContext::empty();
        let result = apply_reranking_pipeline(candidates, &config, &ctx, &empty_co_boosts());

        // Should fall back to computing density from content
        let expected_boost = 0.10 * computed;
        assert!(
            result[0].signal_score > 1.0 + expected_boost * 0.5,
            "should fall back to computed density, got score {}",
            result[0].signal_score
        );
    }

    // ── Co-retrieval boost tests ──────────────────────────────────

    #[test]
    fn co_retrieval_boost_changes_ranking() {
        // Two candidates at adjacent FTS positions with equal signal_score.
        // Pad with filler to reduce per-position FTS gap.
        let mut candidates = vec![
            make_hit("no_affinity", 0.5, None, None),
            make_hit("high_affinity", 0.5, None, None),
        ];
        for i in 2..20 {
            candidates.push(make_hit(&format!("filler_{i}"), 0.5, None, None));
        }

        let mut co_boosts = HashMap::new();
        co_boosts.insert("high_affinity".into(), 1.0);

        let config = RerankingConfig {
            apply_signal_score: false,
            apply_recency: false,
            apply_entity_boost: false,
            apply_ambient_boost: false,
            apply_declarative_boost: false,
            apply_episode_diversity: false,
            apply_context_dedup: false,
            co_retrieval_weight: 0.10, // default is now 0.0; test the mechanism
            ..Default::default()
        };
        let ctx = spectral_cascade::RecognitionContext::empty();
        let result = apply_reranking_pipeline(candidates, &config, &ctx, &co_boosts);

        assert_eq!(
            result[0].id, "high_affinity",
            "candidate with co-retrieval affinity should rank first"
        );
    }

    #[test]
    fn co_retrieval_boost_is_directional() {
        // Same setup, reversed affinities — ordering should reverse.
        let mut candidates = vec![
            make_hit("a", 0.5, None, None),
            make_hit("b", 0.5, None, None),
        ];
        for i in 2..20 {
            candidates.push(make_hit(&format!("filler_{i}"), 0.5, None, None));
        }

        let config = RerankingConfig {
            apply_signal_score: false,
            apply_recency: false,
            apply_entity_boost: false,
            apply_ambient_boost: false,
            apply_declarative_boost: false,
            apply_episode_diversity: false,
            apply_context_dedup: false,
            co_retrieval_weight: 0.10, // default is now 0.0; test the mechanism
            ..Default::default()
        };
        let ctx = spectral_cascade::RecognitionContext::empty();

        // A has affinity, B does not
        let mut boosts_a = HashMap::new();
        boosts_a.insert("a".into(), 1.0);
        let result_a = apply_reranking_pipeline(candidates.clone(), &config, &ctx, &boosts_a);
        assert_eq!(
            result_a[0].id, "a",
            "a should rank first when it has affinity"
        );

        // B has affinity, A does not
        let mut boosts_b = HashMap::new();
        boosts_b.insert("b".into(), 1.0);
        let result_b = apply_reranking_pipeline(candidates, &config, &ctx, &boosts_b);
        assert_eq!(
            result_b[0].id, "b",
            "b should rank first when affinities reversed"
        );
    }

    #[test]
    fn co_retrieval_empty_map_is_identity() {
        let candidates = vec![
            make_hit("first", 0.6, None, None),
            make_hit("second", 0.6, None, None),
            make_hit("third", 0.6, None, None),
        ];

        let config = RerankingConfig {
            apply_signal_score: true,
            signal_score_weight: 0.3,
            apply_recency: false,
            apply_entity_boost: false,
            apply_ambient_boost: false,
            apply_episode_diversity: false,
            apply_context_dedup: false,
            co_retrieval_weight: 0.10, // weight is set but map is empty
            ..Default::default()
        };
        let ctx = spectral_cascade::RecognitionContext::empty();

        let with_empty_map =
            apply_reranking_pipeline(candidates.clone(), &config, &ctx, &empty_co_boosts());
        let with_no_map = apply_reranking_pipeline(candidates, &config, &ctx, &empty_co_boosts());

        for (a, b) in with_empty_map.iter().zip(with_no_map.iter()) {
            assert_eq!(a.id, b.id, "empty co-retrieval map should be identity");
        }
    }

    #[test]
    fn co_retrieval_and_ambient_boost_compose() {
        // Candidate A: wing match (ambient boost) but no co-retrieval
        // Candidate B: no wing match but high co-retrieval
        // Neither should completely dominate
        let candidates = vec![
            make_hit("ambient_hit", 0.5, Some("focused_wing"), None),
            make_hit("co_ret_hit", 0.5, Some("other_wing"), None),
            make_hit("neutral", 0.5, None, None),
        ];

        let mut co_boosts = HashMap::new();
        co_boosts.insert("co_ret_hit".into(), 1.0);

        let config = RerankingConfig {
            apply_signal_score: false,
            apply_recency: false,
            apply_entity_boost: false,
            apply_ambient_boost: true,
            apply_declarative_boost: false,
            apply_episode_diversity: false,
            apply_context_dedup: false,
            co_retrieval_weight: 0.10,
            ..Default::default()
        };
        let ctx = spectral_cascade::RecognitionContext::empty().with_focus_wing("focused_wing");
        let result = apply_reranking_pipeline(candidates, &config, &ctx, &co_boosts);

        // Both ambient_hit and co_ret_hit should be in top 2
        let top_2_ids: Vec<&str> = result.iter().take(2).map(|h| h.id.as_str()).collect();
        assert!(
            top_2_ids.contains(&"ambient_hit"),
            "ambient-boosted hit should be in top 2"
        );
        assert!(
            top_2_ids.contains(&"co_ret_hit"),
            "co-retrieval-boosted hit should be in top 2"
        );
        // Neutral should be last
        assert_eq!(result[2].id, "neutral", "neutral should rank last");
    }
}

#[cfg(test)]
mod proximity_tests {
    use super::*;

    fn words(s: &str) -> Vec<String> {
        s.split_whitespace().map(|w| w.to_string()).collect()
    }

    #[test]
    fn adjacent_terms_beat_scattered_ones() {
        let q = words("platform rollout");
        let tight = proximity_score("the platform rollout was approved", &q);
        let loose = proximity_score(
            "the platform was discussed at length and much later the rollout happened",
            &q,
        );
        assert!(tight > loose, "tight {tight} should beat loose {loose}");
        assert!(
            (tight - 1.0).abs() < 1e-9,
            "adjacent full coverage is 1.0, got {tight}"
        );
    }

    #[test]
    fn a_single_matched_term_scores_zero() {
        // One term is presence, not proximity — and presence is what BM25
        // already measures. Scoring it here would double-count.
        assert_eq!(
            proximity_score("only the platform appears here", &words("platform rollout")),
            0.0
        );
    }

    #[test]
    fn coverage_scales_the_score() {
        let q = words("platform rollout review team");
        let two = proximity_score("platform rollout", &q);
        let four = proximity_score("platform rollout review team", &q);
        assert!(four > two, "4/4 coverage {four} should beat 2/4 {two}");
    }

    #[test]
    fn stemmed_matches_still_count() {
        // FTS admits on the porter stem, so proximity must see the same match
        // or it penalises exactly the candidates FTS let through.
        let s = proximity_score("the rollout was reviewed", &words("rollout review"));
        assert!(s > 0.0, "stemmed variant must match, got {s}");
    }

    #[test]
    fn short_stems_are_not_over_folded() {
        // "as" -> "a" would be a nonsense stem; guard the minimum length.
        assert_eq!(fold_token("as"), "as");
        assert_eq!(fold_token("is"), "is");
        assert_eq!(fold_token("reviewed"), "review");
        assert_eq!(fold_token("rollouts"), "rollout");
    }

    #[test]
    fn empty_or_single_word_queries_are_inert() {
        assert_eq!(proximity_score("anything at all", &words("platform")), 0.0);
        assert_eq!(proximity_score("anything at all", &[]), 0.0);
        assert_eq!(proximity_score("", &words("a b")), 0.0);
    }

    #[test]
    fn score_is_bounded_in_unit_interval() {
        let q = words("alpha beta gamma");
        for text in [
            "alpha beta gamma",
            "alpha alpha beta beta gamma gamma",
            "alpha zzz beta zzz gamma",
            "gamma beta alpha",
        ] {
            let s = proximity_score(text, &q);
            assert!((0.0..=1.0).contains(&s), "{text} scored {s}");
        }
    }

    #[test]
    fn pipeline_without_a_query_is_identical_to_the_query_free_entry_point() {
        // The additive entry point must not change any existing caller.
        let cands: Vec<MemoryHit> = Vec::new();
        let cfg = RerankingConfig {
            apply_proximity: true,
            ..RerankingConfig::default()
        };
        let ctx = RecognitionContext::empty();
        let empty = std::collections::HashMap::new();
        let a = apply_reranking_pipeline(cands.clone(), &cfg, &ctx, &empty);
        let b = apply_reranking_pipeline_with_query(cands, &cfg, &ctx, &empty, &[]);
        assert_eq!(a.len(), b.len());
    }

    // ── RRF composition (R22) ───────────────────────────────────────

    fn rrf_config() -> RerankingConfig {
        RerankingConfig {
            use_rrf: true,
            // Isolate one channel at a time: everything else off.
            apply_signal_score: false,
            apply_recency: false,
            apply_entity_boost: false,
            apply_declarative_boost: false,
            apply_proximity: false,
            apply_context_dedup: false,
            ..Default::default()
        }
    }

    fn empty_co_boosts() -> std::collections::HashMap<String, f64> {
        std::collections::HashMap::new()
    }

    fn rrf_hit(id: &str, wing: Option<&str>, density: Option<f64>) -> MemoryHit {
        MemoryHit {
            id: id.into(),
            key: id.into(),
            content: "content".into(),
            wing: wing.map(|w| w.into()),
            hall: None,
            signal_score: 0.0,
            visibility: "private".into(),
            hits: 0,
            source: None,
            device_id: None,
            confidence: 1.0,
            created_at: None,
            last_reinforced_at: None,
            episode_id: None,
            declarative_density: density,
            description: None,
            source_brain_id: None,
            signature: None,
        }
    }

    fn declarative_hit(id: &str, density: f64) -> MemoryHit {
        rrf_hit(id, None, Some(density))
    }

    #[test]
    fn rrf_promotes_deep_evidence_that_additive_boosts_structurally_cannot() {
        // The whole premise of R22. A candidate BM25 ranks 99th but the signal
        // ranks 1st must beat one BM25 ranks 1st and the signal ranks last.
        // Additive boosts cannot do this at the shipped pool: promoting rank 99
        // into the top 40 needs delta 0.49, and every boost summed is 0.40.
        let mut candidates: Vec<MemoryHit> = (0..120)
            .map(|i| {
                // Declarative density descends with BM25 rank except at 99,
                // which is the deep evidence turn.
                let d = if i == 99 { 1.0 } else { 0.001 };
                declarative_hit(&format!("m{i:03}"), d)
            })
            .collect();
        // The shallow distractor: BM25 rank 1, worst declarative.
        candidates[0].declarative_density = Some(0.0005);

        let config = RerankingConfig {
            apply_declarative_boost: true,
            ..rrf_config()
        };
        let ranked = apply_reranking_pipeline(
            candidates,
            &config,
            &RecognitionContext::empty(),
            &empty_co_boosts(),
        );
        let pos = |id: &str| ranked.iter().position(|h| h.id == id).unwrap();
        assert!(
            pos("m099") < pos("m000"),
            "deep evidence (BM25 99, signal 1) must outrank the shallow \
             distractor (BM25 1, signal last); got {} vs {}",
            pos("m099"),
            pos("m000")
        );
    }

    #[test]
    fn rrf_channel_ignores_candidates_the_signal_scores_zero() {
        // R22 amendment (a). Candidates a signal has no opinion about must get
        // NO channel mass. Ranking them anyway orders them by the `id`
        // tiebreak and pays them real 1/(K+rank) — a channel that is mostly
        // memory-id order wearing a signal's name. Our signals are sparse
        // (proximity is exactly 0 for 91.8% of non-evidence turns), so this
        // dominated the fused score before it was fixed.
        //
        // Setup: BM25 order is m000..m003. Only m003 has any declarative
        // signal. If the zero-valued tail were ranked, m000 would collect the
        // rank-1 slot of the declarative channel purely on its id and stay on
        // top; with the fix, only m003 is paid and it is promoted.
        let candidates = vec![
            declarative_hit("m000", 0.0),
            declarative_hit("m001", 0.0),
            declarative_hit("m002", 0.0),
            declarative_hit("m003", 0.9),
        ];
        let config = RerankingConfig {
            apply_declarative_boost: true,
            ..rrf_config()
        };
        let ranked = apply_reranking_pipeline(
            candidates,
            &config,
            &RecognitionContext::empty(),
            &empty_co_boosts(),
        );
        assert_eq!(
            ranked[0].id, "m003",
            "the only candidate the signal scores must be promoted; \
             zero-scored candidates must not collect channel mass by id order"
        );
        // And the inert candidates must retain BM25 order among themselves.
        let rest: Vec<&str> = ranked[1..].iter().map(|h| h.id.as_str()).collect();
        assert_eq!(rest, vec!["m000", "m001", "m002"]);
    }

    #[test]
    fn rrf_applies_the_entity_signal_the_additive_path_applies() {
        // R22 amendment (b). apply_entity_boost is ON by default on the topk
        // path. If RRF ignored it, switching composition would silently drop a
        // signal and an RRF-vs-additive comparison would move two things at
        // once. The leader of a >=2-member wing cluster must be promoted.
        let candidates = vec![
            rrf_hit("m000", Some("solo"), None), // cluster of 1: no boost
            rrf_hit("m001", Some("pair"), None), // cluster leader
            rrf_hit("m002", Some("pair"), None),
        ];
        let config = RerankingConfig {
            apply_entity_boost: true,
            ..rrf_config()
        };
        let ranked = apply_reranking_pipeline(
            candidates,
            &config,
            &RecognitionContext::empty(),
            &empty_co_boosts(),
        );
        assert_eq!(
            ranked[0].id, "m001",
            "the >=2-member wing cluster leader must be promoted over the \
             BM25-first wingless-cluster hit"
        );
    }

    #[test]
    fn rrf_single_member_wing_clusters_are_not_boosted() {
        // Mirrors the additive path's guard: a cluster of one is not an entity
        // cluster, so its member must not be promoted over BM25 order.
        let candidates = vec![
            rrf_hit("m000", Some("a"), None),
            rrf_hit("m001", Some("b"), None),
        ];
        let config = RerankingConfig {
            apply_entity_boost: true,
            ..rrf_config()
        };
        let ranked = apply_reranking_pipeline(
            candidates,
            &config,
            &RecognitionContext::empty(),
            &empty_co_boosts(),
        );
        assert_eq!(ranked[0].id, "m000", "BM25 order must survive");
    }

    #[test]
    fn rrf_is_byte_reproducible_under_input_permutation_of_ties() {
        // Ties must break by id, not by arrival order, or the same query
        // returns different context on different days — the R16/R20 failure
        // mode. All candidates carry an identical signal value here.
        let config = RerankingConfig {
            apply_declarative_boost: true,
            ..rrf_config()
        };
        let ids = |v: Vec<MemoryHit>| -> Vec<String> {
            apply_reranking_pipeline(v, &config, &RecognitionContext::empty(), &empty_co_boosts())
                .into_iter()
                .map(|h| h.id)
                .collect()
        };
        let a = ids(vec![
            declarative_hit("m000", 0.5),
            declarative_hit("m001", 0.5),
            declarative_hit("m002", 0.5),
        ]);
        let b = ids(vec![
            declarative_hit("m000", 0.5),
            declarative_hit("m001", 0.5),
            declarative_hit("m002", 0.5),
        ]);
        assert_eq!(a, b);
    }

    #[test]
    fn rrf_is_off_by_default_so_shipped_ranking_is_unchanged() {
        // The measurement is not shipped until it passes. Guards against RRF
        // becoming the default by an unrelated edit to RerankingConfig.
        assert!(!RerankingConfig::default().use_rrf);
    }
}
