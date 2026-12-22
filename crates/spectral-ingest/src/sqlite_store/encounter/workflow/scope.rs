use super::{SqliteStore, WorkflowEvidence};
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use spectral_core::visibility::Visibility;

impl SqliteStore {
    /// Verify the exact view used by a workflow before attaching it to a
    /// delivery. A stale snapshot never silently switches sessions or clocks.
    pub fn verify_workflow(
        &self,
        evidence: &WorkflowEvidence,
        visibility: Visibility,
        now: DateTime<Utc>,
        active_session: Option<&str>,
    ) -> Result<()> {
        evidence
            .index
            .scope
            .verify(self, visibility, now, active_session)
            .context("workflow history or scope changed, rebuild its index")
    }
}
