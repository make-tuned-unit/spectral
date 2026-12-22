//! Continuous recognition of recurring routines from a stream of cues.
//!
//! Inspired by automatic content recognition, [`StreamTracker`] follows
//! possible positions in stored routines. A cue with a shared topic can
//! seed a path. Topics found in many routines contribute less initial
//! evidence. Following the expected order strengthens the path, while
//! interruptions reduce its score and leave its position unchanged.
//!
//! [`CentroidTracker`] instead compares the accumulated topics and timing
//! of a session. Both trackers emit events only when acquiring, losing or
//! transferring a lock. A lock is a tentative match. Use the original
//! records to verify a specific past event or its continuation.

use std::collections::{BTreeMap, HashMap, HashSet};

/// Four structural fields and four topic slots. See [`cue_similarity`].
pub const CUE_FIELDS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cue(pub [u16; CUE_FIELDS]);

fn bucket16(s: &str) -> u16 {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(s.as_bytes());
    u16::from_be_bytes([d[0], d[1]])
}

impl Cue {
    /// Reuse only the topic slots and length of identical text. Always
    /// supply the actual wing and timing of this independent encounter.
    pub fn in_context(mut self, wing: &str, day_of_week: u8, hour_of_day: u8) -> Self {
        self.0[0] = bucket16(wing);
        self.0[1] = u16::from(day_of_week % 7);
        self.0[2] = u16::from(hour_of_day / 3);
        self
    }
}

/// Field layout: [wing, day_of_week, hour_of_day/3, peak1..peak4,
/// len_bucket]. Work routines recur in TYPE and RHYTHM (same wing, same
/// weekday, similar hour, overlapping topics), not with identical content —
/// so structural fields carry rhythm and peak slots carry topic.
pub fn make_cue(
    wing: &str,
    day_of_week: u8,
    hour_of_day: u8,
    peak_keys: &[&str],
    content_len: usize,
) -> Cue {
    let mut peaks = [0; 4];
    for (slot, key) in peaks.iter_mut().zip(peak_keys) {
        *slot = bucket16(key);
    }
    peaks.sort_unstable();
    let len_bucket = match content_len {
        0..=120 => 0u16,
        121..=400 => 1,
        401..=1200 => 2,
        _ => 3,
    };
    Cue([0, 0, 0, peaks[0], peaks[1], peaks[2], peaks[3], len_bucket]).in_context(
        wing,
        day_of_week,
        hour_of_day,
    )
}

const PEAK_SLOTS: std::ops::Range<usize> = 3..7;
const STRUCTURAL_FIELDS: [usize; 4] = [0, 1, 2, 7];

// Only four slots. Avoid allocating sets and count duplicate peaks once
// both when seeding a new hypothesis and when advancing an existing one.
fn distinct_peaks(cue: &Cue) -> ([u16; 4], usize) {
    let mut values = [0; 4];
    let mut n = 0;
    for &v in &cue.0[PEAK_SLOTS] {
        if v != 0 && !values[..n].contains(&v) {
            values[n] = v;
            n += 1;
        }
    }
    (values, n)
}

fn shared_structure(a: &Cue, b: &Cue) -> usize {
    STRUCTURAL_FIELDS
        .iter()
        .filter(|&&i| a.0[i] == b.0[i])
        .count()
}

/// Similarity: structural fields (wing, dow, hour, len) compared
/// positionally; peak slots compared as SET overlap (Jaccard over nonzero
/// buckets) — the same routine on a different day shares SOME topics, not
/// an identical sorted list. Peaks carry half the total weight.
pub fn cue_similarity(a: &Cue, b: &Cue) -> f64 {
    let (values, n) = distinct_peaks(a);
    let shared = count_shared(&values[..n], b);
    similarity(a, b, n, shared)
}

#[inline]
fn count_shared(peaks: &[u16], reference: &Cue) -> usize {
    peaks
        .iter()
        .filter(|v| reference.0[PEAK_SLOTS].contains(v))
        .count()
}

#[inline]
fn similarity(a: &Cue, b: &Cue, n: usize, shared: usize) -> f64 {
    let structure = shared_structure(a, b) as f64 / STRUCTURAL_FIELDS.len() as f64;
    let union = n + distinct_peaks(b).1 - shared;
    if union == 0 {
        return structure;
    }
    (structure + shared as f64 / union as f64) * 0.5
}

