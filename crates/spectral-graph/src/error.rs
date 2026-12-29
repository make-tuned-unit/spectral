//! Error types for spectral-graph.

use thiserror::Error;

/// Errors produced by the spectral-graph crate.
#[derive(Debug, Error)]
pub enum Error {
    /// Error from spectral-core.
    #[error(transparent)]
    Core(#[from] spectral_core::Error),

    /// SQLite database error (graph store).
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),

    /// I/O error.
    #[error(transparent)]
    Io(#[from] std::io::Error),

    /// TOML deserialization error.
    #[error("toml: {0}")]
    Toml(#[from] toml::de::Error),

    /// Ontology validation error.
    #[error("ontology: {0}")]
    Ontology(String),

    /// Schema or data conversion error.
    #[error("schema: {0}")]
    Schema(String),

    /// A read found that a write landed while it gathered its answer. No
    /// delivery, retrieval event or feedback was recorded for it. Turns and
    /// the calls on the `spectral` crate's `Brain` ask again by themselves,
    /// at least six times and for at least half a second, before they
    /// return this. A call on this crate's `Brain` returns it at once.
    #[error("changed while reading, ask again: {0}")]
    Changed(String),

    /// The brain was opened read-only; write APIs are unavailable.
    #[error("read-only brain: '{0}' is not available (opened with read_only = true)")]
    ReadOnly(&'static str),

    /// Another connection was using these databases, so deleted text may still
    /// be on disk. Let it finish or close it, then call `vacuum` again.
    #[error("vacuum incomplete: another connection is using {}; deleted text may still be on disk", databases.join(", "))]
    VacuumBlocked {
        /// File names of the databases that could not be rewritten.
        databases: Vec<&'static str>,
    },

    /// Subject or object could not be resolved to an ontology entity.
    #[error("unresolved mention: '{mention}'")]
    UnresolvedMention {
        /// The mention text that could not be resolved.
        mention: String,
        /// Canonical name of nearest match, if any was within 0.5 similarity.
        nearest: Option<String>,
    },

    /// Predicate is unknown or types don't match domain/range constraints.
    #[error("invalid predicate '{predicate}' for {subject_type} -> {object_type}")]
    InvalidPredicate {
        /// The predicate name.
        predicate: String,
        /// The subject entity type.
        subject_type: String,
        /// The object entity type.
        object_type: String,
    },

    /// Entity type cannot be inferred because the predicate has multiple valid domain or range types.
    #[error("ambiguous entity type for '{mention}': predicate '{predicate}' allows types {allowed:?}. Use assert_typed() to specify explicitly.")]
    AmbiguousEntityType {
        mention: String,
        predicate: String,
        allowed: Vec<String>,
    },

    /// No LLM client configured for an operation that requires one.
    #[error("no LLM client configured; ingest_text requires a client. Set BrainConfig.llm_client or use BrainBuilder::llm_client().")]
    MissingLlmClient,

    /// LLM call failed.
    #[error("llm: {0}")]
    Llm(String),
}

impl Error {
    /// Keep a change during the read apart from every other failure. Only
    /// that one goes away by asking again.
    pub(crate) fn from_read(e: anyhow::Error, what: impl FnOnce(String) -> String) -> Self {
        let changed = e.is::<spectral_ingest::sqlite_store::encounter::Changed>();
        let text = what(e.to_string());
        if changed {
            Self::Changed(text)
        } else {
            Self::Schema(text)
        }
    }
}
