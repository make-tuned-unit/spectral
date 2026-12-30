//! Top-level ingestion pipeline.

use regex::Regex;

use chrono::{DateTime, Utc};
use spectral_core::device_id::DeviceId;
use spectral_core::visibility::Visibility;

use crate::classifier;
use crate::fingerprint;
use crate::signal;
use crate::{EpisodeJoin, Fingerprint, Memory, MemoryStore, TimeBucket};

/// Default time gap for auto-detecting episode boundaries (30 minutes).
const EPISODE_GAP_MINUTES: i64 = 30;

/// Default cap on constellation fingerprint fan-out per write.
///
/// Measured on this repo's own corpus: 508 memories produced 70,796 edges
/// (~278 peers/memory) because the wing key collapses ~73% of memories into
/// `general`. That near-clique is what made per-write cost grow linearly with
/// corpus size. The default limits each new memory to 64 recent peers.
pub const DEFAULT_MAX_FINGERPRINT_PEERS: usize = 64;

/// Configuration for the ingestion pipeline.
#[derive(Debug, Clone)]
pub struct IngestConfig {
    /// Wing classification rules.
    pub wing_rules: Vec<(Regex, String)>,
    /// Hall classification rules.
    pub hall_rules: Vec<(Regex, String)>,
    /// Minimum signal_score for fingerprint generation (default 0.5).
    pub signal_threshold: f64,
    /// Maximum number of existing wing peers a new memory is paired with when
    /// generating constellation fingerprints. Default
    /// [`DEFAULT_MAX_FINGERPRINT_PEERS`] (64); `None` = unbounded, the legacy
    /// behaviour. Formerly the `SPECTRAL_MAX_FINGERPRINT_PEERS` env var
    /// (`0` = unbounded); env overrides now live only in the bench harness
    /// (`spectral_bench_accuracy::apply_env_levers`).
    ///
    /// Unbounded pairing is O(peers) per write and O(N^2) in stored rows,
    /// because ~73% of memories classify into the `general` wing and form a
    /// near-clique. Setting this to [`DEFAULT_MAX_FINGERPRINT_PEERS`] makes
    /// ingest cost flat in corpus size (measured 12.5x -> 1.6x growth over
    /// 800 writes, ~73% fewer stored edges).
    ///
    /// The fingerprint hash includes `time_delta_bucket`. Changing the cap
    /// can change which hall and time combinations exist, and therefore
    /// which results `fingerprint_search` returns.
    pub max_fingerprint_peers: Option<usize>,
    /// Generate constellation fingerprints at all. Default `true`
    /// (behaviour-preserving).
    ///
    /// Fingerprints cost **~39% of a write** and **~57% of store-layer bytes**
    /// (26.4 -> 11.6 KB/event), and their only production reader is TACT
    /// tier 1, which:
    ///
    /// - requires BOTH a wing and a hall to be detected on the *query*, which
    ///   holds for **3.2%** of LongMemEval-S questions (16/500), and only via
    ///   coincidental overlap with the demo-derived default wing keywords; and
    /// - has been separately measured at **0 wins, 2 losses, 9 ties** against
    ///   plain FTS when it does fire.
    ///
    /// Setting this to `false` trades that tier for a large ingest and storage
    /// win. See `docs/internal/fingerprint-retirement-2026-08-03.md`.
    pub fingerprints: bool,
    /// Also link memories that neither the caller nor a wing rule filed, which
    /// fall back to the `general` wing. Default `true`. Tier 1 reaches those
    /// links only when a caller names `general` as the focus wing, and there
    /// they found less evidence than none: 2.4 and 1.9 points less on LoCoMo
    /// and REALTALK within 40 messages. `Brain` turns this off unless links
    /// are explicitly requested.
    pub fingerprint_unfiled: bool,
}

impl Default for IngestConfig {
    fn default() -> Self {
        Self {
            wing_rules: classifier::default_wing_rules(),
            hall_rules: classifier::default_hall_rules(),
            signal_threshold: 0.5,
            max_fingerprint_peers: Some(DEFAULT_MAX_FINGERPRINT_PEERS),
            fingerprints: true,
            fingerprint_unfiled: true,
        }
    }
}