/// A reference segment: a recurring episode's cue sequence.
#[derive(Debug, Clone)]
pub struct Segment {
    pub id: String,
    pub cues: Vec<Cue>,
    /// Dominant wing, for observability and validation.
    pub wing: String,
}

/// Tracker configuration. Defaults tuned on the Permagent ambient replay.
#[derive(Debug, Clone)]
pub struct StreamConfig {
    /// Cue similarity at or above this counts as a match at the expected offset.
    pub match_threshold: f64,
    /// Evidence added on a match (scaled by similarity).
    pub match_bonus: f64,
    /// Evidence removed on a miss.
    pub miss_penalty: f64,
    /// Per-tick multiplicative decay (1-λ): stale evidence fades.
    pub decay: f64,
    /// Seed score for a fresh hypothesis from index lookup.
    pub seed: f64,
    /// Declare lock at or above this accumulated score…
    pub lock_threshold: f64,
    /// …and only when leading the runner-up by this margin (anti-flapping).
    pub lock_margin: f64,
    /// Drop lock after this many consecutive misses (hysteresis).
    pub lost_after_misses: usize,
    /// Prune hypotheses below this floor.
    pub floor: f64,
    /// Minimum shared fields for index candidate generation.
    pub min_shared_fields: usize,
    /// Cap on live hypotheses. If a tie straddles the limit, discard the
    /// entire tied group so enrollment order cannot choose a path.
    pub max_suspects: usize,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            match_threshold: 0.5,
            match_bonus: 1.0,
            miss_penalty: 0.6,
            decay: 0.9,
            seed: 0.3,
            lock_threshold: 2.0,
            lock_margin: 1.4,
            lost_after_misses: 3,
            floor: 0.05,
            min_shared_fields: 3,
            max_suspects: 512,
        }
    }
}

/// Edge-triggered tracker events. A continuing lock emits nothing.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    LockAcquired {
        segment_id: String,
        offset: usize,
        score: f64,
    },
    LockLost {
        segment_id: String,
        /// Offset at which the pattern diverged — "your routine broke here".
        at_offset: usize,
    },
    LockTransferred {
        from: String,
        to: String,
        score: f64,
    },
}

#[derive(Default)]
struct TopicPositions {
    segments: usize,
    positions: Vec<(usize, usize)>,
}

#[derive(Clone, Copy, Default)]
struct Seed<'a> {
    peak: u16,
    positions: &'a [(usize, usize)],
    weight: f64,
}

#[derive(Clone, Copy)]
struct Hypothesis {
    score: f64,
    /// A miss can keep a path alive but cannot confirm a lock.
    matched: bool,
}

type Paths = HashMap<(usize, usize), Hypothesis>;

/// Bound scratch space during a tick as well as the retained paths. A
/// common topic may have many more positions than the tracker can keep.
#[derive(Default)]
struct Candidates {
    paths: Paths,
    discarded: Option<f64>,
    scores: Vec<f64>,
}

impl Candidates {
    fn offer(&mut self, position: (usize, usize), score: f64, matched: bool, limit: usize) {
        // Other peaks may visit the same position later in this tick.
        // Only a strictly stronger offer can restore a discarded path.
        if self.discarded.is_some_and(|cutoff| score <= cutoff) {
            return;
        }
        let candidate = Hypothesis { score, matched };
        let best = self.paths.entry(position).or_insert(candidate);
        if score > best.score || (score == best.score && matched) {
            *best = candidate;
        }
        // Amortize selection across a batch of at most half the live cap.
        if self.paths.len() > limit.saturating_add(limit / 2) {
            self.trim(limit);
        }
    }

    fn trim(&mut self, limit: usize) {
        if self.paths.len() <= limit {
            return;
        }
        self.scores.clear();
        self.scores.extend(self.paths.values().map(|h| h.score));
        let cutoff = *self
            .scores
            .select_nth_unstable_by(limit, |a, b| b.total_cmp(a))
            .1;
        self.paths.retain(|_, h| h.score > cutoff);
        self.discarded = Some(cutoff);
    }
}

