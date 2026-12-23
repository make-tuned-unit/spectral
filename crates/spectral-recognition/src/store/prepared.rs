//! Reuse feature postings while a caller's visibility projection is current.
//! Keep the ordinary scorer as the only authority for weights and verdicts.

use super::SqliteRecognitionStore;
use crate::score::{score_hits, weight, FeatureHit};
use crate::{extract, RecognitionEngine, RecognitionResult};
use anyhow::Result;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Weak};

/// A sorted set of eligible IDs for repeated SQLite queries. Update it when
/// primary visibility or version eligibility changes. Sidecar changes are
/// detected by the store. Sorting gives every ID its deterministic tie rank.
#[derive(Clone)]
pub struct RecognitionScope(Arc<Members>);

/// An ID's position in `ids` is its slot. A keyed file returns hex IDs as
/// integers, which sort like their text, so `keys` holds those in the same
/// order. Searching it avoids formatting each row and following a pointer
/// for every comparison.
#[derive(Clone, Default)]
struct Members {
    ids: Vec<Arc<str>>,
    keys: Vec<i64>,
    /// The slot of each key, or empty when every ID is a key and the
    /// positions are the same.
    slots: Vec<usize>,
}

impl Members {
    fn slot(&self, key: usize) -> usize {
        self.slots.get(key).copied().unwrap_or(key)
    }

    /// IDs that are not hex keys. Their rows in a keyed file follow every
    /// key's.
    fn has_text(&self) -> bool {
        self.keys.len() < self.ids.len()
    }

    /// Slots are only kept while some ID is text.
    fn index_slots(&mut self) {
        self.slots.clear();
        if self.has_text() {
            let hex = |(slot, id): (usize, &Arc<str>)| super::hex_key(id).map(|_| slot);
            self.slots
                .extend(self.ids.iter().enumerate().filter_map(hex));
        }
    }

    fn insert(&mut self, slot: usize, id: Arc<str>) {
        let key = super::hex_key(&id);
        let was_text = self.has_text();
        self.ids.insert(slot, id);
        let at = key.map(|key| {
            let at = self.keys.partition_point(|&k| k < key);
            self.keys.insert(at, key);
            at
        });
        if !was_text {
            return self.index_slots();
        }
        let from = self.slots.partition_point(|&s| s < slot);
        self.slots[from..].iter_mut().for_each(|s| *s += 1);
        if let Some(at) = at {
            self.slots.insert(at, slot);
        }
    }

    fn remove(&mut self, slot: usize) {
        let id = self.ids.remove(slot);
        if let Some(key) = super::hex_key(&id) {
            let at = self.keys.partition_point(|&k| k < key);
            self.keys.remove(at);
            if !self.slots.is_empty() {
                self.slots.remove(at);
            }
        }
        if !self.has_text() {
            return self.slots.clear();
        }
        let from = self.slots.partition_point(|&s| s < slot);
        self.slots[from..].iter_mut().for_each(|s| *s -= 1);
    }
}

impl FromIterator<String> for RecognitionScope {
    fn from_iter<T: IntoIterator<Item = String>>(ids: T) -> Self {
        Self::from_shared(ids.into_iter().map(Arc::from))
    }
}

impl RecognitionScope {
    /// Share ID storage across overlapping visibility levels.
    pub fn from_shared(ids: impl IntoIterator<Item = Arc<str>>) -> Self {
        let mut ids: Vec<_> = ids.into_iter().collect();
        ids.sort_unstable();
        ids.dedup();
        let keys = ids.iter().filter_map(|id| super::hex_key(id)).collect();
        let mut members = Members {
            ids,
            keys,
            slots: Vec::new(),
        };
        members.index_slots();
        Self(Arc::new(members))
    }

    /// Update membership without changing any retained snapshots. A real
    /// change detaches weak posting references even for an unshared scope.
    fn set_eligible(&mut self, id: Arc<str>, eligible: bool) -> (usize, bool) {
        let position = self.0.ids.binary_search(&id);
        match (position, eligible) {
            (Err(i), true) => Arc::make_mut(&mut self.0).insert(i, id),
            (Ok(i), false) => Arc::make_mut(&mut self.0).remove(i),
            _ => {}
        }
        (position.unwrap_or_else(|i| i), position.is_ok())
    }

