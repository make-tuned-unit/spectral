//! Scoring: rarity-weighted evidence (REM) + global echo (MINERVA 2).
//!
//! REM's insight: the diagnostic value of a matched feature is its rarity —
//! matching "exit-137~OOMKilled" in one memory of a thousand is strong
//! evidence of "old"; matching "weekly~report" that occurs everywhere is
//! weak. Evidence weight = ln(enrolled / doc_frequency), summed per trace.
//!
//! MINERVA 2's insight: familiarity is a property of the whole memory, not
//! one trace — echo intensity is the sum of *cubed* similarities to every
//! stored trace, so many weak resonances stay quiet while one strong match
//! rings. We normalize per-trace coverage to [0,1] and cube it.

use crate::store::FeatureMatch;
use crate::{Evidence, RecognitionResult, StimulusPrints, TraceMatch, Verdict};
use std::collections::{BTreeMap, HashMap};

/// A MinHash lexical match: a candidate memory and the shingle-set
/// **containment** of the stimulus in it (fraction of the probe's shingles the
/// candidate contains — high for a partial/degraded re-encounter).
#[derive(Debug, Clone)]
pub struct MinHashMatch {
    pub memory_id: String,
    pub similarity: f64,
}

/// Thresholds and weights for verdict formation.
#[derive(Debug, Clone)]
pub struct ScoreConfig {
    /// Minimum coverage (fraction of stimulus fingerprints matched by one
    /// trace) for a `Recognized` verdict.
    pub recognize_coverage: f64,
    /// Minimum rarity-weighted score for a `Recognized` verdict (guards
    /// against tiny stimuli where coverage is trivially high).
    pub recognize_min_score: f64,
    /// Minimum normalized familiarity for an identity-bearing `Recognized`
    /// verdict. Absolute evidence alone can be high for a same-template but
    /// different event; this gate reserves identity for probes whose matched
    /// evidence covers enough of the stimulus. Lower-confidence echoes remain
    /// `Familiar` rather than being discarded as novel.
    pub recognize_min_familiarity: f64,
    /// Lead margin: best trace must exceed runner-up's score by this factor
    /// to be `Recognized` (ACR's θ+δ margin rule; prevents flapping between
    /// two similar traces).
    pub recognize_margin: f64,
    /// Familiarity floor for a `Familiar` verdict (coverage channel — the
    /// normalized, scale-independent arm).
    pub familiar_floor: f64,
    /// Similarity floor for a `Familiar` verdict via the MinHash channel.
    /// Decoupled from `familiar_floor`: raw token overlap between
    /// same-domain short texts trivially reaches ~0.10 by chance, so the
    /// similarity arm needs a higher bar than normalized coverage
    /// (measured: 99.3% false-familiar on the public R1 negatives under a
    /// shared 0.10 floor — see recognition-verdict-calibration-prereg).
    pub familiar_min_similarity: f64,
    /// Alternative Familiar path: best-trace rarity-weighted score at or
    /// above this triggers Familiar even at low coverage (REM: a couple of
    /// very rare matched anchors are strong evidence despite covering
    /// little of the stimulus).
    pub familiar_min_score: f64,
    /// Minimum independent matched features (pair + gram hits) for the
    /// Familiar-by-score path. Rarity weights grow as ln(enrolled/df), so at
    /// large enrollment a SINGLE chance collision clears any constant score
    /// threshold; requiring two independent features makes the path
    /// scale-robust without touching the scalar.
    pub familiar_min_features: usize,
    /// Winnowed-gram hits weigh this multiple of an equally-rare pair hit
    /// (verbatim runs are stronger identity evidence than co-occurrence).
    pub gram_weight: f64,
    /// Maximum evidence rows returned (strongest first).
    pub max_evidence: usize,
    /// Maximum candidate traces returned.
    pub max_traces: usize,
    /// R42: when the plain lead margin fails, decide it again on **exclusive**
    /// evidence — the features matched by one of the top two candidates and
    /// not the other.
    ///
    /// Two memories that share a template (`Started working in project X`,
    /// `Navigated to <url>`) accumulate nearly all of their score from
    /// features they both match, so their totals tie and the margin rule
    /// cannot see the URL or id that actually distinguishes them. Measured on
    /// the real brain: 100% of exact-re-encounter misses were lead-margin
    /// failures against a near-duplicate, and 44% of those had distinguishing
    /// evidence available.
    ///
    /// The promotion reuses the existing bars — exclusive evidence must clear
    /// `recognize_margin` relative to the rival's exclusive evidence AND
    /// `recognize_min_score` absolutely — so it introduces no new constant.
    /// Byte-identical candidates have zero exclusive evidence and are never
    /// promoted, which is the correct outcome: nothing in the content can
    /// choose between them.
    pub discriminative_margin: bool,
}

