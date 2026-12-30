//! SQLite-backed entity/knowledge graph store.
//!
//! Replaces the former Kuzu-backed `KuzuStore`. Kuzu was archived upstream
//! (continued as LadybugDB) and, measured on real LongMemEval, its graph
//! retrieval path was *inferior* to cascade (see
//! docs/internal/graph-vs-cascade-retrieval-2026-07-14.md). The graph surface
//! is small — entity/triple/mention writes plus a 2-hop `neighborhood()` read,
//! all off the default recall path — so it collapses cleanly onto the SQLite
//! store the Brain already runs, dropping a second embedded engine, its mmap
//! contention, and its abort bug.
//!
//! The public API is preserved verbatim so callers are unaffected.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};

use spectral_core::entity_id::EntityId;
use spectral_core::identity::BrainId;
use spectral_core::visibility::Visibility;

use crate::Error;

mod observations;
mod sources;
pub(crate) use sources::GraphView;
use sources::Origin;

/// A node in the knowledge graph.
#[derive(Debug, Clone)]
pub struct Entity {
    /// Content-addressed entity identifier.
    pub id: EntityId,
    /// Entity type (e.g. "person", "project").
    pub entity_type: String,
    /// Canonical name.
    pub canonical: String,
    /// Visibility level.
    pub visibility: Visibility,
    /// When the entity was first created.
    pub created_at: DateTime<Utc>,
    /// When the entity was last updated.
    pub updated_at: DateTime<Utc>,
    /// Importance weight (default 1.0).
    pub weight: f64,
    /// Optional human-readable description (set by Librarian).
    pub description: Option<String>,
}

/// One live object in a `(subject, predicate)` slot: its row identity, the
/// object entity, and when it was asserted.
pub type LiveObject = (i64, EntityId, DateTime<Utc>);

/// A `(subject, predicate)` slot and every object currently live in it.
pub type LiveSlot = (EntityId, String, Vec<LiveObject>);

/// A directed edge in the knowledge graph.
#[derive(Debug, Clone)]
pub struct Triple {
    /// Source entity.
    pub from: EntityId,
    /// Target entity.
    pub to: EntityId,
    /// Predicate name (e.g. "works_on").
    pub predicate: String,
    /// Confidence score in [0, 1].
    pub confidence: f64,
    /// Blake3 hash of the source document, if any.
    pub source_doc_id: Option<[u8; 32]>,
    /// Brain that asserted this triple.
    pub source_brain_id: BrainId,
    /// When the assertion was made.
    pub asserted_at: DateTime<Utc>,
    /// Visibility level.
    pub visibility: Visibility,
    /// Importance weight (default 1.0).
    pub weight: f64,
}

/// A Document node surfaced during neighborhood traversal.
#[derive(Debug, Clone)]
pub struct DocumentNode {
    /// Blake3 content hash (primary key).
    pub id: [u8; 32],
    /// Source identifier (filename, URI, etc.).
    pub source: String,
    /// When the document was ingested.
    pub ingested_at: DateTime<Utc>,
    /// Visibility level.
    pub visibility: Visibility,
}

/// Result of a neighborhood BFS traversal.
#[derive(Debug)]
pub struct Neighborhood {
    /// All visited entities (including the start).
    pub entities: Vec<Entity>,
    /// All triples connecting visited entities (deduplicated).
    pub triples: Vec<Triple>,
    /// Documents that mention entities in the neighborhood (terminal — not further expanded).
    pub documents: Vec<DocumentNode>,
    /// True when traversal stopped at a budget rather than exhausting the
    /// reachable set, so callers can tell a complete neighborhood from a
    /// clipped one instead of assuming completeness.
    pub truncated: bool,
}

/// SQLite-backed knowledge-graph store.
pub struct GraphStore {
    conn: Mutex<Connection>,
    // Read-only handles may be inspecting a database from before the
    // first writer installed the per-audience origins.
    origins: bool,
}

impl std::fmt::Debug for GraphStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GraphStore").finish_non_exhaustive()
    }
}

/// How long a connection waits for a competing writer before returning
/// SQLITE_BUSY. SQLite's default is 0 — the first contention fails outright.
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

impl GraphStore {
    /// Open or create a graph database at the given path. Runs schema creation.
    pub fn open(path: &Path) -> Result<Self, Error> {
        let conn = Connection::open(path)?;
        // `graph.sqlite` previously ran on SQLite's default rollback journal
        // while `memory.db` and `recognition.db` ran WAL. Two consequences,
        // both silent: every graph write took an EXCLUSIVE lock that blocked
        // graph readers, and the `wal_checkpoint(TRUNCATE)` calls in `vacuum`
        // — which the D4 deletion guarantee depends on — were no-ops on a
        // non-WAL file. `journal_mode` is persistent, so an existing DELETE-mode
        // database is migrated to WAL by this statement on first open.
        Self::apply_pragmas(&conn)?;
        create_schema(&conn)?;
        Ok(Self {
            origins: true,
            conn: Mutex::new(conn),
        })
    }