/// The ambient recognizer: reference catalog + per-session belief state.
pub struct StreamTracker {
    config: StreamConfig,
    segments: Vec<Segment>,
    /// Topic bucket → reference positions. Time cannot seed a hypothesis.
    index: HashMap<u16, TopicPositions>,
    /// Live hypotheses keyed by (segment_idx, next_expected_offset).
    suspects: Paths,
    /// Alternate two bounded buffers. Keep their storage, never their
    /// contents or the previous tick's cutoff.
    next: Candidates,
    locked: Option<(usize, usize, usize)>, // (segment_idx, offset, consecutive_misses)
}

impl StreamTracker {
    pub fn new(config: StreamConfig) -> Self {
        Self {
            config,
            segments: Vec::new(),
            index: HashMap::new(),
            suspects: HashMap::new(),
            next: Candidates::default(),
            locked: None,
        }
    }

    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    /// Add a reference segment to the catalog.
    pub fn enroll_segment(&mut self, segment: Segment) {
        let seg_idx = self.segments.len();
        for (off, cue) in segment.cues.iter().enumerate() {
            for &v in &cue.0[PEAK_SLOTS] {
                if v == 0 {
                    continue;
                }
                let topic = self.index.entry(v).or_default();
                // Segments are appended in order. Count each one once,
                // including when it repeats a topic at several positions.
                if topic.positions.last().map(|p| p.0) != Some(seg_idx) {
                    topic.segments += 1;
                }
                if topic.positions.last() != Some(&(seg_idx, off)) {
                    topic.positions.push((seg_idx, off));
                }
            }
        }
        self.segments.push(segment);
    }