impl Default for ScoreConfig {
    fn default() -> Self {
        Self {
            recognize_coverage: 0.35,
            recognize_min_score: 3.0,
            recognize_min_familiarity: 0.60,
            recognize_margin: 1.5,
            familiar_floor: 0.10,
            familiar_min_similarity: 0.20,
            familiar_min_score: 2.5,
            familiar_min_features: 2,
            gram_weight: 2.0,
            max_evidence: 12,
            max_traces: 5,
            discriminative_margin: false,
        }
    }
}

#[derive(Default)]
struct Accum {
    containment: f64,
    score: f64,
    pair_hits: usize,
    gram_hits: usize,
}

/// Rarity weight for a feature: ln((enrolled + 1) / doc_frequency).
/// +1 smooths the tiny-corpus case; df >= 1 whenever a match exists.
fn rarity(enrolled: usize, df: usize) -> f64 {
    (((enrolled + 1) as f64) / (df.max(1) as f64)).ln().max(0.1)
}

/// A view into one posting. The ordinary path borrows a memory ID,
/// while the prepared path carries its slot in the sorted scope.
pub(crate) struct FeatureHit<'a, Id> {
    pub id: Id,
    pub hash: u64,
    pub gram: bool,
    pub label: &'a str,
    pub weight: f64,
}

pub(crate) fn weight(enrolled: usize, df: usize, gram: bool, config: &ScoreConfig) -> f64 {
    let base = rarity(enrolled, df);
    if gram {
        base * config.gram_weight
    } else {
        base
    }
}

/// Rarity-weighted evidence each of two candidates matched that the other did
/// NOT (R42). Keyed by `(hash, is_gram)` so the same hash appearing as both a
/// pair and a gram feature stays distinct; a feature matched more than once by
/// the same memory counts once, at its weight.
///
/// The MinHash channel is deliberately excluded: containment is a
/// whole-document similarity, not a feature, so "exclusive" is undefined for
/// it — and it is precisely the channel that near-duplicates share.
fn exclusive_evidence<'a, Id: Eq>(
    features: impl Iterator<Item = FeatureHit<'a, Id>>,
    best: Id,
    runner: Id,
) -> (f64, f64) {
    // Fix the summation order even for the last bit of a threshold tie.
    // Presence and weight are separate, since a gram can have zero weight.
    let mut by_feature = BTreeMap::new();
    for m in features {
        let i = if m.id == best {
            0
        } else if m.id == runner {
            1
        } else {
            continue;
        };
        let weights = by_feature.entry((m.hash, m.gram)).or_insert([None; 2]);
        let w = weights[i].get_or_insert(0.0_f64);
        *w = w.max(m.weight);
    }
    let mut scores = (0.0, 0.0);
    for weights in by_feature.values() {
        match weights {
            [Some(w), None] => scores.0 += w,
            [None, Some(w)] => scores.1 += w,
            _ => {}
        }
    }
    scores
}

// Keep the runner-up for the margin even when the caller requests fewer
// traces. Both comparators include deterministic tie breaks.
fn keep_strongest<T>(rows: &mut Vec<T>, k: usize, cmp: impl Fn(&T, &T) -> std::cmp::Ordering) {
    if rows.len() > k {
        rows.select_nth_unstable_by(k, &cmp);
        rows.truncate(k);
    }
    rows.sort_unstable_by(cmp);
}

// A common shingle can reach thousands of traces. Format its label only
// for returned evidence or an actual tie against a different label.
#[derive(Clone, Copy)]
enum Feature<'a> {
    Stored(&'a str),
    Containment(f64),
}