    /// Connection pragmas shared by every writable open. `busy_timeout` is set
    /// on read-only handles too: SQLite defaults it to 0, so any contention
    /// returns SQLITE_BUSY immediately instead of waiting.
    fn apply_pragmas(conn: &Connection) -> Result<(), Error> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous  = NORMAL;
             PRAGMA temp_store   = MEMORY;",
        )?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        Ok(())
    }

    /// Open an existing graph database read-only. No DDL runs; writes fail at
    /// the engine level. Fails if the database does not exist.
    pub fn open_read_only(path: &Path) -> Result<Self, Error> {
        if !path.exists() {
            return Err(Error::Schema(format!(
                "read-only open requires an existing graph database: {} not found",
                path.display()
            )));
        }
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        Ok(Self {
            origins: observations::available(&conn)?,
            conn: Mutex::new(conn),
        })
    }

    /// Create an in-memory graph database (useful for tests).
    pub fn in_memory() -> Result<Self, Error> {
        let conn = Connection::open_in_memory()?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        create_schema(&conn)?;
        Ok(Self {
            origins: true,
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>, Error> {
        self.conn
            .lock()
            .map_err(|_| Error::Schema("graph store mutex poisoned".into()))
    }

    /// Physically erase logically-deleted rows from the graph database file
    /// (deletion-guarantees claim D4): truncating WAL checkpoint, then
    /// `VACUUM`. Part of `Brain::vacuum`.
    pub(crate) fn vacuum(&self) -> Result<(), Error> {
        let conn = self.lock()?;
        spectral_ingest::sqlite_store::rebuild(&conn)?;
        Ok(())
    }

    /// Insert or update an entity. Idempotent on EntityId. Preserves an existing
    /// description (that is owned by `set_entity_description`). A second
    /// assertion at the same visibility must not move the origin forward.
    /// Do not backdate a change of visibility.
    pub fn upsert_entity(&self, entity: &Entity) -> Result<(), Error> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO entity
                 (id, entity_type, canonical, visibility, created_at, updated_at, weight)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
                 entity_type = excluded.entity_type,
                 canonical   = excluded.canonical,
                 visibility  = excluded.visibility,
                 source_version = NULL,
                 created_at  = CASE WHEN entity.visibility = excluded.visibility
                                    AND entity.source_version IS NULL
                                    THEN entity.created_at ELSE excluded.created_at END,
                 updated_at  = excluded.updated_at,
                 weight      = excluded.weight",
            params![
                entity.id.as_bytes().to_vec(),
                entity.entity_type,
                entity.canonical,
                visibility_to_str(entity.visibility),
                entity.created_at.to_rfc3339(),
                entity.updated_at.to_rfc3339(),
                entity.weight,
            ],
        )?;
        Ok(())
    }

    /// Look up an entity by its EntityId.
    pub fn get_entity(&self, id: &EntityId) -> Result<Option<Entity>, Error> {
        let conn = self.lock()?;
        get_entity_conn(&conn, id)
    }

    /// Set the description on an entity. Idempotent. If the entity does not yet
    /// exist, a stub row is created (matching the prior MERGE semantics).
    pub fn set_entity_description(&self, id: &EntityId, description: &str) -> Result<(), Error> {
        let conn = self.lock()?;
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO entity
                 (id, entity_type, canonical, visibility, created_at, updated_at, weight, description)
             VALUES (?1, '', '', 'private', ?2, ?2, 1.0, ?3)
             ON CONFLICT(id) DO UPDATE SET description = excluded.description",
            params![id.as_bytes().to_vec(), now, description],
        )?;
        Ok(())
    }

    /// Insert a triple between two existing entities. Matches the prior
    /// semantics: the edge is created only if both endpoints exist, and
    /// duplicate edges are permitted (dedup happens on read).
    pub fn insert_triple(&self, triple: &Triple) -> Result<(), Error> {
        let conn = self.lock()?;
        observations::assert_edge(&conn, triple, false, None, None)?;
        Ok(())
    }

    /// Insert a triple for a *functional* predicate, retiring any conflicting
    /// live assertion for the same `(subject, predicate)`.
    ///
    /// Deterministic supersession: the decision is made on the entity pair and
    /// predicate name alone — no embedding, no similarity threshold, no LLM
    /// call. Reasserting a live value at its current or narrower visibility
    /// is idempotent. An explicit wider assertion starts a new interval. If it
    /// points at a different object, that row's validity interval is closed at
    /// `asserted_at` and the new assertion becomes the live one.
    ///
    /// Superseded rows are retired, never deleted, so
    /// [`find_triples_as_of`](Self::find_triples_as_of) can still answer
    /// historical questions.
    ///
    /// Returns the number of assertions retired (0 or, for data that predates
    /// the invariant, more than 1).
    pub fn insert_triple_superseding(&self, triple: &Triple) -> Result<usize, Error> {
        self.insert_triple_superseding_by(triple, None)
    }

    /// [`insert_triple_superseding`](Self::insert_triple_superseding) with an
    /// `agent` label recorded on every assertion it retires.
    ///
    /// Use it to distinguish a human/deterministic assertion from an automated
    /// proposal (e.g. `"librarian-7b"`), so a bad automated retirement can be
    /// found and undone with [`undo_supersession`](Self::undo_supersession)
    /// without disturbing anything a person asserted.
    pub fn insert_triple_superseding_by(
        &self,
        triple: &Triple,
        agent: Option<&str>,
    ) -> Result<usize, Error> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let retired = observations::assert_edge(&tx, triple, true, agent, None)?;
        tx.commit()?;
        Ok(retired)
    }

    /// Retire every live assertion for `(from, predicate)` whose object is not
    /// `keep`, recording `agent` and pointing each retirement at the surviving
    /// assertion.
    ///
    /// Unlike [`insert_triple_superseding`](Self::insert_triple_superseding)
    /// this asserts nothing new — it resolves a conflict among facts that are
    /// already present, which is exactly what an adjudicator is allowed to do.
    /// Returns the number retired; 0 if `keep` is not live for that slot, so a
    /// stale verdict cannot silently empty it.
    pub fn retire_conflicting_objects(
        &self,
        from: &EntityId,
        predicate: &str,
        keep: &EntityId,
        agent: &str,
    ) -> Result<usize, Error> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let from_blob = from.as_bytes().to_vec();
        let keep_blob = keep.as_bytes().to_vec();

        let survivor: Option<i64> = tx
            .query_row(
                "SELECT rowid FROM triple
                 WHERE from_id = ?1 AND predicate = ?2 AND to_id = ?3 AND valid_to IS NULL
                 LIMIT 1",
                params![from_blob, predicate, keep_blob],
                |r| r.get(0),
            )
            .optional()?;
        let Some(survivor_rowid) = survivor else {
            tx.commit()?;
            return Ok(0);
        };

        let retired = tx.execute(
            "UPDATE triple
                SET valid_to = ?1, superseded_by = ?2, superseded_by_agent = ?3
             WHERE from_id = ?4 AND predicate = ?5 AND to_id <> ?6 AND valid_to IS NULL",
            params![
                Utc::now().to_rfc3339(),
                survivor_rowid,
                agent,
                from_blob,
                predicate,
                keep_blob
            ],
        )?;
        tx.commit()?;
        Ok(retired)
    }

    /// Reverse one supersession event: reinstate everything the assertion at
    /// `superseding_rowid` retired, and retire that assertion itself.
    ///
    /// This is the undo for a wrong call — an automated adjudicator retiring a
    /// fact that was actually still true. It is a swap, not a plain
    /// un-retirement: reinstating the old value while leaving the new one live
    /// would put two live objects on a functional predicate, breaking the very
    /// invariant supersession exists to hold.
    ///
    /// Returns the number of assertions reinstated.
    pub fn undo_supersession(&self, superseding_rowid: i64) -> Result<usize, Error> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let reinstated = tx.execute(
            "UPDATE triple
                SET valid_to = NULL, superseded_by = NULL, superseded_by_agent = NULL
             WHERE superseded_by = ?1",
            params![superseding_rowid],
        )?;
        if reinstated > 0 {
            tx.execute(
                "UPDATE triple SET valid_to = ?1 WHERE rowid = ?2 AND valid_to IS NULL",
                params![Utc::now().to_rfc3339(), superseding_rowid],
            )?;
        }
        tx.commit()?;
        Ok(reinstated)
    }

    /// Live `(subject, predicate)` groups holding more than one object, with
    /// each object's rowid. Purely structural — no similarity, no model.
    ///
    /// On a predicate the ontology marks `single_valued` this cannot happen;
    /// these are the *undeclared* cases, where the store genuinely does not
    /// know whether the values accumulate ("attended") or the newer one
    /// replaced the older ("lives_in"). That question needs judgement, so this
    /// exists to hand an adjudicator a small, pre-filtered set instead of the
    /// whole graph.
    pub fn multi_valued_live_groups(&self, limit: usize) -> Result<Vec<LiveSlot>, Error> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT from_id, predicate, rowid, to_id, asserted_at
             FROM triple
             WHERE valid_to IS NULL
               AND (from_id, predicate) IN (
                   SELECT from_id, predicate FROM triple
                   WHERE valid_to IS NULL
                   GROUP BY from_id, predicate
                   HAVING COUNT(*) > 1
               )
             ORDER BY from_id, predicate, asserted_at, rowid",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Vec<u8>>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;

        let mut grouped: Vec<LiveSlot> = Vec::new();
        for row in rows {
            let (from, predicate, rowid, to, asserted) = row?;
            let from_id = entity_id_from_blob(&from)?;
            let to_id = entity_id_from_blob(&to)?;
            let ts = DateTime::parse_from_rfc3339(&asserted)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now());
            match grouped.last_mut() {
                Some((f, p, objs)) if *f == from_id && *p == predicate => {
                    objs.push((rowid, to_id, ts))
                }
                _ => {
                    if grouped.len() >= limit {
                        break;
                    }
                    grouped.push((from_id, predicate, vec![(rowid, to_id, ts)]));
                }
            }
        }
        Ok(grouped)
    }

    /// Triples that were live at `as_of`, i.e. asserted no later than it and
    /// not yet superseded by then. The historical counterpart to
    /// [`find_triples`](Self::find_triples), which answers "what is true now".
    pub fn find_triples_as_of(
        &self,
        from: Option<&EntityId>,
        to: Option<&EntityId>,
        predicate: Option<&str>,
        as_of: DateTime<Utc>,
    ) -> Result<Vec<Triple>, Error> {
        let all = self.find_triples_including_superseded(from, to, predicate)?;
        let mut current = Vec::new();
        for (triple, valid_to) in all {
            if triple.asserted_at <= as_of
                && valid_to
                    .as_deref()
                    .map(parse_dt)
                    .transpose()?
                    .is_none_or(|end| as_of < end)
            {
                current.push(triple);
            }
        }
        Ok(current)
    }

    /// Find triples matching a pattern. `None` values are wildcards.
    pub fn find_triples(
        &self,
        from: Option<&EntityId>,
        to: Option<&EntityId>,
        predicate: Option<&str>,
    ) -> Result<Vec<Triple>, Error> {
        let conn = self.lock()?;
        let mut conditions = Vec::new();
        let mut vals: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(f) = from {
            conditions.push(format!("from_id = ?{}", vals.len() + 1));
            vals.push(f.as_bytes().to_vec().into());
        }
        if let Some(t) = to {
            conditions.push(format!("to_id = ?{}", vals.len() + 1));
            vals.push(t.as_bytes().to_vec().into());
        }
        if let Some(p) = predicate {
            conditions.push(format!("predicate = ?{}", vals.len() + 1));
            vals.push(p.to_string().into());
        }
        // Currently-valid assertions only. Rows written before the
        // bi-temporal migration have NULL `valid_to`, so they stay visible.
        conditions.push("valid_to IS NULL".to_string());
        let where_clause = format!(" WHERE {}", conditions.join(" AND "));
        let sql = format!(
            "SELECT from_id, to_id, predicate, confidence, source_doc_id,
                    source_brain_id, asserted_at, visibility, weight
             FROM triple{where_clause}"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| Ok(triple_from_row(r)))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r??);
        }
        Ok(out)
    }

    /// Administrative lookup by content hash. May include unrelated copies
    /// and stale extractions. Use Brain::triples_from_memory for live sources.
    pub fn find_triples_by_doc(&self, doc: &[u8; 32]) -> Result<Vec<Triple>, Error> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT from_id, to_id, predicate, confidence, source_doc_id,
                    source_brain_id, asserted_at, visibility, weight
             FROM triple WHERE source_doc_id = ?1 AND valid_to IS NULL",
        )?;
        let rows = stmt.query_map(rusqlite::params![doc.to_vec()], |r| Ok(triple_from_row(r)))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r??);
        }
        Ok(out)
    }

    pub(crate) fn find_triples_by_version(
        &self,
        source: spectral_ingest::sqlite_store::encounter::GraphSource,
        mut view: GraphView<'_>,
    ) -> Result<Vec<Triple>, Error> {
        if !self.origins {
            return Ok(Vec::new());
        }
        let reader = self.lock()?;
        let conn = reader.unchecked_transaction()?;
        let mut stmt = conn.prepare_cached(
            "SELECT from_id,to_id,predicate,confidence,source_doc_id,source_brain_id,
                    asserted_at,visibility,weight,valid_to,superseded_by,source_version
             FROM triple WHERE source_version=?1 AND source_doc_id=?2 ORDER BY rowid",
        )?;
        let mut rows = stmt.query(params![source.version, source.document])?;
        let mut edges = Vec::new();
        while let Some(row) = rows.next()? {
            if let Some((edge, _)) = scoped_edge(&conn, row, &mut view)? {
                edges.push(edge);
            }
        }
        view.validate()?;
        Ok(edges)
    }

    /// Every assertion matching the pattern, live or retired, paired with its
    /// `valid_to` (`None` = still live). The raw ledger behind
    /// [`find_triples`](Self::find_triples) and
    /// [`find_triples_as_of`](Self::find_triples_as_of).
    pub fn find_triples_including_superseded(
        &self,
        from: Option<&EntityId>,
        to: Option<&EntityId>,
        predicate: Option<&str>,
    ) -> Result<Vec<(Triple, Option<String>)>, Error> {
        let conn = self.lock()?;
        let mut conditions = Vec::new();
        let mut vals: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(f) = from {
            conditions.push(format!("from_id = ?{}", vals.len() + 1));
            vals.push(f.as_bytes().to_vec().into());
        }
        if let Some(t) = to {
            conditions.push(format!("to_id = ?{}", vals.len() + 1));
            vals.push(t.as_bytes().to_vec().into());
        }
        if let Some(p) = predicate {
            conditions.push(format!("predicate = ?{}", vals.len() + 1));
            vals.push(p.to_string().into());
        }
        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", conditions.join(" AND "))
        };
        let sql = format!(
            "SELECT from_id, to_id, predicate, confidence, source_doc_id,
                    source_brain_id, asserted_at, visibility, weight, valid_to
             FROM triple{where_clause}"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
            Ok((triple_from_row(r), r.get::<_, Option<String>>(9)?))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (t, valid_to) = r?;
            out.push((t?, valid_to));
        }
        Ok(out)
    }

    /// Largest frontier a single BFS hop will expand, and the ceiling on
    /// accumulated edges. A hub entity at 2 hops can otherwise reach O(E) and
    /// materialise every edge into memory while holding the graph lock, so a
    /// single pathological seed stalls every other graph reader and writer.
    /// Expansion stops at the budget and reports truncation rather than
    /// silently returning a partial neighborhood.
    const MAX_FRONTIER: usize = 512;
    const MAX_TRIPLES: usize = 10_000;

    /// BFS up to `max_hops` from a starting entity. Returns visited entities and
    /// the triples that connect them, plus documents mentioning any visited
    /// entity (terminal, capped).
    ///
    /// The walk limits the frontier per hop and the total number of triples.
    /// [`Neighborhood::truncated`] reports whether a limit was reached.
    /// For a restricted reader use [`Self::neighborhood_scoped`].
    pub fn neighborhood(&self, start: &EntityId, max_hops: u32) -> Result<Neighborhood, Error> {
        self.neighborhood_scoped(start, max_hops, Visibility::Private, Utc::now())
    }

    /// Only visible, live paths can contribute a node, edge, document or
    /// traversal cost. An inaccessible seed cannot expose its neighbors.
    pub fn neighborhood_scoped(
        &self,
        start: &EntityId,
        max_hops: u32,
        scope: Visibility,
        at: DateTime<Utc>,
    ) -> Result<Neighborhood, Error> {
        let reader = self.lock()?;
        let conn = reader.unchecked_transaction()?;
        let mut view = GraphView::new(scope, at, None, None);
        Ok(self.walk(&conn, start, max_hops, &mut view)?.0)
    }

    /// Use one graph snapshot and one source cache for the whole query.
    pub(crate) fn visit_neighborhoods(
        &self,
        seeds: impl Iterator<Item = EntityId>,
        max_hops: u32,
        mut view: GraphView<'_>,
        mut visit: impl FnMut(EntityId, Neighborhood, Vec<Option<String>>),
    ) -> Result<(), Error> {
        let reader = self.lock()?;
        let conn = reader.unchecked_transaction()?;
        for seed in seeds {
            let (hood, sources) = self.walk(&conn, &seed, max_hops, &mut view)?;
            if !hood.entities.is_empty() {
                visit(seed, hood, sources);
            }
        }
        view.validate()
    }

    fn walk(
        &self,
        conn: &Connection,
        start: &EntityId,
        max_hops: u32,
        view: &mut GraphView<'_>,
    ) -> Result<(Neighborhood, Vec<Option<String>>), Error> {
        let (scope, at) = (view.scope, view.at);
        let mut sources = Vec::new();
        let mut truncated = false;
        let mut visited = HashSet::new();
        let mut seen_edges: HashSet<(EntityId, EntityId, String)> = HashSet::new();
        let mut all_entities = Vec::new();
        let mut all_triples = Vec::new();

        let Some(seed) = observations::visible_entity(conn, self.origins, start, view)? else {
            return Ok((
                Neighborhood {
                    entities: vec![],
                    triples: vec![],
                    documents: vec![],
                    truncated: false,
                },
                sources,
            ));
        };
        all_entities.push(seed);
        visited.insert(*start);
        let mut frontier = vec![*start];

        for _ in 0..max_hops {
            if frontier.is_empty() {
                break;
            }
            let mut next_frontier = Vec::new();
            'hop: for id in &frontier {
                for outgoing in [true, false] {
                    // Stop resolving sources as soon as the budget fills.
                    let mut edges = directed(conn, outgoing, self.origins)?;
                    let mut rows = edges.query([id.as_bytes().as_slice()])?;
                    while let Some(row) = rows.next()? {
                        let Some((triple, source)) = scoped_edge(conn, row, view)? else {
                            continue;
                        };
                        let other = if outgoing { triple.to } else { triple.from };
                        if !visited.contains(&other) {
                            let Some(entity) =
                                observations::visible_entity(conn, self.origins, &other, view)?
                            else {
                                continue;
                            };
                            visited.insert(other);
                            next_frontier.push(other);
                            all_entities.push(entity);
                        }
                        let key = (triple.from, triple.to, triple.predicate.clone());
                        if seen_edges.insert(key) {
                            sources.push(source);
                            all_triples.push(triple);
                        }
                        if all_triples.len() >= Self::MAX_TRIPLES
                            || next_frontier.len() >= Self::MAX_FRONTIER
                        {
                            truncated = true;
                            break 'hop;
                        }
                    }
                }
            }
            frontier = next_frontier;
        }
        if truncated {
            tracing::warn!(
                start = %start,
                triples = all_triples.len(),
                "neighborhood hit its traversal budget; result is truncated"
            );
        }

        // Documents mentioning any visited entity (terminal — not expanded).
        const MAX_DOCUMENTS: usize = 100;
        let mut seen_docs: HashSet<[u8; 32]> = HashSet::new();
        let mut all_documents = Vec::new();
        // `visited` is a HashSet, so iterating it directly made WHICH documents
        // survive the MAX_DOCUMENTS cap depend on randomly-seeded hash order.
        // Sort first: same graph, same documents, every run.
        let mut visited_ordered: Vec<EntityId> = visited.iter().copied().collect();
        visited_ordered.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        let mut mentions = conn.prepare_cached(if self.origins {
            observations::SCOPED_DOCUMENTS
        } else {
            observations::PRIMARY_DOCUMENTS
        })?;
        'doc_scan: for entity_id in &visited_ordered {
            let mut rows = mentions.query(params![entity_id.as_bytes().as_slice()])?;
            while let Some(row) = rows.next()? {
                let doc = document_from_row(row)?;
                if doc.visibility.allows(scope)
                    && doc.ingested_at <= at
                    && parse_dt(&row.get::<_, String>(4)?)? <= at
                    && seen_docs.insert(doc.id)
                {
                    all_documents.push(doc);
                    if all_documents.len() >= MAX_DOCUMENTS {
                        break 'doc_scan;
                    }
                }
            }
        }

        Ok((
            Neighborhood {
                entities: all_entities,
                triples: all_triples,
                documents: all_documents,
                truncated,
            },
            sources,
        ))
    }

    /// Upsert a document node.
    pub fn upsert_document(
        &self,
        id: &[u8; 32],
        source: &str,
        visibility: Visibility,
    ) -> Result<(), Error> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO document (id, source, ingested_at, visibility)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
                 source = excluded.source,
                 ingested_at = CASE WHEN document.visibility = excluded.visibility
                                        AND document.source = excluded.source
                                    THEN document.ingested_at ELSE excluded.ingested_at END,
                 visibility = excluded.visibility",
            params![
                id.to_vec(),
                source,
                Utc::now().to_rfc3339(),
                visibility_to_str(visibility),
            ],
        )?;
        Ok(())
    }

    /// Insert a Mentions edge from a document to an entity. Created only if both
    /// endpoints exist; idempotent on the (doc, entity) pair.
    pub fn insert_mention(
        &self,
        doc_id: &[u8; 32],
        entity_id: &EntityId,
        span_start: i64,
        span_end: i64,
    ) -> Result<(), Error> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO mention (doc_id, entity_id, span_start, span_end, extracted_at)
             SELECT ?1, ?2, ?3, ?4, ?5
             WHERE EXISTS (SELECT 1 FROM document WHERE id = ?1)
               AND EXISTS (SELECT 1 FROM entity WHERE id = ?2)
             ON CONFLICT(doc_id, entity_id) DO UPDATE SET
                 span_start = excluded.span_start,
                 span_end = excluded.span_end",
            params![
                doc_id.to_vec(),
                entity_id.as_bytes().to_vec(),
                span_start,
                span_end,
                Utc::now().to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    /// Count Mentions edges from a document to an entity (0 or 1, since the pair
    /// is unique).
    pub fn count_mentions(&self, doc_id: &[u8; 32], entity_id: &EntityId) -> Result<usize, Error> {
        let conn = self.lock()?;
        let sql = if self.origins {
            "SELECT EXISTS(SELECT 1 FROM mention WHERE doc_id=?1 AND entity_id=?2
                       UNION ALL SELECT 1 FROM mention_origin WHERE doc_id=?1 AND entity_id=?2)"
        } else {
            "SELECT count(*) FROM mention WHERE doc_id=?1 AND entity_id=?2"
        };
        let n: i64 = conn.query_row(
            sql,
            params![doc_id.as_slice(), entity_id.as_bytes().as_slice()],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }
}