    /// Feed one ambient cue; returns any edge-triggered events.
    /// Only a match advancing the locked position may continue silently.
    /// A decisive jump to a different passage in the same segment emits
    /// loss of the old position followed by acquisition of the new one.
    pub fn observe(&mut self, cue: &Cue) -> Vec<StreamEvent> {
        let cfg = &self.config;
        let mut events = Vec::new();
        if cfg.max_suspects == 0 {
            return events;
        }

        // Each topic has a single rarity for this entire tick. Order the
        // lists by weight before visiting any positions, at most four.
        let (values, n) = distinct_peaks(cue);
        let peaks = &values[..n];
        let mut seeds = [Seed::default(); 4];
        let mut distinctive = [0; 4];
        let (mut seed_count, mut rare_count) = (0, 0);
        let routines = self.segments.len();
        for &peak in peaks {
            let Some(topic) = self.index.get(&peak) else {
                continue;
            };
            if topic.segments < routines {
                distinctive[rare_count] = peak;
                rare_count += 1;
            }
            let rarity = if routines == 1 {
                1.0
            } else {
                (routines - topic.segments) as f64 / (routines - 1) as f64
            };
            seeds[seed_count] = Seed {
                peak,
                positions: &topic.positions,
                weight: cfg.seed * rarity,
            };
            seed_count += 1;
        }
        let distinctive = &distinctive[..rare_count];
        let seeds = &mut seeds[..seed_count];
        seeds.sort_unstable_by(|a, b| b.weight.total_cmp(&a.weight));

        // 1. Advance existing hypotheses. Each expects the cue at its
        //    offset, with one-cue slack in both directions: real streams
        //    insert noise cues (a Slack ping mid-routine) and reference
        //    segments contain cues a recurrence may skip.
        let next = &mut self.next;
        debug_assert!(next.paths.is_empty());
        next.discarded = None;
        let mut continuation = None;
        for ((seg_idx, expected), hypothesis) in self.suspects.drain() {
            let seg = &self.segments[seg_idx];
            if expected >= seg.cues.len() {
                continue; // walked off the end of the reference
            }
            // (candidate_offset, skip_penalty): exact, skip-one-in-reference.
            let mut best: (f64, usize) = (f64::MIN, expected + 1);
            for (cand, penalty) in [(expected, 0.0), (expected + 1, 0.15)] {
                if cand >= seg.cues.len() {
                    continue;
                }
                let reference = &seg.cues[cand];
                let shared = count_shared(peaks, reference);
                if shared == 0 {
                    continue;
                }
                // During acquisition a skip needs evidence that is not
                // ubiquitous. A common topic can still advance in order.
                if cand != expected
                    && self.locked.is_none()
                    && routines > 1
                    && !distinctive
                        .iter()
                        .any(|v| reference.0[PEAK_SLOTS].contains(v))
                {
                    continue;
                }
                let sim = similarity(cue, reference, n, shared) - penalty;
                if sim > best.0 {
                    best = (sim, cand + 1);
                }
            }
            let (sim, next_off) = best;
            let matched = sim >= cfg.match_threshold;
            let decayed = hypothesis.score * cfg.decay;
            let (off, updated) = if matched {
                (next_off, decayed + cfg.match_bonus * sim)
            } else {
                // Hold position through an interruption.
                (expected, decayed - cfg.miss_penalty)
            };
            if updated > cfg.floor {
                if matched
                    && updated >= cfg.lock_threshold
                    && self
                        .locked
                        .is_some_and(|(seg, pos, _)| (seg, pos) == (seg_idx, expected))
                {
                    continuation = Some((seg_idx, off));
                }
                next.offer((seg_idx, off), updated, matched, cfg.max_suspects);
            }
        }

        // 2. Shared fields depend only on this pair of cues. Its first
        // posting therefore supplies the strongest possible seed. A
        // second shared topic cannot cast a second vote or improve it.
        for (i, seed) in seeds.iter().enumerate() {
            let ceiling = seed.weight * (STRUCTURAL_FIELDS.len() + n) as f64 / CUE_FIELDS as f64;
            for &(seg_idx, off) in seed.positions {
                if next.discarded.is_some_and(|cutoff| ceiling <= cutoff) {
                    break;
                }
                let reference = &self.segments[seg_idx].cues[off];
                if seeds[..i]
                    .iter()
                    .any(|s| reference.0[PEAK_SLOTS].contains(&s.peak))
                {
                    continue;
                }
                let shared = shared_structure(cue, reference) + count_shared(peaks, reference);
                if shared >= cfg.min_shared_fields {
                    let score = seed.weight * shared as f64 / CUE_FIELDS as f64;
                    next.offer((seg_idx, off + 1), score, true, cfg.max_suspects);
                }
            }
        }

        // 3. A discarded competitor still counts against the margin. A
        // held path competes too, but only a fresh match can win.
        next.trim(cfg.max_suspects);
        std::mem::swap(&mut self.suspects, &mut next.paths);
        let top = self
            .suspects
            .iter()
            .max_by(|(ka, a), (kb, b)| {
                a.score
                    .total_cmp(&b.score)
                    .then_with(|| (Some(**ka) == continuation).cmp(&(Some(**kb) == continuation)))
            })
            .filter(|(_, h)| h.matched && h.score >= cfg.lock_threshold)
            .map(|(&key, h)| (key, h.score));
        let leads = |position, score| {
            let runner_up = self
                .suspects
                .iter()
                .filter(|(key, _)| **key != position)
                .map(|(_, h)| h.score)
                .fold(next.discarded.unwrap_or(0.0), f64::max);
            score > runner_up && score >= runner_up * cfg.lock_margin
        };

        // 4. Position matters within a segment. A fresh continuation can
        // break a tie. Every independent acquisition needs a strict lead,
        // including a restart or a jump to another occurrence in a loop.
        match (self.locked, top) {
            (_, Some(((seg, off), _))) if Some((seg, off)) == continuation => {
                self.locked = Some((seg, off, 0));
            }
            (prior, Some(((seg, off), score))) if leads((seg, off), score) => {
                self.locked = Some((seg, off, 0));
                let segment_id = self.segments[seg].id.clone();
                let event = match prior {
                    None => StreamEvent::LockAcquired {
                        segment_id,
                        offset: off,
                        score,
                    },
                    Some((previous, at_offset, _)) if previous == seg => {
                        events.push(StreamEvent::LockLost {
                            segment_id: segment_id.clone(),
                            at_offset,
                        });
                        StreamEvent::LockAcquired {
                            segment_id,
                            offset: off,
                            score,
                        }
                    }
                    Some((previous, _, _)) => StreamEvent::LockTransferred {
                        from: self.segments[previous].id.clone(),
                        to: segment_id,
                        score,
                    },
                };
                events.push(event);
            }
            (Some((seg, off, misses)), _) => {
                if misses + 1 >= cfg.lost_after_misses {
                    events.push(StreamEvent::LockLost {
                        segment_id: self.segments[seg].id.clone(),
                        at_offset: off,
                    });
                    self.locked = None;
                } else {
                    self.locked = Some((seg, off, misses + 1));
                }
            }
            _ => {}
        }
        events
    }