    pub fn len(&self) -> usize {
        self.0.ids.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.ids.is_empty()
    }
}

/// How many leading items of a sorted slice are `before` the one sought.
/// The next match is usually near, so step out in doubling strides first.
fn skip_to<T>(items: &[T], before: impl Fn(&T) -> bool) -> usize {
    let mut end = 1;
    while end <= items.len() && before(&items[end - 1]) {
        end *= 2;
    }
    let start = end / 2;
    start + items[start..end.min(items.len())].partition_point(before)
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Channel {
    Pair,
    Gram,
    Shingle,
}

// Sparse results (even misses) share the same budget as dense ones.
// Entries contain positions, never memory content, labels or verdicts.
// Only substantial lists survive an incremental update.
const MAX_SLOTS: usize = 131_072;
const MAX_LISTS: usize = 512;
const MIN_LIST: usize = 16;

// A connection serves all four visibility levels within ONE payload budget.
// Weak handles prevent stale slot reuse even if two sets have the same size.
const MAX_SCOPES: usize = 4;

type CacheKey = (usize, Channel, u64);

#[derive(Default)]
pub(super) struct Postings {
    scopes: Vec<Weak<Members>>,
    active: usize,
    evict: usize,
    revision: (u64, i64),
    lists: HashMap<CacheKey, Posting>,
    sparse: VecDeque<CacheKey>,
    dense: VecDeque<CacheKey>,
    slots: usize,
}

struct Posting {
    label_digest: Option<[u8; 32]>,
    ids: Arc<[usize]>,
    staged: bool,
    referenced: bool,
}

impl Postings {
    // Give reused features one second chance. A new sparse result can
    // displace another sparse one, never a more expensive dense lookup.
    fn admit(&mut self, key: CacheKey, size: usize) -> bool {
        if size > MAX_SLOTS {
            return false;
        }
        while self.slots + size > MAX_SLOTS || self.lists.len() >= MAX_LISTS {
            let queue = if !self.sparse.is_empty() {
                &mut self.sparse
            } else if size >= MIN_LIST {
                &mut self.dense
            } else {
                return false;
            };
            let victim = queue.pop_front().expect("nonempty cache queue");
            let entry = self.lists.get_mut(&victim).expect("active posting");
            if std::mem::take(&mut entry.referenced) {
                queue.push_back(victim);
            } else {
                self.slots -= entry.ids.len();
                self.lists.remove(&victim);
            }
        }
        if size < MIN_LIST {
            self.sparse.push_back(key);
        } else {
            self.dense.push_back(key);
        }
        self.slots += size;
        true
    }

    // A scope eviction or version change can remove entries in either
    // queue. Each retained dense posting still has at least MIN_LIST IDs.
    fn prune_queues(&mut self) {
        if self.sparse.len() + self.dense.len() != self.lists.len() {
            self.sparse.retain(|k| self.lists.contains_key(k));
            self.dense.retain(|k| self.lists.contains_key(k));
        }
    }

    // Stage one bit per list after a successful commit, without retaining
    // stimulus text. A label collision invalidates the whole affected list.
    pub(super) fn stage(&mut self, before: u64, prints: &crate::StimulusPrints, shingles: &[u64]) {
        if self.revision.0 != before {
            return;
        }
        self.lists.retain(|&(_, channel, hash), posting| {
            if posting.ids.len() < MIN_LIST {
                self.slots -= posting.ids.len();
                return false;
            }
            let features = match channel {
                Channel::Pair => &prints.pair_hashes,
                Channel::Gram => &prints.gram_hashes,
                Channel::Shingle => {
                    posting.staged = shingles.binary_search(&hash).is_ok();
                    return true;
                }
            };
            posting.staged = false;
            for (h, label) in features {
                if *h != hash {
                    continue;
                }
                if posting.label_digest != Some(Sha256::digest(label.as_bytes()).into()) {
                    self.slots -= posting.ids.len();
                    return false;
                }
                posting.staged = true;
            }
            true
        });
        self.prune_queues();
    }

    fn bind(&mut self, members: &Arc<Members>, revision: (u64, i64)) {
        if self.revision != revision {
            *self = Self {
                revision,
                ..Self::default()
            };
        }
        let scope = Arc::downgrade(members);
        if let Some(i) = self.scopes.iter().position(|s| s.ptr_eq(&scope)) {
            self.active = i;
            return;
        }
        if self.scopes.len() < MAX_SCOPES {
            self.active = self.scopes.len();
            self.scopes.push(scope);
            return;
        }
        let index = self
            .scopes
            .iter()
            .position(|s| s.strong_count() == 0)
            .unwrap_or_else(|| {
                let i = self.evict;
                self.evict = (i + 1) % MAX_SCOPES;
                i
            });
        self.lists.retain(|&(i, _, _), list| {
            if i != index {
                return true;
            }
            self.slots -= list.ids.len();
            false
        });
        self.prune_queues();
        self.scopes[index] = scope;
        self.active = index;
    }

    fn lookup(
        &mut self,
        stmt: &mut rusqlite::CachedStatement<'_>,
        scope: &Members,
        key: (Channel, u64),
        label: Option<&str>,
    ) -> Result<Option<Arc<[usize]>>> {
        let cache_key = (self.active, key.0, key.1);
        let digest = || label.map(|s| <[u8; 32]>::from(Sha256::digest(s.as_bytes())));
        if let Some(hit) = self.lists.get_mut(&cache_key) {
            hit.referenced = true;
            return Ok((hit.label_digest == digest()).then(|| Arc::clone(&hit.ids)));
        }
        let mut ids = Vec::new();
        let mut rows = stmt.query([key.1 as i64])?;
        // SQL emits IDs in the same order as the scope, so each search starts
        // at the last match. A keyed file returns every key before any text
        // ID, so the two kinds have their own cursors and the slots of a mix
        // are sorted again.
        let (mut at_key, mut at_id) = (0, 0);
        while let Some(row) = rows.next()? {
            let slot = match row.get_ref(0)? {
                rusqlite::types::ValueRef::Integer(key) => {
                    at_key += skip_to(&scope.keys[at_key..], |&k| k < key);
                    match scope.keys.get(at_key) {
                        Some(&k) if k == key => scope.slot(at_key),
                        Some(_) => continue,
                        // Text IDs in the scope can still match later rows.
                        None if scope.has_text() => continue,
                        None => break,
                    }
                }
                value => {
                    let id = value.as_str()?;
                    at_id += skip_to(&scope.ids[at_id..], |s| s.as_ref() < id);
                    match scope.ids.get(at_id) {
                        Some(s) if s.as_ref() == id => at_id,
                        Some(_) => continue,
                        None => break,
                    }
                }
            };
            // A hash with a different stored label (including a collision)
            // needs the general path to reproduce the original evidence.
            if let Some(expected) = label {
                if row.get_ref(1)?.as_str()? != expected {
                    return Ok(None);
                }
            }
            ids.push(slot);
        }
        if ids.windows(2).any(|pair| pair[0] > pair[1]) {
            ids.sort_unstable();
        }
        let ids: Arc<[usize]> = ids.into();
        if self.admit(cache_key, ids.len()) {
            self.lists.insert(
                cache_key,
                Posting {
                    label_digest: digest(),
                    ids: Arc::clone(&ids),
                    staged: false,
                    referenced: false,
                },
            );
        }
        Ok(Some(ids))
    }
}

impl SqliteRecognitionStore {
    /// Change eligibility for one ID across independent views. Carry forward
    /// cached lists only when the complete interval was that ID's replacement.
    /// Each boolean is the new membership in the corresponding view.
    pub fn update_scopes<'a>(
        &self,
        id: Arc<str>,
        scopes: impl IntoIterator<Item = (&'a mut RecognitionScope, bool)>,
        before: (u64, i64),
        after: (u64, i64),
    ) {
        let mut postings = self.postings.borrow_mut();
        let reuse = postings.revision == before
            && self
                .single_replacement(before, after)
                .is_some_and(|(changed, _)| changed == id.as_ref());
        let mut edits = [None; MAX_SCOPES];
        for (scope, eligible) in scopes {
            let old = Arc::downgrade(&scope.0);
            let (position, present) = scope.set_eligible(Arc::clone(&id), eligible);
            if reuse {
                if let Some(i) = postings.scopes.iter().position(|s| s.ptr_eq(&old)) {
                    postings.scopes[i] = Arc::downgrade(&scope.0);
                    edits[i] = Some((position, present, eligible));
                }
            }
        }
        if !reuse {
            return;
        }
        let mut slots = 0;
        postings.lists.retain(|&(index, _, _), list| {
            let Some((position, present, eligible)) = edits[index] else {
                return false;
            };
            let member = eligible && list.staged;
            let at = list.ids.partition_point(|&x| x < position);
            let contained = present && list.ids.get(at) == Some(&position);
            let size = list.ids.len() + usize::from(member) - usize::from(contained);
            if size < MIN_LIST || slots + size > MAX_SLOTS {
                return false;
            }
            slots += size;
            if present == eligible && contained == member {
                return true;
            }
            // A sorted insertion or removal shifts every later position
            // even in lists where the changed row does not match.
            let mut ids = Vec::with_capacity(size);
            ids.extend_from_slice(&list.ids[..at]);
            if member {
                ids.push(position);
            }
            ids.extend(
                list.ids[at + usize::from(contained)..]
                    .iter()
                    .map(|&x| x + usize::from(eligible) - usize::from(present)),
            );
            list.ids = ids.into();
            true
        });
        postings.prune_queues();
        postings.slots = slots;
        postings.revision = after;
    }
}

// One mask per observation batch, never part of the shared posting cache.
// The same slots index every channel. A session can contain records outside
// this projection (future, hidden, forgotten), which do not reduce its size.
struct Selection<'a> {
    scope: &'a RecognitionScope,
    omitted: Vec<u64>,
    documents: usize,
}