// --- Schema ---

fn create_schema(conn: &Connection) -> Result<(), Error> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS entity (
             id           BLOB PRIMARY KEY,
             entity_type  TEXT NOT NULL,
             canonical    TEXT NOT NULL,
             visibility   TEXT NOT NULL,
             created_at   TEXT NOT NULL,
             updated_at   TEXT NOT NULL,
             weight       REAL NOT NULL DEFAULT 1.0,
             description  TEXT
         );
         CREATE TABLE IF NOT EXISTS document (
             id           BLOB PRIMARY KEY,
             source       TEXT NOT NULL,
             ingested_at  TEXT NOT NULL,
             visibility   TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS triple (
             from_id         BLOB NOT NULL,
             to_id           BLOB NOT NULL,
             predicate       TEXT NOT NULL,
             confidence      REAL NOT NULL,
             source_doc_id   BLOB,
             source_brain_id BLOB NOT NULL,
             asserted_at     TEXT NOT NULL,
             visibility      TEXT NOT NULL,
             weight          REAL NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_triple_from ON triple(from_id);
         CREATE INDEX IF NOT EXISTS idx_triple_to   ON triple(to_id);
         CREATE INDEX IF NOT EXISTS idx_triple_sp   ON triple(from_id, predicate);
         CREATE TABLE IF NOT EXISTS mention (
             doc_id       BLOB NOT NULL,
             entity_id    BLOB NOT NULL,
             span_start   INTEGER NOT NULL,
             span_end     INTEGER NOT NULL,
             extracted_at TEXT NOT NULL,
             PRIMARY KEY (doc_id, entity_id)
         );
         CREATE INDEX IF NOT EXISTS idx_mention_entity ON mention(entity_id);",
    )?;
    migrate_bitemporal_triple(conn)?;
    observations::install(conn)?;
    Ok(())
}