    /// Local segment slot, next expected offset and consecutive misses.
    /// A held position with misses is a prior hypothesis, without fresh
    /// support from the latest observation.
    pub fn current_position(&self) -> Option<(usize, usize, usize)> {
        self.locked
    }

    /// Current lock, if any: (segment_id, offset).
    pub fn current_lock(&self) -> Option<(&str, usize)> {
        self.locked
            .map(|(seg, off, _)| (self.segments[seg].id.as_str(), off))
    }
}

// ── Centroid tracker: coarse routine recognition ────────────────────
//
// Path pursuit assumes the reference PATH replays cue-by-cue — right for
// fine-grained tool-event streams, wrong for coarse ambient memories:
// measured on the real brain, work routines recur as SESSIONS (same
// weekly rhythm, overlapping topic set) with almost no cue-sequential
// structure. This is ACR's other matcher (Sorenson scene centroids)
// promoted to the primary for coarse streams.

/// A reference segment summarized for session-level matching. `wing` is a
/// LABEL for validation only — deliberately excluded from scoring so that
/// recognition is earned from rhythm + topic, not read off a tag.
#[derive(Debug, Clone)]
pub struct Centroid {
    pub segment_id: String,
    pub wing: String,
    pub dow: u16,
    pub hour: u16,
    pub peaks: std::collections::HashSet<u16>,
}

pub fn centroid_of(segment: &Segment) -> Centroid {
    let mut dow_hist = [0usize; 8];
    let mut hour_hist = [0usize; 9];
    let mut peaks = std::collections::HashSet::new();
    for c in &segment.cues {
        dow_hist[(c.0[1] as usize).min(7)] += 1;
        hour_hist[(c.0[2] as usize).min(8)] += 1;
        for v in &c.0[PEAK_SLOTS] {
            if *v != 0 {
                peaks.insert(*v);
            }
        }
    }
    let argmax = |h: &[usize]| {
        h.iter()
            .enumerate()
            .max_by_key(|(_, n)| **n)
            .map(|(i, _)| i as u16)
            .unwrap_or(0)
    };
    Centroid {
        segment_id: segment.id.clone(),
        wing: segment.wing.clone(),
        dow: argmax(&dow_hist),
        hour: argmax(&hour_hist),
        peaks,
    }
}

/// Config for the centroid tracker.
#[derive(Debug, Clone)]
pub struct CentroidConfig {
    /// Lock at or above this score…
    pub lock_threshold: f64,
    /// …when leading the runner-up by this factor.
    pub lock_margin: f64,
    /// Minimum live cues in the running segment before locking.
    pub min_cues: usize,
    /// Weights: day-of-week, hour band, topic overlap.
    pub w_dow: f64,
    pub w_hour: f64,
    pub w_topic: f64,
}

impl Default for CentroidConfig {
    fn default() -> Self {
        Self {
            lock_threshold: 0.35,
            lock_margin: 1.3,
            min_cues: 2,
            w_dow: 0.2,
            w_hour: 0.15,
            w_topic: 0.65,
        }
    }
}

// Unique topics need just one routine ID. Allocate a list only when a
// second routine shares the same topic.
enum TopicRoutines {
    One(usize),
    Many(Vec<usize>),
}

impl TopicRoutines {
    fn add(&mut self, id: usize) {
        match self {
            Self::One(first) => *self = Self::Many(vec![*first, id]),
            Self::Many(ids) => ids.push(id),
        }
    }

    fn ids(&self) -> &[usize] {
        match self {
            Self::One(id) => std::slice::from_ref(id),
            Self::Many(ids) => ids,
        }
    }
}

/// Session-level ambient recognizer. Feed cues plus boundary signals;
/// events are edge-triggered like the path tracker.
pub struct CentroidTracker {
    config: CentroidConfig,
    centroids: Vec<Centroid>,
    /// A topic's posting count is its document frequency. Ordered iteration
    /// makes the sum of each centroid's weights independent of hash seeds.
    topics: BTreeMap<u16, TopicRoutines>,
    calendar: HashMap<(u16, u16), Vec<usize>>,
    totals: Vec<f64>,
    overlap: Vec<f64>,
    active: Vec<usize>,
    live_peaks: HashSet<u16>,
    live_order: Vec<u16>,
    live_weight: f64,
    processed: usize,
    scored_at: Option<(u16, u16)>,
    live_n: usize,
    locked: Option<usize>,
}