impl<'a> Selection<'a> {
    fn new(scope: &'a RecognitionScope, excluded: &HashSet<String>) -> Self {
        let mut selected = Self {
            scope,
            omitted: Vec::new(),
            documents: scope.len(),
        };
        if excluded.is_empty() || scope.is_empty() {
            return selected;
        }
        // Probe by ID for a short session. For large sessions, walk the
        // visible IDs once, bounding the work even when most IDs are hidden.
        if excluded.len() <= scope.len() / 8 {
            for id in excluded {
                if let Ok(slot) = scope.0.ids.binary_search_by(|s| s.as_ref().cmp(id)) {
                    selected.omit(slot);
                }
            }
        } else {
            for (slot, id) in scope.0.ids.iter().enumerate() {
                if excluded.contains(id.as_ref()) {
                    selected.omit(slot);
                }
            }
        }
        selected
    }

    // Both inputs are sets, so no slot is visited twice.
    fn omit(&mut self, slot: usize) {
        if self.omitted.is_empty() {
            self.omitted.resize(self.scope.len().div_ceil(64), 0);
        }
        self.omitted[slot / 64] |= 1 << (slot % 64);
        self.documents -= 1;
    }

    fn includes(&self, slot: usize) -> bool {
        self.omitted.is_empty() || self.omitted[slot / 64] & (1 << (slot % 64)) == 0
    }