/// Add the bi-temporal validity columns to `triple`, idempotently.
///
/// `asserted_at` is *transaction* time — when this brain learned the fact.
/// `valid_to` adds *valid* time — when the fact stopped being true. Separating
/// them is the standard bi-temporal split (Snodgrass & Ahn, 1985) and is what
/// lets a superseded fact be retired without being deleted, so history and
/// as-of queries survive.
///
/// Existing rows get `valid_to = NULL`, i.e. still valid, so an upgraded brain
/// behaves exactly as before until something is actually superseded.
fn migrate_bitemporal_triple(conn: &Connection) -> Result<(), Error> {
    let mut have_valid_to = false;
    {
        let mut stmt = conn.prepare("PRAGMA table_info(triple)")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
        for r in rows {
            if r? == "valid_to" {
                have_valid_to = true;
            }
        }
    }
    if !have_valid_to {
        // NULL = open interval = currently valid.
        conn.execute_batch(
            "ALTER TABLE triple ADD COLUMN valid_to TEXT;
             CREATE INDEX IF NOT EXISTS idx_triple_active
                 ON triple(from_id, predicate) WHERE valid_to IS NULL;",
        )?;
    }

    // Supersession provenance. Separate check so a brain migrated by an
    // earlier build (valid_to only) still picks these up.
    let mut have_superseded_by = false;
    {
        let mut stmt = conn.prepare("PRAGMA table_info(triple)")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
        for r in rows {
            if r? == "superseded_by" {
                have_superseded_by = true;
            }
        }
    }
    if !have_superseded_by {
        // `superseded_by` is the rowid of the assertion that replaced this one,
        // so a retirement can be traced to its cause and undone. `agent`
        // records *who* decided — a human assertion and a 7B librarian's
        // proposal must be distinguishable after the fact.
        conn.execute_batch(
            "ALTER TABLE triple ADD COLUMN superseded_by INTEGER;
             ALTER TABLE triple ADD COLUMN superseded_by_agent TEXT;",
        )?;
    }
    Ok(())
}

