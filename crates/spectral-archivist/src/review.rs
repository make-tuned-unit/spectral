//! Single snapshot, shared by the four observational maintenance passes.
use crate::{
    gaps, overlap, reclassify, ArchivistConfig, ArchivistReport, ConsolidationCandidate,
    DuplicatePair,
};
use chrono::{DateTime, Utc};
use rusqlite::Connection;
use spectral_core::{review::ReviewRecord, visibility::Visibility};
use std::collections::BTreeMap;

pub(super) type Wings<'a> = BTreeMap<&'a str, Vec<&'a ReviewRecord>>;

pub(super) fn wings(rows: &[ReviewRecord]) -> Wings<'_> {
    let mut groups = Wings::new();
    for row in rows {
        if let Some(wing) = row.wing.as_deref() {
            groups.entry(wing).or_default().push(row);
        }
    }
    for group in groups.values_mut() {
        group.sort_unstable_by(|a, b| a.key.cmp(&b.key));
    }
    groups
}

/// Owner inspection of the entire retained store, including expired rows.
/// Scoped review uses the brain's filtered reader instead of this connection.
pub(super) fn read(conn: &Connection, profiles: bool) -> anyhow::Result<Vec<ReviewRecord>> {
    // The standalone API also accepts older databases with no label or hall.
    let column = |name: &str| -> rusqlite::Result<bool> {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('memories') WHERE name = ?1)",
            [name],
            |r| r.get(0),
        )
    };
    let label = if column("visibility")? {
        "m.visibility"
    } else {
        "NULL"
    };
    let hall = if column("hall")? { "m.hall" } else { "NULL" };
    let (dimensions, join) = if profiles {
        (
            "s.decision_polarity, s.entity_density, s.temporal_specificity",
            "LEFT JOIN memory_spectrogram s ON m.id = s.memory_id",
        )
    } else {
        ("NULL, NULL, NULL", "")
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT m.key, m.content, m.wing, {hall}, {label}, {dimensions}
         FROM memories m {join}"
    ))?;
    let records = stmt.query_map([], |row| {
        Ok(ReviewRecord {
            key: row.get(0)?,
            content: row.get(1)?,
            wing: row.get(2)?,
            hall: row.get(3)?,
            visibility: Visibility::from_content_label(
                row.get_ref(4)?.as_str_or_null()?.unwrap_or(""),
            ),
            decision_polarity: row.get(5)?,
            entity_density: row.get(6)?,
            temporal_specificity: row.get(7)?,
        })
    })?;
    Ok(records.collect::<rusqlite::Result<_>>()?)
}

pub(super) struct Band<'a> {
    pub low: f64,
    pub high: f64,
    pub prefixes: &'a [String],
    pub contains: &'a [String],
}

impl Band<'_> {
    fn includes(&self, key: &str) -> bool {
        let key = key.to_lowercase();
        !self.prefixes.iter().any(|s| key.starts_with(s))
            && !self.contains.iter().any(|s| key.contains(s))
    }
}

pub(super) fn pairs(
    groups: &Wings<'_>,
    threshold: Option<f64>,
    band: Option<Band<'_>>,
) -> (Vec<DuplicatePair>, Vec<ConsolidationCandidate>) {
    let mut duplicates = Vec::new();
    let mut candidates = Vec::new();
    for (&wing, group) in groups {
        let band = band
            .as_ref()
            .filter(|b| group.len() >= 5 && b.low <= b.high);
        let low = threshold
            .unwrap_or(f64::INFINITY)
            .min(band.map_or(f64::INFINITY, |b| b.low));
        if low > 1.0 || group.len() < 2 {
            continue;
        }
        let eligible: Vec<_> = band
            .map(|b| group.iter().map(|r| b.includes(&r.key)).collect())
            .unwrap_or_default();
        overlap::visit(group, low, |i, j, score| {
            let (a, b) = (group[i], group[j]);
            if threshold.is_some_and(|t| score > t) {
                duplicates.push(DuplicatePair {
                    key_a: a.key.clone(),
                    key_b: b.key.clone(),
                    overlap: score,
                    wing: wing.into(),
                });
            }
            // An owner may need to discover a duplicate at another scope.
            // Combining the two into one record could publish private material.
            let Some(band) = band else { return };
            if !eligible[i]
                || !eligible[j]
                || score < band.low
                || score > band.high
                || a.visibility != b.visibility
                || a.hall.as_deref().unwrap_or_default() != b.hall.as_deref().unwrap_or_default()
            {
                return;
            }
            candidates.push(ConsolidationCandidate {
                wing: wing.into(),
                hall: a.hall.clone().unwrap_or_default(),
                key_a: a.key.clone(),
                key_b: b.key.clone(),
                content_a: a.content.clone(),
                content_b: b.content.clone(),
                overlap: score,
            });
        });
    }
    duplicates
        .sort_unstable_by(|a, b| (&a.wing, &a.key_a, &a.key_b).cmp(&(&b.wing, &b.key_a, &b.key_b)));
    candidates.sort_unstable_by(|a, b| {
        b.overlap.total_cmp(&a.overlap).then_with(|| {
            (&a.wing, &a.hall, &a.key_a, &a.key_b).cmp(&(&b.wing, &b.hall, &b.key_a, &b.key_b))
        })
    });
    (duplicates, candidates)
}

impl ArchivistReport {
    /// Summarize one already authorized snapshot. The caller supplies at most
    /// one record per key. This function never consults another database,
    /// calls a model, records feedback or mutates the sources.
    pub fn from_snapshot(
        rows: &[ReviewRecord],
        config: &ArchivistConfig,
        timestamp: DateTime<Utc>,
    ) -> Self {
        let groups = wings(rows);
        let (duplicates, consolidation_candidates) = pairs(
            &groups,
            Some(config.duplicate_threshold),
            Some(Band {
                low: config.consolidation_overlap_min,
                high: config.consolidation_overlap_max,
                prefixes: &config.consolidation_skip_prefixes,
                contains: &config.consolidation_skip_contains,
            }),
        );
        Self {
            duplicates,
            consolidation_candidates,
            gaps: gaps::detect(
                &groups,
                config.gap_min_memories,
                config.known_projects.as_deref(),
            ),
            reclassifications: reclassify::suggest(rows, &groups, &config.weak_wings),
            memory_count: rows.len(),
            timestamp,
        }
    }
}