    fn frequency(&self, list: &[usize]) -> usize {
        if self.omitted.is_empty() {
            list.len()
        } else {
            list.iter().filter(|&&slot| self.includes(slot)).count()
        }
    }
}

// Split classes on each matching feature. Two IDs finish in the same class
// exactly when their pair, gram and shingle memberships are identical.
// No probabilistic signature or score threshold is involved.
#[derive(Default)]
struct Class {
    split_at: usize,
    child: usize,
    kept: usize,
}

fn representatives(
    lists: &[Arc<[usize]>],
    selected: &Selection<'_>,
    limit: usize,
) -> Option<Vec<usize>> {
    let size = selected.scope.len();
    // For sparse probes it is cheaper to score the few matches directly
    // than to initialize a slot for every eligible row.
    if lists.iter().all(|list| list.len() <= limit)
        || lists.iter().map(|l| l.len()).sum::<usize>() < size / 32
    {
        return None;
    }
    let mut membership = vec![0; size];
    let mut classes = vec![Class::default()];
    for (i, list) in lists.iter().enumerate() {
        for &slot in list.iter() {
            if !selected.includes(slot) {
                continue;
            }
            let parent = membership[slot];
            if classes[parent].split_at != i + 1 {
                classes[parent].split_at = i + 1;
                classes[parent].child = classes.len();
                classes.push(Class::default());
            }
            membership[slot] = classes[parent].child;
        }
    }
    // Every member has the same score and labels. IDs are sorted, so later
    // members cannot enter the trace list, margin comparison or evidence.
    // Preserve the full document frequencies on the surviving rows.
    for class in &mut membership {
        if *class == 0 {
            continue;
        }
        let group = &mut classes[*class];
        if group.kept >= limit {
            *class = 0;
        } else {
            group.kept += 1;
        }
    }
    Some(membership)
}