// --- Private query helpers (operate on a locked connection) ---

fn get_entity_conn(conn: &Connection, id: &EntityId) -> Result<Option<Entity>, Error> {
    conn.query_row(
        "SELECT id, entity_type, canonical, visibility, created_at, updated_at, weight, description
         FROM entity WHERE id = ?1",
        params![id.as_bytes().to_vec()],
        |r| Ok(entity_from_row(r)),
    )
    .optional()?
    .transpose()
}

fn directed(
    conn: &Connection,
    outgoing: bool,
    origins: bool,
) -> Result<rusqlite::CachedStatement<'_>, Error> {
    let endpoint = if outgoing { "from_id" } else { "to_id" };
    // A read-only database may predate supersession and source versions.
    let links = if origins {
        "superseded_by, source_version"
    } else {
        "NULL, NULL"
    };
    Ok(conn.prepare_cached(&format!(
        "SELECT from_id, to_id, predicate, confidence, source_doc_id,
                source_brain_id, asserted_at, visibility, weight, valid_to, {links}
         FROM triple WHERE {endpoint}=?1 ORDER BY rowid"
    ))?)
}

fn scoped_edge(
    conn: &Connection,
    row: &rusqlite::Row<'_>,
    view: &mut GraphView<'_>,
) -> Result<Option<(Triple, Option<String>)>, Error> {
    let triple = triple_from_row(row)?;
    if !triple.visibility.allows(view.scope) || triple.asserted_at > view.at {
        return Ok(None);
    }
    if let Some(until) = row.get::<_, Option<String>>(9)? {
        if parse_dt(&until)? <= view.at
            && !observations::hidden_replacement(conn, &triple, row.get(10)?, view)?
        {
            return Ok(None);
        }
    }
    let source = match view.origin(row.get(11)?, triple.source_doc_id.as_ref())? {
        None => return Ok(None),
        Some(Origin::Independent) => None,
        Some(Origin::Memory(key)) => Some(key.to_owned()),
    };
    Ok(Some((triple, source)))
}