/// Optional provenance metadata for ingestion.
#[derive(Debug, Clone, Default)]
pub struct IngestOpts {
    pub source: Option<String>,
    pub device_id: Option<DeviceId>,
    /// Classification confidence override. `None` = default 1.0.
    pub confidence: Option<f64>,
    /// Override the memory's creation timestamp. `None` means use the
    /// database default (`datetime('now')`). Use this when ingesting
    /// historical memories with known dates.
    pub created_at: Option<DateTime<Utc>>,
    /// Assign the memory to this episode. `None` = auto-detect via
    /// time-gap heuristic (join recent episode in same wing if within
    /// 30 min, otherwise create a new episode).
    pub episode_id: Option<String>,
    /// Compaction tier for ambient stream memories. Set to `Some(Raw)` when
    /// ingesting raw activity events; the Librarian (or other consumer-side
    /// compaction process) updates this to `HourlyRollup`, `DailyRollup`, or
    /// `WeeklyRollup` as memories are aggregated over time. `None` means the
    /// memory is not part of the ambient stream. Spectral uses
    /// `compaction_tier.is_some()` as the canonical signal that a memory
    /// belongs to the ambient stream.
    pub compaction_tier: Option<crate::CompactionTier>,
    /// Wing override. When `Some(value)`, the classifier is bypassed and
    /// the value is stored as-is (no normalization, no prefix stripping).
    /// Callers are responsible for passing the canonical slug form.
    /// When `None`, wing is derived by the classifier from key+content+category.
    pub wing: Option<String>,
    /// Hall override (R40). When `Some(value)`, `classify_hall` is bypassed
    /// and the value is stored as-is. Halls route TACT tier‑1 and are baked
    /// into constellation fingerprint hashes, so a caller that knows the hall
    /// (an explicit label from an enrichment pass, a decision-inbox write) is
    /// worth more than the seven default regexes, which fall to `event` on
    /// 77.7% of a real agent brain. The default vocabulary is
    /// `fact | preference | discovery | advice | rule | event`; consumers with
    /// their own `hall_rules` may pass their own values.
    pub hall: Option<String>,
}

/// Result of the ingestion pipeline.
#[derive(Debug)]
pub struct IngestResult {
    pub memory: Memory,
    pub fingerprints: Vec<Fingerprint>,
    pub write_outcome: crate::WriteOutcome,
}

/// Run the ingestion pipeline: classify, score, generate fingerprints, write.
#[allow(clippy::too_many_arguments)]
pub async fn ingest(
    id: &str,
    key: &str,
    content: &str,
    category: &str,
    _created_at_epoch: f64,
    visibility: &str,
    config: &IngestConfig,
    store: &dyn MemoryStore,
) -> anyhow::Result<IngestResult> {
    ingest_with(
        id,
        key,
        content,
        category,
        _created_at_epoch,
        visibility,
        config,
        store,
        IngestOpts::default(),
    )
    .await
}

/// Strip `[Memory context] - key:` reference chains from the front of content.
/// These are ingest artifacts from nested memory retrieval and pollute classification.
fn clean_memory_context_prefixes(content: &str) -> String {
    let mut cleaned = content.trim().to_string();

    while cleaned.starts_with("[Memory context]") {
        if let Some(colon_pos) = cleaned.find(": ") {
            cleaned = cleaned[colon_pos + 2..].trim().to_string();
        } else {
            break;
        }
    }

    // If stripping left too little content, preserve the original.
    if cleaned.len() < 20 {
        return content.to_string();
    }

    cleaned
}

/// Run the ingestion pipeline with full metadata control.
#[allow(clippy::too_many_arguments)]
pub async fn ingest_with(
    id: &str,
    key: &str,
    content: &str,
    category: &str,
    _created_at_epoch: f64,
    visibility: &str,
    config: &IngestConfig,
    store: &dyn MemoryStore,
    opts: IngestOpts,
) -> anyhow::Result<IngestResult> {
    let prepared =
        prepare_ingest(id, key, content, category, visibility, config, store, opts).await?;
    store.join_episode(&prepared.episode).await?;
    let write_outcome = store
        .write_borrowed(&prepared.memory, &prepared.fingerprints)
        .await?;
    Ok(IngestResult {
        memory: prepared.memory,
        fingerprints: prepared.fingerprints,
        write_outcome,
    })
}