impl RecognitionEngine<SqliteRecognitionStore> {
    /// Score a stimulus against a reusable visibility projection. Callers
    /// with a one-off set of IDs can continue to use `recognize_in`.
    pub fn recognize_prepared(
        &self,
        stimulus: &str,
        scope: &RecognitionScope,
    ) -> Result<RecognitionResult> {
        self.recognize_prepared_excluding(stimulus, scope, &HashSet::new())
    }

    /// Reuse the visibility and time projection across sessions. Exclusions
    /// are query-local, including on the collision fallback. They must apply
    /// before counting documents, grouping ties or choosing representatives.
    pub fn recognize_prepared_excluding(
        &self,
        stimulus: &str,
        scope: &RecognitionScope,
        excluded: &HashSet<String>,
    ) -> Result<RecognitionResult> {
        let selected = Selection::new(scope, excluded);
        let (tx, layout) = self.begin_batch(scope)?;
        let result = self.score_selected(stimulus, &selected, &tx, layout)?;
        tx.commit()?;
        Ok(result)
    }

    /// Score ordered observations against a single SQLite snapshot. The
    /// slot mask is shared, while each observation has its own fingerprints,
    /// evidence and verdict, including repeated cues.
    pub fn recognize_prepared_batch_excluding(
        &self,
        stimuli: &[&str],
        scope: &RecognitionScope,
        excluded: &HashSet<String>,
    ) -> Result<Vec<RecognitionResult>> {
        if stimuli.is_empty() {
            return Ok(Vec::new());
        }
        let selected = Selection::new(scope, excluded);
        let (tx, layout) = self.begin_batch(scope)?;
        let results = stimuli
            .iter()
            .map(|s| self.score_selected(s, &selected, &tx, layout))
            .collect::<Result<Vec<_>>>()?;
        tx.commit()?;
        Ok(results)
    }

    // Bind the cache under the same read transaction as all misses. Do
    // this once for a batch, including on read-only connections. Read the
    // layout first: if another connection converted the file, that resets
    // the cache, which must happen before the scope is bound, not after.
    fn begin_batch(
        &self,
        scope: &RecognitionScope,
    ) -> Result<(rusqlite::Transaction<'_>, super::Layout)> {
        let tx = self.store.conn.unchecked_transaction()?;
        let layout = self.store.current_layout()?;
        self.store
            .postings
            .borrow_mut()
            .bind(&scope.0, self.store.revision()?);
        Ok((tx, layout))
    }

    /// The general path over the same selection, for stored rows that shared
    /// posting lists cannot represent.
    fn score_in_general(
        &self,
        stimulus: &str,
        selected: &Selection<'_>,
    ) -> Result<RecognitionResult> {
        let ids = selected
            .scope
            .0
            .ids
            .iter()
            .enumerate()
            .filter(|(slot, _)| selected.includes(*slot))
            .map(|(_, id)| id.to_string())
            .collect();
        self.recognize_in(stimulus, Some(&ids))
    }