// --- Row parsing (each returns Result<T, Error> wrapped so rusqlite closures stay infallible) ---

fn entity_from_row(r: &rusqlite::Row<'_>) -> Result<Entity, Error> {
    let id_blob: Vec<u8> = r.get(0)?;
    let description: Option<String> = r.get(7)?;
    Ok(Entity {
        id: entity_id_from_blob(&id_blob)?,
        entity_type: r.get(1)?,
        canonical: r.get(2)?,
        visibility: str_to_visibility(&r.get::<_, String>(3)?)?,
        created_at: parse_dt(&r.get::<_, String>(4)?)?,
        updated_at: parse_dt(&r.get::<_, String>(5)?)?,
        weight: r.get(6)?,
        description: description.filter(|s| !s.is_empty()),
    })
}

fn triple_from_row(r: &rusqlite::Row<'_>) -> Result<Triple, Error> {
    let from_blob: Vec<u8> = r.get(0)?;
    let to_blob: Vec<u8> = r.get(1)?;
    let doc_blob: Option<Vec<u8>> = r.get(4)?;
    let brain_blob: Vec<u8> = r.get(5)?;
    Ok(Triple {
        from: entity_id_from_blob(&from_blob)?,
        to: entity_id_from_blob(&to_blob)?,
        predicate: r.get(2)?,
        confidence: r.get(3)?,
        source_doc_id: doc_blob.map(|v| blob32(&v)).transpose()?,
        source_brain_id: BrainId::from_bytes(blob32(&brain_blob)?),
        asserted_at: parse_dt(&r.get::<_, String>(6)?)?,
        visibility: str_to_visibility(&r.get::<_, String>(7)?)?,
        weight: r.get(8)?,
    })
}