impl CentroidTracker {
    pub fn new(config: CentroidConfig) -> Self {
        Self {
            config,
            centroids: Vec::new(),
            topics: BTreeMap::new(),
            calendar: HashMap::new(),
            totals: Vec::new(),
            overlap: Vec::new(),
            active: Vec::new(),
            live_peaks: HashSet::new(),
            live_order: Vec::new(),
            live_weight: 0.0,
            processed: 0,
            scored_at: None,
            live_n: 0,
            locked: None,
        }
    }

    pub fn enroll(&mut self, centroid: Centroid) {
        let id = self.centroids.len();
        for &topic in &centroid.peaks {
            self.topics
                .entry(topic)
                .and_modify(|r| r.add(id))
                .or_insert(TopicRoutines::One(id));
        }
        self.calendar
            .entry((centroid.dow, centroid.hour))
            .or_default()
            .push(id);
        self.centroids.push(centroid);
    }

    fn idf(n: usize, frequency: usize) -> f64 {
        if n == 1 {
            1.0
        } else {
            (n as f64 / frequency.max(1) as f64).ln()
        }
    }

    fn clear_overlap(&mut self) {
        for i in self.active.drain(..) {
            self.overlap[i] = 0.0;
        }
        self.live_weight = 0.0;
        self.processed = 0;
        self.scored_at = None;
    }

    fn update_overlap(&mut self) {
        let n = self.centroids.len();
        if self.totals.len() != n {
            // Enrollment is append-only. A change alters every IDF, including
            // the weight of cues already observed in the current session.
            // Rebuild once per batch of enrollments, then replay those cues.
            self.clear_overlap();
            self.overlap.resize(n, 0.0);
            self.totals.clear();
            self.totals.resize(n, 0.0);
            for ids in self.topics.values().map(TopicRoutines::ids) {
                let weight = Self::idf(n, ids.len());
                for &id in ids {
                    self.totals[id] += weight;
                }
            }
        }
        for topic in &self.live_order[self.processed..] {
            let ids = self.topics.get(topic).map_or(&[][..], TopicRoutines::ids);
            let weight = Self::idf(n, ids.len());
            // Unseen topics still dilute containment. A ubiquitous topic
            // contributes zero to every score and need not visit its list.
            self.live_weight += weight;
            if weight == 0.0 {
                continue;
            }
            for &id in ids {
                if self.overlap[id] == 0.0 {
                    self.active.push(id);
                }
                self.overlap[id] += weight;
            }
        }
        self.processed = self.live_order.len();
    }

    fn winner(&self, cue: &Cue) -> Option<(usize, f64)> {
        if self.active.is_empty() {
            return None;
        }
        let cfg = &self.config;
        let mut best = (usize::MAX, f64::NEG_INFINITY);
        let mut runner = f64::NEG_INFINITY;
        // Unmatched routines still compete on timing. Within one day/hour
        // bucket their scores are identical, so at most two can affect the
        // leading pair. Evaluate every routine with positive topic evidence.
        let timing_only = self.calendar.values().flat_map(|ids| {
            ids.iter()
                .copied()
                .filter(|&i| self.overlap[i] == 0.0)
                .take(2)
        });
        for i in self.active.iter().copied().chain(timing_only) {
            let c = &self.centroids[i];
            let dow = if c.dow == cue.0[1] { cfg.w_dow } else { 0.0 };
            let hour = if c.hour.abs_diff(cue.0[2]) <= 1 {
                cfg.w_hour
            } else {
                0.0
            };
            // Rarity-weighted containment with the original size penalty
            // for broad centroids whose topics the session hasn't covered.
            let shared = self.overlap[i];
            let uncovered = (self.totals[i] - shared).max(0.0);
            let topic = shared / (self.live_weight + 0.15 * uncovered);
            let score = dow + hour + cfg.w_topic * topic;
            // Stable score order, with the earlier enrollment first on ties.
            if best.0 == usize::MAX
                || score
                    .total_cmp(&best.1)
                    .then_with(|| best.0.cmp(&i))
                    .is_gt()
            {
                runner = best.1;
                best = (i, score);
            } else if score.total_cmp(&runner).is_gt() {
                runner = score;
            }
        }
        let (id, score) = best;
        if self.centroids.len() == 1 {
            runner = 0.0;
        }
        (self.overlap[id] > 0.0 && score >= cfg.lock_threshold && score >= runner * cfg.lock_margin)
            .then_some(best)
    }