/// Everything `ingest_with` does before writing: cleaning, classification,
/// choosing the episode and generating fingerprints. It writes nothing. Shared
/// verbatim by the per-event and batched paths so they cannot drift.
#[allow(clippy::too_many_arguments)]
pub async fn prepare_ingest(
    id: &str,
    key: &str,
    content: &str,
    category: &str,
    visibility: &str,
    config: &IngestConfig,
    store: &dyn MemoryStore,
    opts: IngestOpts,
) -> anyhow::Result<Prepared> {
    let content = clean_memory_context_prefixes(content);
    let content = content.as_str();
    let (wing, filed) = match opts.wing {
        Some(wing) => (wing, true),
        None => match classifier::match_wing(key, content, category, &config.wing_rules) {
            Some(wing) => (wing, true),
            None => ("general".to_string(), false),
        },
    };
    let hall = opts
        .hall
        .filter(|h| !h.trim().is_empty())
        .unwrap_or_else(|| classifier::classify_hall(content, &config.hall_rules));
    let signal_score = signal::score_memory(content, &hall);

    let now = Utc::now();
    let now_str = now.format("%Y-%m-%d %H:%M:%S").to_string();

    // A supplied episode is found by its ID. Otherwise join the wing's most
    // recent episode if it ended within the gap, or start a new one. Every
    // reader of this memory sees which episode it joined, so the choice
    // rests on nothing that one of them may not see.
    let audience = Visibility::from_content_label(visibility);
    let episode_id = match opts.episode_id {
        Some(id) => id,
        None => {
            let since = (now - chrono::Duration::minutes(EPISODE_GAP_MINUTES))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
            match store.find_recent_episode(&wing, &since, audience).await? {
                Some(recent) => recent.id,
                None => format!("ep-{id}"),
            }
        }
    };
    let episode = EpisodeJoin {
        id: episode_id.clone(),
        wing: wing.clone(),
        at: now_str,
        preview: content.chars().take(200).collect(),
        signal_score,
        visibility: audience,
    };

    let memory = Memory {
        id: id.to_string(),
        key: key.to_string(),
        content: content.to_string(),
        wing: Some(wing.clone()),
        hall: Some(hall.clone()),
        signal_score,
        visibility: visibility.to_string(),
        source: opts.source,
        device_id: opts.device_id.map(|d| *d.as_bytes()),
        confidence: opts.confidence.unwrap_or(1.0),
        created_at: opts.created_at.map(|dt| dt.to_rfc3339()),
        last_reinforced_at: None,
        episode_id: Some(episode_id),
        compaction_tier: opts.compaction_tier,
        declarative_density: None, // Computed by Brain after ingest
        description: None,
        description_generated_at: None,
        content_hash: None,    // Computed by store.write()
        source_brain_id: None, // Stamped by Brain after write (signing)
        signature: None,
    };

    let linked = filed || config.fingerprint_unfiled;
    let fingerprints = if linked && signal_score >= config.signal_threshold {
        generate_fingerprints(&memory, config, store).await?
    } else {
        Vec::new()
    };

    Ok(Prepared {
        memory,
        fingerprints,
        episode,
    })
}

/// A classified memory, its links and its episode, ready to write.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub memory: Memory,
    pub fingerprints: Vec<Fingerprint>,
    /// Join this episode when the memory is written.
    pub episode: EpisodeJoin,
}

/// One item of a batched ingest: the same inputs `ingest_with` takes per call.
pub struct IngestItem {
    pub id: String,
    pub key: String,
    pub content: String,
    pub category: String,
    pub visibility: String,
    pub opts: IngestOpts,
}