impl<'a> Feature<'a> {
    fn label(self) -> std::borrow::Cow<'a, str> {
        match self {
            Self::Stored(s) => s.into(),
            Self::Containment(fraction) => format!("minhash: containment {fraction:.2}").into(),
        }
    }

    fn cmp_label(self, other: Self) -> std::cmp::Ordering {
        match (self, other) {
            (Self::Stored(a), Self::Stored(b)) => a.cmp(b),
            (Self::Containment(a), Self::Containment(b)) if a.to_bits() == b.to_bits() => {
                std::cmp::Ordering::Equal
            }
            _ => self.label().cmp(&other.label()),
        }
    }
}

/// Score candidates and form a verdict.
///
/// `minhash_matches` are the shingle-containment channel (candidate memory +
/// containment of the stimulus in it); `minhash_weight` scales a full
/// (containment 1.0) match relative to a maximally-rare pair hit, and
/// `min_similarity` gates evidence. Pass an empty slice / `minhash_weight =
/// 0.0` to run the legacy pair+gram-only engine.
#[allow(clippy::too_many_arguments)]
pub fn score_candidates(
    prints: &StimulusPrints,
    pair_matches: &[FeatureMatch],
    gram_matches: &[FeatureMatch],
    minhash_matches: &[MinHashMatch],
    enrolled: usize,
    config: &ScoreConfig,
    minhash_weight: f64,
    min_similarity: f64,
) -> RecognitionResult {
    let features = [(pair_matches, false), (gram_matches, true)]
        .into_iter()
        .flat_map(|(rows, gram)| {
            rows.iter().map(move |m| FeatureHit {
                id: m.memory_id.as_str(),
                hash: m.hash,
                gram,
                label: &m.label,
                weight: weight(enrolled, m.doc_frequency, gram, config),
            })
        });
    score_hits(
        prints,
        features,
        minhash_matches
            .iter()
            .map(|m| (m.memory_id.as_str(), m.similarity)),
        |id| id.to_owned(),
        enrolled,
        config,
        minhash_weight,
        min_similarity,
    )
}