    fn score_selected(
        &self,
        stimulus: &str,
        selected: &Selection<'_>,
        tx: &rusqlite::Transaction<'_>,
        layout: super::Layout,
    ) -> Result<RecognitionResult> {
        let scope = selected.scope;
        let cfg = &self.config;
        let (prints, set) = extract::channels(stimulus, cfg, self.term_idf());
        let probe = set.unwrap_or_default();
        let column = layout.column();
        let mut postings = self.store.postings.borrow_mut();
        let mut lists =
            Vec::with_capacity(prints.pair_hashes.len() + prints.gram_hashes.len() + probe.len());
        for (channel, features, table) in [
            (Channel::Pair, &prints.pair_hashes, "recognition_pairs"),
            (Channel::Gram, &prints.gram_hashes, "recognition_grams"),
        ] {
            if features.is_empty() {
                continue;
            }
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT {column}, label FROM {table}
                 WHERE hash=?1 ORDER BY {column}, label"
            ))?;
            for (hash, label) in features {
                let hit = postings.lookup(&mut stmt, &scope.0, (channel, *hash), Some(label))?;
                let Some(ids) = hit else {
                    drop(postings);
                    return self.score_in_general(stimulus, selected);
                };
                lists.push(ids);
            }
        }
        if !probe.is_empty() {
            // Signatures are checked below, for the few candidates that count.
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT {column} FROM recognition_minhash_bands
                 WHERE band_hash=?1 ORDER BY {column}"
            ))?;
            for &hash in &probe {
                lists.push(
                    postings
                        .lookup(&mut stmt, &scope.0, (Channel::Shingle, hash), None)?
                        .expect("shingles carry no label"),
                );
            }
        }
        drop(postings);
        let limit = cfg.score.max_traces.max(2).max(cfg.score.max_evidence);
        let keep = representatives(&lists, selected, limit);
        let retained = |slot: &usize| match &keep {
            Some(membership) => membership[*slot] != 0,
            None => selected.includes(*slot),
        };
        // Slot order is ID order. Borrow one label and compute one
        // rarity weight per posting list, including excluded-session DF.
        // Keep the original pair-then-gram accumulation order.
        let pairs = prints.pair_hashes.len();
        let (terms, shingles) = lists.split_at(pairs + prints.gram_hashes.len());
        let features = prints
            .pair_hashes
            .iter()
            .chain(&prints.gram_hashes)
            .zip(terms)
            .enumerate()
            .flat_map(|(i, ((hash, label), list))| {
                let gram = i >= pairs;
                let w = weight(
                    selected.documents,
                    selected.frequency(list),
                    gram,
                    &cfg.score,
                );
                list.iter()
                    .copied()
                    .filter(retained)
                    .map(move |id| FeatureHit {
                        id,
                        hash: *hash,
                        gram,
                        label,
                        weight: w,
                    })
            });
        let mut overlap = HashMap::new();
        for list in shingles {
            for slot in list.iter().copied().filter(retained) {
                *overlap.entry(slot).or_insert(0usize) += 1;
            }
        }
        // Drop what the scorer ignores. Bands without their signature row do
        // not vote, and could hold a place in their class that belongs to a
        // complete memory, so such a file takes the general path. If every
        // retained member of a class is complete, incomplete ones after them
        // could not have reached the traces, the margin or the evidence.
        let fewest = (cfg.minhash.weight > 0.0)
            .then(|| crate::minhash::fewest_shared(probe.len(), cfg.minhash.min_similarity))
            .flatten();
        overlap.retain(|_, shared| fewest.is_some_and(|fewest| *shared >= fewest));
        if !overlap.is_empty() {
            let mut signed = tx.prepare_cached(&super::signed_sql(column))?;
            for &slot in overlap.keys() {
                if !signed.query_row([layout.key(&scope.0.ids[slot])], |r| r.get::<_, bool>(0))? {
                    return self.score_in_general(stimulus, selected);
                }
            }
        }
        let similarities = overlap
            .into_iter()
            .map(|(slot, hits)| (slot, hits as f64 / probe.len() as f64));
        Ok(score_hits(
            &prints,
            features,
            similarities,
            |slot| scope.0.ids[slot].to_string(),
            selected.documents,
            &cfg.score,
            cfg.minhash.weight,
            cfg.minhash.min_similarity,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::functions::FunctionFlags;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn hex(i: u64) -> String {
        format!("{:016x}", i.wrapping_mul(0x9e37_79b9_7f4a_7c15))
    }

    /// Every single change must leave what a scope built afresh would hold.
    #[test]
    fn a_changed_scope_equals_one_built_afresh() {
        let names: Vec<String> = (0..40)
            .map(|i| match i % 4 {
                0 | 1 => hex(i),
                2 => format!("visit-{i}"),
                _ => format!("{}", 100_000 + i),
            })
            // The first and last keys, and text on either side of both.
            .chain(["0".repeat(16), "f".repeat(16), "!".into(), "zz".into()])
            .collect();
        for hex_only in [true, false] {
            let names: Vec<&String> = names
                .iter()
                .filter(|id| !hex_only || super::super::hex_key(id).is_some())
                .collect();
            let mut scope = RecognitionScope::from_iter([]);
            let mut expected = HashSet::new();
            let (mut dice, mut mixed) = (1u64, 0);
            for _ in 0..4000 {
                dice = dice.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
                let id = names[(dice >> 33) as usize % names.len()];
                let eligible = dice >> 63 == 1;
                scope.set_eligible(id.as_str().into(), eligible);
                if eligible {
                    expected.insert(id.clone());
                } else {
                    expected.remove(id);
                }
                let fresh: RecognitionScope = expected.iter().cloned().collect();
                assert_eq!(scope.0.ids, fresh.0.ids);
                assert_eq!(scope.0.keys, fresh.0.keys);
                assert_eq!(scope.0.slots, fresh.0.slots);
                for (at, &key) in scope.0.keys.iter().enumerate() {
                    let id = &scope.0.ids[scope.0.slot(at)];
                    assert_eq!(super::super::hex_key(id), Some(key));
                }
                mixed += usize::from(!scope.0.slots.is_empty());
            }
            assert_eq!(mixed == 0, hex_only, "{mixed} mixed scopes");
        }
    }

    #[test]
    fn skipping_finds_the_first_item_that_is_not_before() {
        for len in 0..70 {
            let items: Vec<usize> = (0..len).map(|i| i / 2).collect();
            for sought in 0..=len {
                let expected = items.iter().filter(|&&x| x < sought).count();
                assert_eq!(skip_to(&items, |&x| x < sought), expected);
            }
        }
    }

    /// Keys sort before text, so a lookup may stop at the scope's last ID only
    /// when the scope holds no text ID. Rows are counted as SQLite reads them.
    #[test]
    fn a_lookup_stops_early_unless_text_can_follow() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let read = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&read);
        conn.create_scalar_function("counted", 0, FunctionFlags::SQLITE_UTF8, move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
            Ok(1)
        })
        .unwrap();
        conn.execute_batch(
            "CREATE TABLE t (hash INTEGER, memory_key BLOB, label TEXT,
                             PRIMARY KEY (hash, memory_key, label)) WITHOUT ROWID",
        )
        .unwrap();
        let mut ids: Vec<String> = (1..=500).map(hex).collect();
        ids.extend(["m1".into(), "12345".into()]);
        for id in &ids {
            conn.execute(
                "INSERT INTO t VALUES (7, ?1, 'x')",
                [super::super::Layout::Keyed.key(id)],
            )
            .unwrap();
        }
        let mut sorted = ids.clone();
        sorted.sort();
        let first = sorted
            .iter()
            .find(|id| super::super::hex_key(id).is_some())
            .unwrap();
        let sql = "SELECT memory_key, label FROM t WHERE hash = ?1 AND counted()
                   ORDER BY memory_key, label";
        let run = |scope: &RecognitionScope| {
            read.store(0, Ordering::Relaxed);
            let mut stmt = conn.prepare_cached(sql).unwrap();
            let mut postings = Postings::default();
            postings.bind(&scope.0, (0, 0));
            let hit = postings
                .lookup(&mut stmt, &scope.0, (Channel::Pair, 7), None)
                .unwrap()
                .unwrap();
            let found: Vec<&str> = hit.iter().map(|&slot| scope.0.ids[slot].as_ref()).collect();
            (found.join(" "), read.load(Ordering::Relaxed))
        };
        let keys_only: RecognitionScope = [first.clone()].into_iter().collect();
        let (found, rows) = run(&keys_only);
        assert_eq!(found, *first);
        assert!(rows <= 2, "read {rows} rows for one key");
        let mixed: RecognitionScope = [first.clone(), "m1".into()].into_iter().collect();
        let (found, rows) = run(&mixed);
        assert_eq!(found, format!("{first} m1"));
        assert_eq!(rows, ids.len());
        let digits: RecognitionScope = ["12345".to_owned()].into_iter().collect();
        assert_eq!(run(&digits).0, "12345");
    }

    /// A handle whose cache is warm when another handle converts the file
    /// must match the general path, and the conversion must not undo the
    /// scope it binds for that call.
    #[test]
    fn a_warm_scoped_handle_follows_a_conversion_by_another() {
        type Engine = crate::RecognitionEngine<super::super::SqliteRecognitionStore>;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recognition.db");
        super::super::SqliteRecognitionStore::create_text_layout(&path).unwrap();
        let open = || {
            Engine::new(
                super::super::SqliteRecognitionStore::open(&path).unwrap(),
                crate::RecognitionConfig::default(),
            )
        };
        let mut a = open();
        let mut ids = HashSet::new();
        for i in 1..=40 {
            let id = if i % 4 == 0 {
                format!("visit-{i}")
            } else {
                hex(i)
            };
            let note = format!(
                "ferry to rottnest island before the archive visit {}",
                i % 5
            );
            a.enroll(&id, &note).unwrap();
            ids.insert(id);
        }
        let b = open();
        let scope: RecognitionScope = ids.iter().cloned().collect();
        let cue = "ferry to rottnest island before the archive visit";
        let general = |e: &Engine| serde_json::to_vec(&e.recognize_in(cue, Some(&ids)).unwrap());
        let scoped = |e: &Engine| serde_json::to_vec(&e.recognize_prepared(cue, &scope).unwrap());
        let expected = general(&b).unwrap();
        assert_eq!(scoped(&b).unwrap(), expected);
        assert!(!b.store().postings.borrow().lists.is_empty());

        a.store().vacuum().unwrap();
        assert!(a.store().keyed());
        for call in 1..=2 {
            assert_eq!(scoped(&b).unwrap(), expected, "call {call}");
            let postings = b.store().postings.borrow();
            assert_eq!(
                postings.revision,
                b.store().revision().unwrap(),
                "call {call}"
            );
            assert_eq!(postings.scopes.len(), 1, "call {call}");
            assert!(!postings.lists.is_empty(), "call {call}");
        }
        assert!(b.store().keyed());
        assert_eq!(general(&b).unwrap(), expected);
    }
}

