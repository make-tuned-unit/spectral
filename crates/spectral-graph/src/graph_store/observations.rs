//! Asserting an edge or mentioning an existing entity is an observation,
//! not an administrative relabel. Preserve the original entity and document.
//! A different audience can reach only the metadata supplied at that scope.
use super::{
    entity_from_row, parse_dt, str_to_visibility, visibility_to_str, Connection, Entity, EntityId,
    Error, GraphStore, GraphView, Triple, Utc, Visibility,
};
use crate::canonicalize::MatchedMention;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use std::collections::HashSet;

pub(super) fn install(conn: &Connection) -> Result<(), Error> {
    // Migrate only writable stores. Use one transaction so readers see
    // either the older layout or all the provenance columns.
    let tx = conn.unchecked_transaction()?;
    for table in ["entity", "triple"] {
        let has_version: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name='source_version')",
            [table],
            |row| row.get(0),
        )?;
        if !has_version {
            tx.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN source_version BLOB"
            ))?;
        }
    }
    // Preserve distinct observations of the same entity, including an
    // independent assertion after a memory extraction. X'' means independent.
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_triple_source_version
            ON triple(source_version) WHERE source_version IS NOT NULL;
         CREATE TABLE IF NOT EXISTS entity_origin (
            id BLOB NOT NULL, visibility TEXT NOT NULL, entity_type TEXT NOT NULL,
            canonical TEXT NOT NULL, observed_at TEXT NOT NULL, version BLOB NOT NULL,
            PRIMARY KEY(id, visibility, version)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS document_origin (
            id BLOB NOT NULL, visibility TEXT NOT NULL, source TEXT NOT NULL,
            ingested_at TEXT NOT NULL, PRIMARY KEY(id, visibility)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS mention_origin (
            doc_id BLOB NOT NULL, visibility TEXT NOT NULL, entity_id BLOB NOT NULL,
            span_start INTEGER NOT NULL, span_end INTEGER NOT NULL, extracted_at TEXT NOT NULL,
            PRIMARY KEY(doc_id,visibility,entity_id)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS idx_mention_origin_entity
            ON mention_origin(entity_id,doc_id);
         CREATE TRIGGER IF NOT EXISTS entity_clear_origins
         AFTER UPDATE OF visibility ON entity WHEN old.visibility IS NOT new.visibility
         BEGIN
            DELETE FROM entity_origin WHERE id=old.id;
         END;
         CREATE TRIGGER IF NOT EXISTS entity_remove_origins AFTER DELETE ON entity BEGIN
            DELETE FROM entity_origin WHERE id=old.id;
            DELETE FROM mention_origin WHERE entity_id=old.id;
         END;
         CREATE TRIGGER IF NOT EXISTS document_clear_origins
         AFTER UPDATE OF visibility ON document WHEN old.visibility IS NOT new.visibility
         BEGIN
            DELETE FROM document_origin WHERE id=old.id;
            DELETE FROM mention_origin WHERE doc_id=old.id;
         END;
         CREATE TRIGGER IF NOT EXISTS document_remove_origins AFTER DELETE ON document BEGIN
            DELETE FROM document_origin WHERE id=old.id;
            DELETE FROM mention_origin WHERE doc_id=old.id;
         END;",
    )?;
    tx.commit()?;
    Ok(())
}

pub(super) fn available(conn: &Connection) -> Result<bool, Error> {
    Ok(conn.query_row(
        "SELECT COUNT(*)=3 FROM sqlite_master WHERE type='table'
         AND name IN ('entity_origin','document_origin','mention_origin')",
        [],
        |r| r.get(0),
    )?)
}

fn observe(
    conn: &Connection,
    node: &MatchedMention,
    label: &str,
    timestamp: &str,
    version: Option<&[u8; 16]>,
) -> Result<(), Error> {
    let id = node.entity_id.as_bytes().as_slice();
    let inserted = conn.prepare_cached(
        "INSERT INTO entity(id, entity_type, canonical, visibility, created_at, updated_at, weight, source_version)
         VALUES (?1,?2,?3,?4,?5,?5,1.0,?6)
         ON CONFLICT(id) DO UPDATE SET entity_type=excluded.entity_type,
            source_version=excluded.source_version, canonical=excluded.canonical, created_at=excluded.created_at, updated_at=excluded.updated_at
         WHERE entity.visibility=excluded.visibility AND entity.entity_type='' AND entity.canonical=''",
    )?.execute(params![id, node.entity_type, node.canonical, label, timestamp, version])?;
    if inserted == 0 {
        conn.prepare_cached(
            "INSERT OR IGNORE INTO entity_origin(id,visibility,entity_type,canonical,observed_at,version)
             SELECT id,?2,?3,?4,?5,COALESCE(?6,X'') FROM entity
             WHERE id=?1 AND (visibility<>?2 OR source_version IS NOT ?6)",
        )?
        .execute(params![
            id,
            label,
            node.entity_type,
            node.canonical,
            timestamp, version
        ])?;
    }
    Ok(())
}

pub(super) fn visible_entity(
    conn: &Connection,
    origins: bool,
    id: &EntityId,
    view: &mut GraphView<'_>,
) -> Result<Option<Entity>, Error> {
    let (scope, at) = (view.scope, view.at);
    let allowed = |e: &Entity| e.visibility.allows(scope) && e.created_at <= at;
    if !origins {
        return Ok(super::get_entity_conn(conn, id)?.filter(allowed));
    }
    let mut primary = conn.prepare_cached(
        "SELECT id,entity_type,canonical,visibility,created_at,updated_at,weight,description,source_version
         FROM entity WHERE id=?1",
    )?;
    let mut rows = primary.query([id.as_bytes().as_slice()])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let node = entity_from_row(row)?;
    let mut stub = None;
    if allowed(&node) && view.origin(row.get(8)?, None)?.is_some() {
        if !node.canonical.is_empty() {
            return Ok(Some(node));
        }
        stub = Some(node);
    }
    // Later appearances supply their own name, type and time. Descriptions
    // never follow an appearance to another audience or another source.
    let mut stmt = conn.prepare_cached(
        "SELECT id,entity_type,canonical,visibility,observed_at,observed_at,1.0,NULL,NULLIF(version,X'')
         FROM entity_origin WHERE id=?1 ORDER BY observed_at,visibility,canonical,entity_type",
    )?;
    let mut rows = stmt.query([id.as_bytes().as_slice()])?;
    while let Some(row) = rows.next()? {
        let node = entity_from_row(row)?;
        if allowed(&node) && view.origin(row.get(8)?, None)?.is_some() {
            return Ok(Some(node));
        }
    }
    Ok(stub)
}

pub(super) const PRIMARY_DOCUMENTS: &str =
    "SELECT d.id,d.source,d.ingested_at,d.visibility,m.extracted_at
     FROM document d JOIN mention m ON m.doc_id=d.id
     WHERE m.entity_id=?1 ORDER BY m.doc_id";

pub(super) const SCOPED_DOCUMENTS: &str =
    "SELECT d.id,d.source,d.ingested_at,d.visibility,m.extracted_at,0 AS extra
     FROM document d JOIN mention m ON m.doc_id=d.id
     WHERE m.entity_id=?1
     UNION ALL
     SELECT d.id,d.source,d.ingested_at,d.visibility,m.extracted_at,1 AS extra
     FROM document_origin d JOIN mention_origin m
       ON m.doc_id=d.id AND m.visibility=d.visibility WHERE m.entity_id=?1
     ORDER BY 1,6,3,4";

impl GraphStore {
    /// Endpoints and the assertion form a single visible revision. A failed
    /// insert must not leave behind new public seeds.
    pub(crate) fn observe_triple(
        &self,
        from: &MatchedMention,
        to: &MatchedMention,
        triple: &Triple,
        functional: bool,
        version: Option<&[u8; 16]>,
    ) -> Result<usize, Error> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let label = visibility_to_str(triple.visibility);
        let stamp = triple.asserted_at.to_rfc3339();
        observe(&tx, from, label, &stamp, version)?;
        observe(&tx, to, label, &stamp, version)?;
        let retired = assert_edge(&tx, triple, functional, None, version)?;
        tx.commit()?;
        Ok(retired)
    }

    pub(crate) fn observe_document(
        &self,
        id: &[u8; 32],
        source: &str,
        visibility: Visibility,
        mentions: &[MatchedMention],
    ) -> Result<(), Error> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let label = visibility_to_str(visibility);
        let stamp = Utc::now().to_rfc3339();
        let first = tx.execute(
            "INSERT INTO document(id,source,ingested_at,visibility) VALUES(?1,?2,?3,?4)
             ON CONFLICT(id) DO UPDATE SET source=excluded.source,
             ingested_at=CASE WHEN document.source=excluded.source
                              THEN document.ingested_at ELSE excluded.ingested_at END
             WHERE document.visibility=excluded.visibility",
            params![id.as_slice(), source, stamp, label],
        )? == 1;
        if !first {
            tx.execute(
                "INSERT INTO document_origin(id,source,ingested_at,visibility) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(id,visibility) DO UPDATE SET source=excluded.source,
                    ingested_at=excluded.ingested_at WHERE document_origin.source<>excluded.source",
                params![id.as_slice(), source, stamp, label],
            )?;
        }
        for mention in mentions {
            observe(&tx, mention, label, &stamp, None)?;
            let entity = mention.entity_id.as_bytes().as_slice();
            let (start, end) = (mention.span.0 as i64, mention.span.1 as i64);
            if first {
                tx.prepare_cached(
                    "INSERT INTO mention(doc_id,entity_id,span_start,span_end,extracted_at)
                     VALUES (?1,?2,?3,?4,?5)
                     ON CONFLICT(doc_id,entity_id) DO UPDATE SET
                       span_start=excluded.span_start,span_end=excluded.span_end",
                )?
                .execute(params![id.as_slice(), entity, start, end, stamp])?;
            } else {
                tx.prepare_cached(
                    "INSERT INTO mention_origin(doc_id,entity_id,span_start,span_end,extracted_at,visibility)
                     VALUES (?1,?2,?3,?4,?5,?6)
                     ON CONFLICT(doc_id,visibility,entity_id) DO UPDATE SET
                       span_start=excluded.span_start,span_end=excluded.span_end",
                )?.execute(params![id.as_slice(),entity,start,end,stamp,label])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}

/// The owner still sees one live row per functional predicate. An explicit
/// wider assertion of the same value needs its own timestamp and provenance.
pub(super) fn assert_edge(
    conn: &Connection,
    triple: &Triple,
    functional: bool,
    agent: Option<&str>,
    version: Option<&[u8; 16]>,
) -> Result<usize, Error> {
    let from = triple.from.as_bytes().as_slice();
    let to = triple.to.as_bytes().as_slice();
    if functional {
        let mut check = conn.prepare_cached(
            "SELECT visibility FROM triple WHERE from_id=?1 AND predicate=?2
                AND to_id=?3 AND valid_to IS NULL AND source_version IS ?4",
        )?;
        let mut matching = check.query(params![from, triple.predicate, to, version])?;
        while let Some(r) = matching.next()? {
            if str_to_visibility(&r.get::<_, String>(0)?)?.allows(triple.visibility) {
                return Ok(0);
            }
        }
    }
    let stamp = triple.asserted_at.to_rfc3339();
    let inserted = conn
        .prepare_cached(
            "INSERT INTO triple(from_id,to_id,predicate,confidence,source_doc_id,
               source_brain_id,asserted_at,visibility,weight,source_version)
         SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10
         WHERE EXISTS (SELECT 1 FROM entity WHERE id=?1)
           AND EXISTS (SELECT 1 FROM entity WHERE id=?2)",
        )?
        .execute(params![
            from,
            to,
            triple.predicate,
            triple.confidence,
            triple.source_doc_id.as_ref().map(|a| a.as_slice()),
            triple.source_brain_id.as_bytes().as_slice(),
            stamp,
            visibility_to_str(triple.visibility),
            triple.weight,
            version,
        ])?;
    if inserted == 0 || !functional {
        return Ok(0);
    }
    let rowid = conn.last_insert_rowid();
    Ok(conn
        .prepare_cached(
            "UPDATE triple SET valid_to=?1,superseded_by=?2,superseded_by_agent=?3
         WHERE from_id=?4 AND predicate=?5 AND rowid<>?2 AND valid_to IS NULL",
        )?
        .execute(params![stamp, rowid, agent, from, triple.predicate])?)
}

/// A private replacement cannot remove a wider audience's last visible
/// assertion. Follow only the retirement links for the same slot. Stop at
/// the first visible replacement (even if a later one was private), or at
/// the requested clock. Unlinked retirement and broken links stay retired.
pub(super) fn hidden_replacement(
    conn: &Connection,
    prior: &Triple,
    mut next: Option<i64>,
    view: &mut GraphView<'_>,
) -> Result<bool, Error> {
    if next.is_none() {
        return Ok(false);
    }
    let mut seen = HashSet::new();
    let mut lookup = conn.prepare_cached(
        "SELECT visibility,valid_to,superseded_by,source_version,source_doc_id FROM triple
         WHERE rowid=?1 AND from_id=?2 AND predicate=?3",
    )?;
    while let Some(id) = next {
        if !seen.insert(id) {
            return Ok(false);
        }
        let row = lookup
            .query_row(
                params![id, prior.from.as_bytes().as_slice(), prior.predicate],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get(3)?,
                        r.get::<_, Option<[u8; 32]>>(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((label, until, successor, version, document)) = row else {
            return Ok(false);
        };
        if str_to_visibility(&label)?.allows(view.scope)
            && view.origin(version, document.as_ref())?.is_some()
        {
            return Ok(false);
        }
        if until
            .as_deref()
            .map(parse_dt)
            .transpose()?
            .is_none_or(|end| view.at < end)
        {
            return Ok(true);
        }
        next = successor;
    }
    Ok(false)
}