/// One scorer for both ID types. Their order must equal the byte ordering
/// of the original IDs, for the margin, trace ties and evidence ties.
#[allow(clippy::too_many_arguments)]
pub(crate) fn score_hits<'a, Id: Copy + Ord + std::hash::Hash>(
    prints: &StimulusPrints,
    features: impl Clone + Iterator<Item = FeatureHit<'a, Id>>,
    similarities: impl Iterator<Item = (Id, f64)>,
    resolve: impl Fn(Id) -> String,
    enrolled: usize,
    config: &ScoreConfig,
    minhash_weight: f64,
    min_similarity: f64,
) -> RecognitionResult {
    let stimulus_features = prints.pair_hashes.len() + prints.gram_hashes.len();
    let mut acc: HashMap<Id, Accum> = HashMap::new();
    let mut ranked = Vec::new();
    let order = |a: &(f64, Feature<'_>, Id), b: &(f64, Feature<'_>, Id)| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.1.cmp_label(b.1))
            .then_with(|| a.2.cmp(&b.2))
    };
    // Limiting the audit trail must never prune the score or its runner-up.
    // Discard only entries already beaten by k others in the total order.
    let k = config.max_evidence;
    let mut record = |weight, label: Feature<'a>, id| {
        if k != 0 {
            ranked.push((weight, label, id));
            if ranked.len() >= k.saturating_mul(4).max(128) {
                ranked.select_nth_unstable_by(k, order);
                ranked.truncate(k);
            }
        }
    };
    for m in features.clone() {
        let a = acc.entry(m.id).or_default();
        a.score += m.weight;
        if m.gram {
            a.gram_hits += 1;
        } else {
            a.pair_hits += 1;
        }
        record(m.weight, Feature::Stored(m.label), m.id);
    }

    // Shingle containment is evidence for this candidate only. The
    // maximum can establish familiarity, but cannot identify a rival.
    let rarity_unit = rarity(enrolled, 1);
    let mut best_similarity = 0.0f64;
    if minhash_weight > 0.0 {
        for (id, similarity) in similarities {
            if crate::minhash::ignored(similarity, min_similarity) {
                continue;
            }
            best_similarity = best_similarity.max(similarity);
            let w = similarity * minhash_weight * rarity_unit;
            let a = acc.entry(id).or_default();
            a.containment = a.containment.max(similarity);
            a.score += w;
            record(w, Feature::Containment(similarity), id);
        }
    }

    // Select before cloning IDs or calculating coverage for discarded traces.
    let mut strongest: Vec<_> = acc.iter().map(|(&id, a)| (id, a)).collect();
    keep_strongest(
        &mut strongest,
        config.max_traces.max(2),
        |(a_id, a), (b_id, b)| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a_id.cmp(b_id))
        },
    );
    let winner_containment = strongest.first().map_or(0.0, |(_, a)| a.containment);
    let leaders = strongest
        .first()
        .zip(strongest.get(1))
        .map(|(a, b)| (a.0, b.0));
    let mut traces: Vec<TraceMatch> = strongest
        .into_iter()
        .map(|(id, a)| TraceMatch {
            memory_id: resolve(id),
            score: a.score,
            pair_hits: a.pair_hits,
            gram_hits: a.gram_hits,
            coverage: if stimulus_features > 0 {
                // Distinct feature hits capped at stimulus feature count —
                // a trace can't cover more than the stimulus has.
                ((a.pair_hits + a.gram_hits) as f64 / stimulus_features as f64).min(1.0)
            } else {
                0.0
            },
        })
        .collect();
    // Familiarity = best-trace rarity-weighted coverage: matched evidence
    // weight over the stimulus's total POTENTIAL evidence weight, where an
    // unmatched feature counts at maximum rarity (df=1). A degraded true
    // re-encounter matches most of its rare features -> near 1; a topical
    // near-miss matches a few common features out of many -> near 0.
    // (REM's likelihood structure with MINERVA's whole-memory framing.)
    let max_weight = rarity(enrolled, 1);
    let n_pair = prints.pair_hashes.len() as f64;
    let n_gram = prints.gram_hashes.len() as f64;
    let total_potential = max_weight * (n_pair + config.gram_weight * n_gram);
    // NOTE on scalar scope (measured, 2026-07-02): coverage familiarity
    // separates DEGRADED re-encounters cleanly (AUC 0.95 on real data) but
    // NOT paraphrases (AUC ~0.55) — paraphrases share few features with
    // their source. Blending in absolute evidence (score/(score+k)) was
    // tried and REJECTED: it lifted topical negatives more than paraphrase
    // positives (degraded AUC fell to 0.83, paraphrase gained 0.02).
    // Paraphrase handling lives at the VERDICT level, where it works: only
    // 1.1% of paraphrases read as Novel via the familiar_min_score path.
    // Downstream consumers should branch on `verdict`, not threshold this
    // scalar across families.
    let coverage_familiarity = traces
        .first()
        .map(|t| {
            if total_potential > 0.0 {
                (t.score / total_potential).min(1.0)
            } else {
                0.0
            }
        })
        .unwrap_or(0.0);
    // Fuse the coverage-based scalar with the MinHash lexical scalar by taking
    // the stronger channel: a true re-encounter reads high on at least one
    // (geometric coverage OR token-set overlap), while a topical near-miss
    // reads low on both. MinHash is a normalized [0,1] similarity (not the
    // rejected absolute-evidence blend), and is the sharper lexical
    // discriminator (RECOGNITION_BASELINE: AUC ~0.998 vs peak-pair ~0.941).
    // A strong fragment of B can signal familiarity but cannot identify A.
    // Even the scalar reported for a named winner must be its own evidence.
    let winner_familiarity = coverage_familiarity.max(winner_containment);

    let (verdict, odds_of_old) = match traces.first() {
        None => (Verdict::Novel, 0.0),
        Some(best) => {
            let runner_up = traces.get(1).map(|t| t.score).unwrap_or(0.0);
            let clear_lead = best.score >= runner_up * config.recognize_margin
                || (config.discriminative_margin
                    && match leaders {
                        // No rival: the plain rule already decided.
                        None => false,
                        Some((leader, rival)) => {
                            let (excl_best, excl_rival) =
                                exclusive_evidence(features, leader, rival);
                            excl_best >= config.recognize_min_score
                                && excl_best >= excl_rival * config.recognize_margin
                        }
                    });
            if best.coverage >= config.recognize_coverage
                && best.score >= config.recognize_min_score
                && winner_familiarity >= config.recognize_min_familiarity
                && clear_lead
            {
                (
                    Verdict::Recognized {
                        memory_id: best.memory_id.clone(),
                    },
                    best.score,
                )
            } else {
                // Familiar requires scale-robust evidence (see prereg
                // recognition-verdict-calibration-2026-07-29):
                // - coverage channel: normalized, scale-independent — floor
                //   unchanged;
                // - similarity channel: raw token overlap needs a higher bar
                //   than coverage (0.10 is chance-level between same-domain
                //   short texts);
                // - by-score channel: rarity weights grow with ln(enrolled),
                //   so the absolute threshold additionally requires at least
                //   `familiar_min_features` independent matched features — a
                //   single chance collision no longer suffices at scale.
                let features = best.pair_hits + best.gram_hits;
                let by_coverage = coverage_familiarity >= config.familiar_floor;
                let by_similarity = best_similarity >= config.familiar_min_similarity;
                let by_score = best.score >= config.familiar_min_score
                    && features >= config.familiar_min_features;
                if by_coverage || by_similarity || by_score {
                    (Verdict::Familiar, best.score)
                } else {
                    (Verdict::Novel, best.score)
                }
            }
        }
    };

    let familiarity = if matches!(verdict, Verdict::Recognized { .. }) {
        winner_familiarity
    } else {
        coverage_familiarity.max(best_similarity)
    };

    // Keep the original total ordering, including ties across memories.
    keep_strongest(&mut ranked, k, order);
    let evidence = ranked
        .into_iter()
        .map(|(weight, feature, id)| Evidence {
            weight,
            feature: feature.label().into_owned(),
            memory_id: resolve(id),
        })
        .collect();
    traces.truncate(config.max_traces);

    RecognitionResult {
        verdict,
        conflict: None,
        familiarity,
        odds_of_old,
        novelty: 1.0 - familiarity,
        traces,
        evidence,
        stimulus_peaks: prints.peaks.len(),
        stimulus_pairs: prints.pair_hashes.len(),
        insufficient_features: stimulus_features == 0
            && (minhash_weight <= 0.0 || prints.token_count == 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RecognitionConfig;

    fn fm(hash: u64, id: &str, label: &str, df: usize) -> FeatureMatch {
        FeatureMatch {
            hash,
            memory_id: id.into(),
            label: label.into(),
            doc_frequency: df,
        }
    }

    fn prints_with(n_pairs: usize) -> StimulusPrints {
        let cfg = RecognitionConfig::default();
        let mut content = String::new();
        for i in 0..(n_pairs + 2) {
            content.push_str(&format!("uniqueword{i} "));
        }
        let mut p = crate::fingerprint_stimulus(&content, &cfg);
        p.pair_hashes.truncate(n_pairs);
        p.gram_hashes.clear();
        p
    }

    #[test]
    fn rare_matches_outweigh_common_ones() {
        let prints = prints_with(10);
        // Trace A: 2 rare features. Trace B: 3 very common features.
        let pair_matches = vec![
            fm(1, "a", "pair: rare1", 1),
            fm(2, "a", "pair: rare2", 1),
            fm(3, "b", "pair: common1", 90),
            fm(4, "b", "pair: common2", 90),
            fm(5, "b", "pair: common3", 90),
        ];
        let r = score_candidates(
            &prints,
            &pair_matches,
            &[],
            &[],
            100,
            &ScoreConfig::default(),
            0.0,
            0.0,
        );
        assert_eq!(r.traces[0].memory_id, "a", "rarity must beat raw count");
    }

    /// R42: two candidates sharing most of their evidence tie on TOTALS, so
    /// the plain margin refuses identity — but one of them has strictly more
    /// evidence the other lacks. With `discriminative_margin` on, that
    /// exclusive evidence decides, and it must clear the SAME two bars
    /// (`recognize_margin` relative, `recognize_min_score` absolute).
    #[test]
    fn discriminative_margin_decides_on_exclusive_evidence() {
        let prints = prints_with(24);
        let mut matches = Vec::new();
        // 20 shared features: both candidates match them, so they cancel.
        for h in 0..20u64 {
            matches.push(fm(h, "a", "pair: shared", 3));
            matches.push(fm(h, "b", "pair: shared", 3));
        }
        // Exclusive: two rare features for `a`, one for `b`.
        matches.push(fm(100, "a", "pair: only-a-1", 1));
        matches.push(fm(101, "a", "pair: only-a-2", 1));
        matches.push(fm(102, "b", "pair: only-b-1", 1));

        let baseline = score_candidates(
            &prints,
            &matches,
            &[],
            &[],
            1000,
            &ScoreConfig::default(),
            0.0,
            0.0,
        );
        assert_eq!(baseline.traces[0].memory_id, "a");
        assert!(
            matches!(baseline.verdict, Verdict::Familiar),
            "precondition: shared evidence must sink the totals below the {}x margin, got {:?}",
            ScoreConfig::default().recognize_margin,
            baseline.verdict
        );

        let cfg = ScoreConfig {
            discriminative_margin: true,
            ..ScoreConfig::default()
        };
        let promoted = score_candidates(&prints, &matches, &[], &[], 1000, &cfg, 0.0, 0.0);
        assert_eq!(
            promoted.verdict,
            Verdict::Recognized {
                memory_id: "a".to_string()
            },
            "exclusive evidence 2 rare vs 1 rare should clear both bars"
        );
    }

    /// A gram carries `gram_weight` times a pair of equal rarity, and that
    /// multiplication decides promotions near the bar.
    ///
    /// Chosen so the three arithmetic readings disagree: best's only exclusive
    /// feature is a GRAM at df 50 (rarity 2.997), rival's is a PAIR at df 30
    /// (rarity 3.508, so the bar is 5.261). Multiplying gives 5.993 and
    /// promotes; adding gives 4.997 and does not; dividing gives 1.498 and does
    /// not. A test built on round numbers would have let two of the three pass.
    #[test]
    fn a_gram_is_weighted_not_merely_counted_in_exclusive_evidence() {
        let prints = prints_with(24);
        let mut pairs = Vec::new();
        let mut grams = Vec::new();
        for h in 0..20u64 {
            pairs.push(fm(h, "a", "pair: shared", 3));
            pairs.push(fm(h, "b", "pair: shared", 3));
        }
        grams.push(fm(100, "a", "run: only-a", 50));
        pairs.push(fm(101, "b", "pair: only-b", 30));

        let cfg = ScoreConfig {
            discriminative_margin: true,
            ..ScoreConfig::default()
        };
        let r = score_candidates(&prints, &pairs, &grams, &[], 1000, &cfg, 0.0, 0.0);
        assert_eq!(
            r.verdict,
            Verdict::Recognized {
                memory_id: "a".to_string()
            },
            "the exclusive gram must be weighted by gram_weight, not counted flat"
        );
    }

    /// The exclusive lead is a MULTIPLE of the rival's, not a margin added to
    /// it — and a candidate that leads by less than the factor stays Familiar.
    ///
    /// Rival's exclusive pair is df 18 (rarity 4.018), best's is df 3 (5.810).
    /// The bar is 4.018 x 1.5 = 6.028, so best falls short and must NOT be
    /// promoted. Reading the operator as `+` gives a bar of 5.518 and reading
    /// it as `/` gives 2.679 — both would promote. This is the case that says
    /// the rule is a ratio.
    #[test]
    fn an_exclusive_lead_below_the_margin_factor_does_not_promote() {
        let prints = prints_with(24);
        let mut matches = Vec::new();
        for h in 0..20u64 {
            matches.push(fm(h, "a", "pair: shared", 3));
            matches.push(fm(h, "b", "pair: shared", 3));
        }
        matches.push(fm(100, "a", "pair: only-a", 3));
        matches.push(fm(101, "b", "pair: only-b", 18));

        let cfg = ScoreConfig {
            discriminative_margin: true,
            ..ScoreConfig::default()
        };
        let r = score_candidates(&prints, &matches, &[], &[], 1000, &cfg, 0.0, 0.0);
        assert_eq!(
            r.traces[0].memory_id, "a",
            "precondition: a still leads on totals"
        );
        assert!(
            matches!(r.verdict, Verdict::Familiar),
            "a lead of 1.45x must not clear a 1.5x bar, got {:?}",
            r.verdict
        );
    }

    /// R42 safety property: candidates whose evidence is IDENTICAL have zero
    /// exclusive evidence, so the rule must not fire — it can only break a tie
    /// the content actually distinguishes, never invent one.
    #[test]
    fn discriminative_margin_cannot_promote_identical_evidence() {
        let prints = prints_with(24);
        let mut matches = Vec::new();
        for h in 0..20u64 {
            matches.push(fm(h, "a", "pair: shared", 3));
            matches.push(fm(h, "b", "pair: shared", 3));
        }
        let cfg = ScoreConfig {
            discriminative_margin: true,
            ..ScoreConfig::default()
        };
        let r = score_candidates(&prints, &matches, &[], &[], 1000, &cfg, 0.0, 0.0);
        assert!(
            matches!(r.verdict, Verdict::Familiar),
            "identical evidence must stay Familiar, got {:?}",
            r.verdict
        );
    }

    /// A single exclusive feature must not be enough: the absolute bar
    /// (`recognize_min_score`) still applies to exclusive evidence, so a lone
    /// chance match cannot name an identity.
    #[test]
    fn discriminative_margin_respects_the_absolute_bar() {
        let prints = prints_with(24);
        let mut matches = Vec::new();
        for h in 0..20u64 {
            matches.push(fm(h, "a", "pair: shared", 3));
            matches.push(fm(h, "b", "pair: shared", 3));
        }
        // `a`'s only exclusive feature is COMMON (df 900): weight ~0.1, far
        // below recognize_min_score. `b` has none at all, so the relative bar
        // is trivially met — only the absolute bar can refuse this.
        matches.push(fm(100, "a", "pair: only-a-but-common", 900));
        let cfg = ScoreConfig {
            discriminative_margin: true,
            ..ScoreConfig::default()
        };
        let r = score_candidates(&prints, &matches, &[], &[], 1000, &cfg, 0.0, 0.0);
        assert!(
            matches!(r.verdict, Verdict::Familiar),
            "one common exclusive feature must not name an identity, got {:?}",
            r.verdict
        );
    }

    #[test]
    fn margin_rule_blocks_ambiguous_recognition() {
        let prints = prints_with(10);
        // Two traces with nearly identical strong evidence — must NOT
        // produce Recognized (ACR anti-flapping).
        let pair_matches: Vec<FeatureMatch> = (0..8)
            .flat_map(|i| {
                vec![
                    fm(i, "a", &format!("pair: f{i}"), 1),
                    fm(i + 100, "b", &format!("pair: g{i}"), 1),
                ]
            })
            .collect();
        let r = score_candidates(
            &prints,
            &pair_matches,
            &[],
            &[],
            100,
            &ScoreConfig::default(),
            0.0,
            0.0,
        );
        assert!(
            !matches!(r.verdict, Verdict::Recognized { .. }),
            "ambiguous dual-match must not lock: {:?}",
            r.verdict
        );
        assert_eq!(r.verdict, Verdict::Familiar);
    }

    #[test]
    fn no_matches_is_novel_with_full_novelty() {
        let prints = prints_with(10);
        let r = score_candidates(
            &prints,
            &[],
            &[],
            &[],
            100,
            &ScoreConfig::default(),
            0.0,
            0.0,
        );
        assert_eq!(r.verdict, Verdict::Novel);
        assert_eq!(r.familiarity, 0.0);
        assert_eq!(r.novelty, 1.0);
    }

    #[test]
    fn gram_hits_weigh_double() {
        let prints = prints_with(10);
        let pair = vec![fm(1, "a", "pair: x", 1)];
        let gram = vec![fm(2, "b", "run: 'x y z'", 1)];
        let r = score_candidates(
            &prints,
            &pair,
            &gram,
            &[],
            100,
            &ScoreConfig::default(),
            0.0,
            0.0,
        );
        let a = r.traces.iter().find(|t| t.memory_id == "a").unwrap();
        let b = r.traces.iter().find(|t| t.memory_id == "b").unwrap();
        assert!(b.score > a.score * 1.9, "gram evidence must weigh ~2x");
    }

    #[test]
    fn absolute_evidence_cannot_claim_identity_at_low_familiarity() {
        let prints = prints_with(10);
        // Four rare matches clear the legacy coverage, score, and margin
        // gates, but cover too little of the probe to establish identity.
        let pair_matches: Vec<FeatureMatch> = (0..4)
            .map(|i| fm(i, "same-template", &format!("pair: f{i}"), 1))
            .collect();
        let r = score_candidates(
            &prints,
            &pair_matches,
            &[],
            &[],
            100,
            &ScoreConfig::default(),
            0.0,
            0.0,
        );
        assert!(r.familiarity < ScoreConfig::default().recognize_min_familiarity);
        assert_eq!(r.verdict, Verdict::Familiar);
    }
}