    /// Feed a cue. `boundary` = the segmenter detected a session boundary
    /// BEFORE this cue (time gap / context switch): the running segment
    /// resets and any lock releases silently (a session ending naturally
    /// is not a divergence event).
    pub fn observe(&mut self, cue: &Cue, boundary: bool) -> Vec<StreamEvent> {
        let mut events = Vec::new();
        if boundary {
            self.clear_overlap();
            self.live_peaks.clear();
            self.live_order.clear();
            self.live_n = 0;
            self.locked = None;
        }
        for &v in &cue.0[PEAK_SLOTS] {
            if v != 0 && self.live_peaks.insert(v) {
                self.live_order.push(v);
            }
        }
        self.live_n += 1;
        if self.live_n < self.config.min_cues || self.centroids.is_empty() {
            return events;
        }

        // After the minimum cue count, an unchanged topic set and clock
        // cannot produce an edge. A new enrollment invalidates the weights.
        let at = (cue.0[1], cue.0[2]);
        if self.scored_at == Some(at)
            && self.processed == self.live_order.len()
            && self.totals.len() == self.centroids.len()
        {
            return events;
        }
        self.update_overlap();
        self.scored_at = Some(at);
        match (self.locked, self.winner(cue)) {
            (None, Some((best_idx, best))) => {
                self.locked = Some(best_idx);
                events.push(StreamEvent::LockAcquired {
                    segment_id: self.centroids[best_idx].segment_id.clone(),
                    offset: self.live_n,
                    score: best,
                });
            }
            (Some(cur), Some((best_idx, best))) if cur != best_idx => {
                events.push(StreamEvent::LockTransferred {
                    from: self.centroids[cur].segment_id.clone(),
                    to: self.centroids[best_idx].segment_id.clone(),
                    score: best,
                });
                self.locked = Some(best_idx);
            }
            (Some(cur), None) => {
                self.locked = None;
                events.push(StreamEvent::LockLost {
                    segment_id: self.centroids[cur].segment_id.clone(),
                    at_offset: self.live_n,
                });
            }
            _ => {} // continuing lock or still unrecognized — silence
        }
        events
    }

    pub fn current_lock(&self) -> Option<&Centroid> {
        self.locked.map(|i| &self.centroids[i])
    }
}

