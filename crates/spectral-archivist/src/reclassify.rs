//! Reclassification suggestions for general-wing memories.

use rusqlite::Connection;
use std::collections::HashSet;

/// A suggestion to reclassify a memory to a different wing or hall.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ReclassificationSuggestion {
    pub key: String,
    pub current_wing: Option<String>,
    pub current_hall: Option<String>,
    pub suggested_wing: Option<String>,
    pub suggested_hall: Option<String>,
    pub reason: String,
}

/// Find memories in wing='general' or wing IS NULL and suggest better placement.
pub fn suggest_reclassifications(
    conn: &Connection,
    weak_wings: &[String],
) -> anyhow::Result<Vec<ReclassificationSuggestion>> {
    let rows = crate::review::read(conn, true)?;
    Ok(suggest(&rows, &crate::review::wings(&rows), weak_wings))
}

pub(super) fn suggest(
    rows: &[spectral_core::review::ReviewRecord],
    groups: &crate::review::Wings<'_>,
    weak_wings: &[String],
) -> Vec<ReclassificationSuggestion> {
    let mut suggestions = Vec::new();
    let weak_set: HashSet<&str> = weak_wings.iter().map(String::as_str).collect();
    let mut sorted_wings: Vec<_> = groups
        .keys()
        .copied()
        .filter(|&w| w != "general" && !weak_set.contains(w))
        .map(|w| (w, w.replace('-', " ")))
        .collect();
    sorted_wings.sort_by_key(|(w, _)| std::cmp::Reverse(w.len()));
    for row in rows {
        if row.wing.as_deref().is_some_and(|w| w != "general") {
            continue;
        }
        let content = &row.content;
        let key = &row.key;
        let current_hall = &row.hall;
        let decision_polarity = row.decision_polarity;
        let entity_density = row.entity_density;
        let temporal_specificity = row.temporal_specificity;
        let content_lower = content.to_lowercase();
        let key_lower = key.to_lowercase();
        let mut suggested_wing = None;
        let mut suggested_hall = current_hall.clone();
        let mut reason = String::new();

        // Try to match against known wings
        for &(wing, ref spaced) in &sorted_wings {
            let exact_key_hit = key_lower.contains(wing);
            let exact_content_hit = content_lower.contains(wing);
            let spaced_hit = content_lower.contains(spaced);
            let repeated_hit = wing.len() >= 5 && content_lower.matches(wing).count() >= 2;

            if exact_key_hit || spaced_hit || repeated_hit || (exact_content_hit && wing.len() >= 6)
            {
                suggested_wing = Some(wing.to_owned());
                reason = format!("content strongly mentions '{wing}'");
                break;
            }
        }

        // Use spectrogram dimensions for hall suggestion
        if let Some(dp) = decision_polarity {
            if dp.abs() > 0.5 {
                let hall = if dp > 0.0 { "discovery" } else { "advice" };
                suggested_hall = Some(hall.to_string());
                reason = format!("{reason}; high decision_polarity ({dp:.2})")
                    .trim_start_matches("; ")
                    .to_string();
            } else if let (Some(ed), Some(ts)) = (entity_density, temporal_specificity) {
                if ed > 0.5 && ts > 0.5 {
                    suggested_hall = Some("event".to_string());
                    reason = format!("{reason}; high entity_density+temporal_specificity")
                        .trim_start_matches("; ")
                        .to_string();
                } else if ed > 0.5 && ts < 0.3 {
                    suggested_hall = Some("fact".to_string());
                    reason = format!("{reason}; high entity_density, low temporal_specificity")
                        .trim_start_matches("; ")
                        .to_string();
                }
            }
        }

        let hall_changed = suggested_hall.as_deref() != current_hall.as_deref();
        if suggested_wing.is_some() || hall_changed {
            suggestions.push(ReclassificationSuggestion {
                key: key.clone(),
                current_wing: row.wing.clone(),
                current_hall: current_hall.clone(),
                suggested_wing: suggested_wing.or_else(|| row.wing.clone()),
                suggested_hall,
                reason,
            });
        }
    }

    suggestions.sort_unstable_by(|a, b| a.key.cmp(&b.key));
    suggestions
}