#[cfg(test)]
mod posting_budget_tests {
    use super::*;
    use rusqlite::{Connection, StatementStatus};

    fn ids(prefix: &str) -> RecognitionScope {
        (0..32).map(|i| format!("{prefix}{i:02}")).collect()
    }

    #[test]
    fn repeat_rare_and_absent_cues_reuse_only_the_same_projection_and_revision() -> Result<()> {
        let conn = Connection::open_in_memory()?;
        let mut stmt = conn.prepare_cached("SELECT 'x00', 'only' WHERE ?1=1")?;
        let mut cache = Postings::default();
        let a = ids("x");
        let b = ids("y");
        for (scope, rev, reads) in [(&a, 0, 2), (&b, 0, 4), (&a, 0, 4), (&a, 1, 6)] {
            cache.bind(&scope.0, (0, rev));
            for _ in 0..3 {
                for h in 1..=2 {
                    let rows = cache
                        .lookup(&mut stmt, &scope.0, (Channel::Pair, h), Some("only"))?
                        .unwrap();
                    let present = Arc::ptr_eq(&a.0, &scope.0) && h == 1;
                    assert_eq!(rows.len(), usize::from(present));
                    if present {
                        assert_eq!(rows[0], 0);
                        assert!(cache
                            .lookup(&mut stmt, &scope.0, (Channel::Pair, h), Some("collision"))?
                            .is_none());
                    }
                }
            }
            assert_eq!(stmt.get_status(StatementStatus::Run), reads);
        }
        Ok(())
    }

    #[test]
    fn over_budget_evicts_one_list_without_flushing_the_recent_working_set() -> Result<()> {
        let conn = Connection::open_in_memory()?;
        let mut stmt = conn.prepare_cached(
            "WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<31)
             SELECT printf('x%02d',i), 'common' FROM n WHERE ?1>0 ORDER BY i",
        )?;
        let mut cache = Postings::default();
        let scope = ids("x");
        cache.bind(&scope.0, (0, 0));
        let mut read = |hash| -> Result<()> {
            let list = cache
                .lookup(&mut stmt, &scope.0, (Channel::Gram, hash), Some("common"))?
                .unwrap();
            assert_eq!(list.len(), 32);
            assert!(cache.lists.len() <= MAX_LISTS && cache.slots <= MAX_SLOTS);
            Ok(())
        };
        for i in 1..=MAX_LISTS + 1 {
            read(i as u64)?;
        }
        read(MAX_LISTS as u64)?;
        assert_eq!(stmt.get_status(StatementStatus::Run), MAX_LISTS as i32 + 1);
        Ok(())
    }
}