/// Segment a chronological cue stream into episodes: boundary on wing
/// change or a time gap above `gap_minutes`.
pub fn segment_stream(
    items: &[(Cue, String, i64)], // (cue, wing, epoch_seconds)
    gap_minutes: i64,
    min_len: usize,
    max_len: usize,
) -> Vec<Segment> {
    let mut segments = Vec::new();
    let mut current: Vec<Cue> = Vec::new();
    let mut current_wing = String::new();
    let mut last_ts = 0i64;
    let mut seq = 0usize;

    let flush = |cues: &mut Vec<Cue>, wing: &str, seq: &mut usize, out: &mut Vec<Segment>| {
        if cues.len() >= min_len {
            for chunk in cues.chunks(max_len) {
                out.push(Segment {
                    id: format!("seg-{:04}-{wing}", *seq),
                    cues: chunk.to_vec(),
                    wing: wing.to_string(),
                });
                *seq += 1;
            }
        }
        cues.clear();
    };

    for (cue, wing, ts) in items {
        let boundary =
            !current.is_empty() && (*wing != current_wing || ts - last_ts > gap_minutes * 60);
        if boundary {
            flush(&mut current, &current_wing, &mut seq, &mut segments);
        }
        current_wing = wing.clone();
        last_ts = *ts;
        current.push(*cue);
    }
    flush(&mut current, &current_wing, &mut seq, &mut segments);
    segments
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(wing: &str, hour: u8, peaks: &[&str]) -> Cue {
        make_cue(wing, 2, hour, peaks, 200)
    }

    fn routine() -> Vec<Cue> {
        vec![
            cue("grocery", 9, &["costco", "list", "budget"]),
            cue("grocery", 9, &["costco", "bulk", "split"]),
            cue("grocery", 10, &["receipt", "total", "saved"]),
            cue("grocery", 10, &["neighbor", "split", "payment"]),
        ]
    }

    fn tracker_with_routine() -> StreamTracker {
        let mut t = StreamTracker::new(StreamConfig::default());
        t.enroll_segment(Segment {
            id: "grocery-run".into(),
            cues: routine(),
            wing: "grocery".into(),
        });
        t
    }

    #[test]
    fn replaying_a_known_routine_locks_once() {
        let mut t = tracker_with_routine();
        let mut all_events = Vec::new();
        for c in routine() {
            all_events.extend(t.observe(&c));
        }
        let locks = all_events
            .iter()
            .filter(|e| matches!(e, StreamEvent::LockAcquired { .. }))
            .count();
        assert_eq!(
            locks, 1,
            "one routine replay = exactly one lock: {all_events:?}"
        );
        assert!(
            t.current_lock().is_some(),
            "lock should persist through the routine"
        );
    }

    #[test]
    fn continuing_match_is_silent() {
        let mut t = tracker_with_routine();
        let r = routine();
        // Walk to lock.
        let mut events = Vec::new();
        for c in &r {
            events.extend(t.observe(c));
        }
        let after_lock = events
            .iter()
            .skip_while(|e| !matches!(e, StreamEvent::LockAcquired { .. }))
            .skip(1)
            .count();
        assert_eq!(
            after_lock, 0,
            "no events after lock while matching: {events:?}"
        );
    }

    #[test]
    fn unrelated_stream_never_locks() {
        let mut t = tracker_with_routine();
        for i in 0..20 {
            let c = cue("emailwing", 14, &[&format!("random{i}"), "totally", "new"]);
            let events = t.observe(&c);
            assert!(
                events.is_empty(),
                "unrelated cues must not fire events: {events:?}"
            );
        }
        assert!(t.current_lock().is_none());
    }

    #[test]
    fn diverging_mid_routine_loses_lock_with_hysteresis() {
        let mut t = tracker_with_routine();
        let r = routine();
        let mut events = Vec::new();
        events.extend(t.observe(&r[0]));
        events.extend(t.observe(&r[1]));
        events.extend(t.observe(&r[2]));
        assert!(
            t.current_lock().is_some(),
            "should be locked after 3 matching cues"
        );
        // Diverge for lost_after_misses cues.
        for i in 0..3 {
            events.extend(t.observe(&cue("otherwing", 22, &[&format!("div{i}")])));
        }
        assert!(
            events
                .iter()
                .any(|e| matches!(e, StreamEvent::LockLost { .. })),
            "sustained divergence must lose the lock: {events:?}"
        );
        assert!(t.current_lock().is_none());
    }

    #[test]
    fn single_odd_cue_does_not_lose_lock() {
        let mut t = tracker_with_routine();
        let r = routine();
        t.observe(&r[0]);
        t.observe(&r[1]);
        t.observe(&r[2]);
        assert!(t.current_lock().is_some());
        // One interruption (a Slack ping mid-routine) — hysteresis holds.
        let events = t.observe(&cue("comms", 10, &["slack", "ping"]));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, StreamEvent::LockLost { .. })),
            "one odd cue must not break the lock (hysteresis)"
        );
        assert!(t.current_lock().is_some());
    }

    #[test]
    fn segmentation_splits_on_wing_and_gap() {
        let base = 1_700_000_000i64;
        let items: Vec<(Cue, String, i64)> = vec![
            (cue("a", 9, &["x1"]), "a".into(), base),
            (cue("a", 9, &["x2"]), "a".into(), base + 60),
            (cue("a", 9, &["x3"]), "a".into(), base + 120),
            // wing change
            (cue("b", 9, &["y1"]), "b".into(), base + 180),
            (cue("b", 9, &["y2"]), "b".into(), base + 240),
            // 2h gap
            (cue("b", 11, &["y3"]), "b".into(), base + 7500),
            (cue("b", 11, &["y4"]), "b".into(), base + 7560),
        ];
        let segs = segment_stream(&items, 45, 2, 32);
        assert_eq!(segs.len(), 3, "wing change + gap = 3 segments: {segs:?}");
        assert_eq!(segs[0].cues.len(), 3);
        assert_eq!(segs[0].wing, "a");
    }
}