fn document_from_row(r: &rusqlite::Row<'_>) -> Result<DocumentNode, Error> {
    let id_blob: Vec<u8> = r.get(0)?;
    Ok(DocumentNode {
        id: blob32(&id_blob)?,
        source: r.get(1)?,
        ingested_at: parse_dt(&r.get::<_, String>(2)?)?,
        visibility: str_to_visibility(&r.get::<_, String>(3)?)?,
    })
}

// --- Conversions ---

fn visibility_to_str(v: Visibility) -> &'static str {
    match v {
        Visibility::Private => "private",
        Visibility::Team => "team",
        Visibility::Org => "org",
        Visibility::Public => "public",
    }
}

fn str_to_visibility(s: &str) -> Result<Visibility, Error> {
    match s {
        "private" => Ok(Visibility::Private),
        "team" => Ok(Visibility::Team),
        "org" => Ok(Visibility::Org),
        "public" => Ok(Visibility::Public),
        _ => Err(Error::Schema(format!("invalid visibility: {s}"))),
    }
}

fn parse_dt(s: &str) -> Result<DateTime<Utc>, Error> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| Error::Schema(format!("invalid timestamp '{s}': {e}")))
}

fn blob32(v: &[u8]) -> Result<[u8; 32], Error> {
    v.try_into()
        .map_err(|_| Error::Schema(format!("expected 32-byte blob, got {} bytes", v.len())))
}

fn entity_id_from_blob(v: &[u8]) -> Result<EntityId, Error> {
    let bytes = blob32(v)?;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    hex.parse().map_err(Error::Core)
}