/// Batched ingestion: per-item preparation identical to [`ingest_with`]
/// (classification, episode bookkeeping, fingerprint generation), then ONE
/// [`MemoryStore::write_batch`] for every memory row (register row R7).
///
/// **Explicit durability trade:** the memory writes commit as a single
/// transaction — a crash loses the whole batch, not one event. Episode
/// bookkeeping still commits per item (episodes mutate shared rows and stay
/// on the per-event path deliberately).
///
/// **Fingerprint scope:** peers are read from the store as items are
/// prepared, and batch members are only written at the end — so items in the
/// same batch do NOT fingerprint-pair with each other. Sequential
/// `ingest_with` calls would pair them. Bulk imports where intra-batch
/// pairing matters should batch per session or accept the difference.
pub async fn ingest_batch_with(
    items: Vec<IngestItem>,
    config: &IngestConfig,
    store: &dyn MemoryStore,
) -> anyhow::Result<Vec<IngestResult>> {
    let mut prepared: Vec<(Memory, Vec<Fingerprint>)> = Vec::with_capacity(items.len());
    for item in items {
        let item = prepare_ingest(
            &item.id,
            &item.key,
            &item.content,
            &item.category,
            &item.visibility,
            config,
            store,
            item.opts,
        )
        .await?;
        // A later item may join this episode, so record it now.
        store.join_episode(&item.episode).await?;
        prepared.push((item.memory, item.fingerprints));
    }
    let outcomes = store.write_batch(&prepared).await?;
    Ok(prepared
        .into_iter()
        .zip(outcomes)
        .map(|((memory, fingerprints), write_outcome)| IngestResult {
            memory,
            fingerprints,
            write_outcome,
        })
        .collect())
}

async fn generate_fingerprints(
    new_memory: &Memory,
    config: &IngestConfig,
    store: &dyn MemoryStore,
) -> anyhow::Result<Vec<Fingerprint>> {
    if !config.fingerprints {
        return Ok(Vec::new());
    }
    let wing = new_memory.wing.as_deref().unwrap_or("general");
    let new_hall = new_memory.hall.as_deref().unwrap_or("none");

    // The rewritten memory may already be among the peers. Fetch one
    // extra, exclude self and apply the cap before hashing or allocating.
    let limit = config
        .max_fingerprint_peers
        .map(|cap| cap.saturating_add(1));
    let peers = store
        .fingerprint_peers(wing, config.signal_threshold, limit)
        .await?;
    let cap = config.max_fingerprint_peers.unwrap_or(peers.len());
    let mut fingerprints: Vec<Fingerprint> = Vec::with_capacity(peers.len().min(cap));

    // Parse new memory's created_at for time-delta bucket computation
    let new_created_at = new_memory
        .created_at
        .as_deref()
        .and_then(parse_timestamp_secs);

    // Adjacent peers often have the same hall and time bucket. Reuse
    // exactly that hash for this target and wing, with constant space.
    for peer in peers
        .into_iter()
        .filter(|p| p.id != new_memory.id)
        .take(cap)
    {
        let peer_hall = peer.hall.unwrap_or_else(|| "none".to_owned());
        let fp_id = make_fp_id(&peer.id, &new_memory.id);
        let bucket = match (
            new_created_at,
            peer.created_at.as_deref().and_then(parse_timestamp_secs),
        ) {
            (Some(new_ts), Some(peer_ts)) => TimeBucket::from_delta_secs(new_ts - peer_ts),
            _ => TimeBucket::Older, // Default to Older (not Unknown) when timestamps unavailable
        };
        let hash = match fingerprints.last() {
            Some(last)
                if last.time_delta_bucket == bucket.as_str() && last.anchor_hall == peer_hall =>
            {
                last.hash.clone()
            }
            _ => fingerprint::make_fingerprint_hash(&peer_hall, new_hall, wing, bucket),
        };

        fingerprints.push(Fingerprint {
            id: fp_id,
            hash,
            anchor_memory_id: peer.id,
            target_memory_id: new_memory.id.clone(),
            wing: wing.to_string(),
            anchor_hall: peer_hall,
            target_hall: new_hall.to_string(),
            time_delta_bucket: bucket.to_string(),
        });
    }

    Ok(fingerprints)
}

