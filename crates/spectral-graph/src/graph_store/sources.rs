//! Filter a graph walk by the caller's current, scoped memory evidence.
//! SQLite snapshots are per database. Recheck the memory revision after the
//! graph snapshot so a racing memory edit cannot produce a mixed answer.
use super::{DateTime, Error, Utc, Visibility};
use spectral_ingest::sqlite_store::SqliteStore;
use std::collections::HashMap;

pub(super) enum Origin<'a> {
    Independent,
    Memory(&'a str),
}

pub(crate) struct GraphView<'a> {
    pub(super) scope: Visibility,
    pub(super) at: DateTime<Utc>,
    session: Option<&'a str>,
    memory: Option<&'a SqliteStore>,
    revision: Option<((u64, i64), u64)>,
    sources: HashMap<[u8; 16], Option<(String, [u8; 32])>>,
}

impl<'a> GraphView<'a> {
    pub(crate) fn new(
        scope: Visibility,
        at: DateTime<Utc>,
        session: Option<&'a str>,
        memory: Option<&'a SqliteStore>,
    ) -> Self {
        Self {
            scope,
            at,
            session,
            memory,
            revision: None,
            sources: HashMap::new(),
        }
    }

    pub(super) fn origin(
        &mut self,
        version: Option<[u8; 16]>,
        document: Option<&[u8; 32]>,
    ) -> Result<Option<Origin<'_>>, Error> {
        let Some(version) = version else {
            // Earlier releases recorded a digest alone. It cannot prove
            // which occurrence supplied a live claim. Keep it available to
            // standalone graph inspectors, never guess a memory.
            return Ok((document.is_none() || self.memory.is_none()).then_some(Origin::Independent));
        };
        let Some(store) = self.memory else {
            return Ok(None);
        };
        if self.revision.is_none() {
            self.revision = Some(store.recognition_read_state().map_err(schema)?);
        }
        let source = match self.sources.entry(version) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => entry.insert(
                store
                    .resolve_graph_source(&version, self.scope, self.at, self.session)
                    .map_err(schema)?,
            ),
        };
        Ok(source.as_ref().and_then(|(key, digest)| {
            document
                .is_none_or(|d| d == digest)
                .then_some(Origin::Memory(key))
        }))
    }

    pub(super) fn validate(&self) -> Result<(), Error> {
        if let (Some(store), Some(revision)) = (self.memory, self.revision) {
            if store.recognition_read_state().map_err(schema)? != revision {
                return Err(Error::Changed(
                    "memory changed while resolving graph sources".into(),
                ));
            }
        }
        Ok(())
    }
}

fn schema(e: impl std::fmt::Display) -> Error {
    Error::Schema(e.to_string())
}