/// Deterministic fingerprint row ID from two memory IDs.
fn make_fp_id(id_a: &str, id_b: &str) -> String {
    use sha2::{Digest, Sha256};
    let (first, second) = if id_a <= id_b {
        (id_a, id_b)
    } else {
        (id_b, id_a)
    };
    let raw = format!("fp|{}|{}", first, second);
    let digest = Sha256::digest(raw.as_bytes());
    format!(
        "{:016x}",
        u64::from_be_bytes(digest[..8].try_into().expect("SHA-256 >= 8 bytes")),
    )
}

/// Parse a timestamp string to epoch seconds. Handles both SQLite datetime
/// format ("YYYY-MM-DD HH:MM:SS") and RFC3339.
fn parse_timestamp_secs(s: &str) -> Option<f64> {
    // SQLite datetime format
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return Some(dt.and_utc().timestamp() as f64);
    }
    // RFC3339 (from opts.created_at)
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(dt.timestamp() as f64);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn projected_peers_keep_exact_edge_ids_hashes_and_time_buckets() {
        let store = crate::sqlite_store::SqliteStore::open_in_memory().unwrap();
        for (id, hall, date) in [
            ("self", "fact", "2026-03-05"),
            ("a", "event", "2026-03-04"),
            ("b", "event", "2026-03-04"),
            ("c", "event", "2026-02-28"),
            ("d", "fact", "2026-02-28"),
            ("e", "fact", "2025-12-01"),
        ] {
            store
                .conn()
                .execute(
                    "INSERT INTO memories(id,key,content,wing,hall,signal_score,created_at)
                 VALUES(?1,?1,'payload','w',?2,0.75,?3)",
                    rusqlite::params![id, hall, format!("{date} 12:00:00")],
                )
                .unwrap();
        }
        let mut target = store.get_memory("self").await.unwrap().unwrap();
        target.created_at = Some("2026-03-05 00:00:00".into());
        for limit in [Some(0), Some(4), Some(99), None] {
            let config = IngestConfig {
                max_fingerprint_peers: limit,
                ..Default::default()
            };
            let result = generate_fingerprints(&target, &config, &store)
                .await
                .unwrap();
            let peers = match limit {
                Some(n) => store
                    .list_wing_memories_capped("w", 0.5, n + 1)
                    .await
                    .unwrap(),
                None => store.list_wing_memories("w", 0.5).await.unwrap(),
            };
            let expected: Vec<_> = peers
                .iter()
                .filter(|p| p.id != target.id)
                .take(limit.unwrap_or(usize::MAX))
                .collect();
            assert_eq!(result.len(), expected.len());
            for (peer, fp) in expected.into_iter().zip(result) {
                let bucket = match peer.id.as_str() {
                    "a" | "b" => TimeBucket::SameDay,
                    "c" | "d" => TimeBucket::SameWeek,
                    "e" => TimeBucket::Older,
                    _ => panic!("unexpected self edge"),
                };
                assert_eq!(fp.anchor_memory_id, peer.id);
                assert_eq!(fp.target_memory_id, target.id);
                assert_eq!(fp.id, make_fp_id(&peer.id, &target.id));
                assert_eq!(fp.time_delta_bucket, bucket.as_str());
                assert_eq!(
                    fp.hash,
                    fingerprint::make_fingerprint_hash(
                        peer.hall.as_deref().unwrap(),
                        "fact",
                        "w",
                        bucket
                    )
                );
            }
        }
    }

    /// The hall override must be honoured, and a blank one must NOT be — a
    /// caller that passes `Some("")` or `Some("   ")` gets the classifier, not
    /// an empty hall stored in a column that TACT routes on.
    ///
    /// Lives in this crate because that filter is here: a test in
    /// `spectral-graph` cannot kill a mutant in `spectral-ingest`, since the
    /// gate runs each mutant against its own package's tests.
    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn hall_override_is_used_but_a_blank_one_falls_back_to_the_classifier() {
        // Content matching no default hall rule, so the classifier says "event".
        const NEUTRAL: &str = "Automation nightly-report-sequencer completed in 33315ms";
        let store = crate::sqlite_store::SqliteStore::open_in_memory().unwrap();
        let config = IngestConfig::default();

        let prepared = |hall: Option<String>, key: &'static str| {
            let opts = IngestOpts {
                wing: Some("ops".into()),
                hall,
                ..Default::default()
            };
            (key, opts)
        };

        let (k, opts) = prepared(None, "k_auto");
        let m = prepare_ingest("i1", k, NEUTRAL, "", "private", &config, &store, opts)
            .await
            .unwrap()
            .memory;
        assert_eq!(
            m.hall.as_deref(),
            Some("event"),
            "precondition: no default rule matches this content"
        );

        let (k, opts) = prepared(Some("fact".into()), "k_explicit");
        let m = prepare_ingest("i2", k, NEUTRAL, "", "private", &config, &store, opts)
            .await
            .unwrap()
            .memory;
        assert_eq!(m.hall.as_deref(), Some("fact"), "an explicit hall wins");

        for blank in ["", "   ", "\t"] {
            let (k, opts) = prepared(Some(blank.into()), "k_blank");
            let m = prepare_ingest("i3", k, NEUTRAL, "", "private", &config, &store, opts)
                .await
                .unwrap()
                .memory;
            assert_eq!(
                m.hall.as_deref(),
                Some("event"),
                "a blank hall ({blank:?}) must fall back, never be stored"
            );
        }
    }

    #[test]
    fn parse_timestamp_secs_sqlite_format() {
        let ts = parse_timestamp_secs("2024-06-15 12:00:00");
        assert!(ts.is_some());
    }

    #[test]
    fn parse_timestamp_secs_rfc3339_format() {
        let ts = parse_timestamp_secs("2024-06-15T12:00:00+00:00");
        assert!(ts.is_some());
    }

    #[test]
    fn time_bucket_from_timestamps() {
        let now = parse_timestamp_secs("2024-06-15 12:00:00").unwrap();
        let same_day = parse_timestamp_secs("2024-06-15 08:00:00").unwrap();
        let same_week = parse_timestamp_secs("2024-06-12 12:00:00").unwrap();
        let same_month = parse_timestamp_secs("2024-06-01 12:00:00").unwrap();
        let older = parse_timestamp_secs("2024-01-15 12:00:00").unwrap();

        assert_eq!(
            TimeBucket::from_delta_secs(now - same_day),
            TimeBucket::SameDay
        );
        assert_eq!(
            TimeBucket::from_delta_secs(now - same_week),
            TimeBucket::SameWeek
        );
        assert_eq!(
            TimeBucket::from_delta_secs(now - same_month),
            TimeBucket::SameMonth
        );
        assert_eq!(TimeBucket::from_delta_secs(now - older), TimeBucket::Older);
    }

    #[test]
    fn clean_memory_context_prefixes_strips_single() {
        let input = "[Memory context] - some_key: Decided to use Rust for the backend";
        let cleaned = clean_memory_context_prefixes(input);
        assert_eq!(cleaned, "Decided to use Rust for the backend");
    }

    #[test]
    fn clean_memory_context_prefixes_strips_double() {
        let input = "[Memory context] - outer_key: [Memory context] - inner_key: The actual content of this memory is here";
        let cleaned = clean_memory_context_prefixes(input);
        assert_eq!(cleaned, "The actual content of this memory is here");
    }

    #[test]
    fn clean_memory_context_prefixes_strips_triple() {
        let input = "[Memory context] - a: [Memory context] - b: [Memory context] - c: Real cognitive content about architecture decisions";
        let cleaned = clean_memory_context_prefixes(input);
        assert_eq!(
            cleaned,
            "Real cognitive content about architecture decisions"
        );
    }

    #[test]
    fn clean_memory_context_prefixes_leaves_clean_content() {
        let input = "Decided to use PostgreSQL for the production database";
        let cleaned = clean_memory_context_prefixes(input);
        assert_eq!(cleaned, input);
    }

    #[test]
    fn clean_memory_context_prefixes_fallback_when_too_short() {
        // After stripping, only "hi" remains (< 20 chars) — preserve original
        let input = "[Memory context] - key: hi";
        let cleaned = clean_memory_context_prefixes(input);
        assert_eq!(cleaned, input);
    }
}
