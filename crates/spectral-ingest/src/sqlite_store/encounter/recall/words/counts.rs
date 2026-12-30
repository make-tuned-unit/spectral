//! A full-text function for the notes that hold a word, and how often.
//! See [FTS5 auxiliary functions](https://www.sqlite.org/fts5.html#custom_auxiliary_functions).
use crate::document::fts5_api;
use anyhow::{Context as _, Result};
use rusqlite::{ffi, CachedStatement, Connection};
use std::ffi::{c_int, c_void};
use std::{ptr, slice};

const HEAD: usize = 16;
const ENTRY: usize = 12;

/// What `word_counts` returns: the totals FTS5 keeps for the index, then the
/// row number of each note with its count.
pub(super) struct Counts<'a> {
    pub notes: i64,
    pub tokens: i64,
    entries: slice::ChunksExact<'a, u8>,
}

impl<'a> Counts<'a> {
    pub(super) fn new(bytes: &'a [u8]) -> Result<Self> {
        anyhow::ensure!(bytes.len() >= HEAD, "word counts without totals");
        Ok(Self {
            notes: i64::from_ne_bytes(bytes[..8].try_into()?),
            tokens: i64::from_ne_bytes(bytes[8..HEAD].try_into()?),
            entries: bytes[HEAD..].chunks_exact(ENTRY),
        })
    }
}

impl Iterator for Counts<'_> {
    type Item = (i64, f32);

    fn next(&mut self) -> Option<Self::Item> {
        let (row, count) = self.entries.next()?.split_at(8);
        Some((
            i64::from_ne_bytes(row.try_into().ok()?),
            f32::from_ne_bytes(count.try_into().ok()?),
        ))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.entries.size_hint()
    }
}

impl ExactSizeIterator for Counts<'_> {}

/// Compile a statement that calls `word_counts(table)` for all notes that
/// match, or `word_counts(table, 1)` for the current one. The first use on a
/// connection adds the function.
pub(super) fn prepare<'c>(conn: &'c Connection, sql: &str) -> Result<CachedStatement<'c>> {
    if let Ok(ready) = conn.prepare_cached(sql) {
        return Ok(ready);
    }
    let api = fts5_api(conn).context("no FTS5 interface")?;
    // SAFETY: the interface belongs to this open connection. The name is
    // static, and the function needs no data of its own.
    let added = unsafe {
        let create = (*api.as_ptr())
            .xCreateFunction
            .context("no FTS5 functions")?;
        create(
            api.as_ptr(),
            c"word_counts".as_ptr(),
            ptr::null_mut(),
            Some(word_counts),
            None,
        )
    };
    anyhow::ensure!(
        added == ffi::SQLITE_OK,
        "could not add word_counts: {added}"
    );
    Ok(conn.prepare_cached(sql)?)
}

type Api = ffi::Fts5ExtensionApi;

// No panics and no unchecked allocations across the C boundary.
unsafe extern "C" fn word_counts(
    api: *const Api,
    note: *mut ffi::Fts5Context,
    out: *mut ffi::sqlite3_context,
    arguments: c_int,
    _: *mut *mut ffi::sqlite3_value,
) {
    let mut bytes = Vec::new();
    // SAFETY: FTS5 passes its interface and a context that is valid during
    // this call. SQLite copies the bytes before this function returns.
    unsafe {
        match collect(api, note, arguments > 0, &mut bytes) {
            Ok(()) => ffi::sqlite3_result_blob64(
                out,
                bytes.as_ptr().cast(),
                bytes.len() as u64,
                ffi::SQLITE_TRANSIENT(),
            ),
            Err(code) => ffi::sqlite3_result_error_code(out, code),
        }
    }
}

fn check(code: c_int) -> std::result::Result<(), c_int> {
    if code == ffi::SQLITE_OK {
        Ok(())
    } else {
        Err(code)
    }
}

unsafe fn collect(
    api: *const Api,
    note: *mut ffi::Fts5Context,
    one: bool,
    bytes: &mut Vec<u8>,
) -> std::result::Result<(), c_int> {
    let (mut notes, mut tokens) = (0i64, 0i64);
    // SAFETY: as in `word_counts`. The outputs are live locals.
    unsafe {
        check((*api).xRowCount.ok_or(ffi::SQLITE_MISUSE)?(
            note, &mut notes,
        ))?;
        let size = (*api).xColumnTotalSize.ok_or(ffi::SQLITE_MISUSE)?;
        check(size(note, -1, &mut tokens))?;
    }
    if bytes.try_reserve(HEAD + ENTRY).is_err() {
        return Err(ffi::SQLITE_NOMEM);
    }
    bytes.extend_from_slice(&notes.to_ne_bytes());
    bytes.extend_from_slice(&tokens.to_ne_bytes());
    // SAFETY: `add` gets the exclusive vector back, only during this call.
    check(unsafe {
        if one {
            add(api, note, ptr::addr_of_mut!(*bytes).cast())
        } else {
            let each = (*api).xQueryPhrase.ok_or(ffi::SQLITE_MISUSE)?;
            each(note, 0, ptr::addr_of_mut!(*bytes).cast(), Some(add))
        }
    })
}

/// Twice the highest count that a 32-bit float is sure to hold. The tests
/// make do with less text.
const MOST: u32 = if cfg!(test) { 1 << 9 } else { 1 << 24 };

/// Append the current note and its count of the only word in the query.
unsafe extern "C" fn add(
    api: *const Api,
    note: *mut ffi::Fts5Context,
    bytes: *mut c_void,
) -> c_int {
    // SAFETY: called by FTS5, or by `collect`, with `collect`'s vector and a
    // context positioned on a note. The iterator is a live local.
    unsafe {
        let (Some(first), Some(next), Some(row)) =
            ((*api).xPhraseFirst, (*api).xPhraseNext, (*api).xRowid)
        else {
            return ffi::SQLITE_MISUSE;
        };
        let mut place = ffi::Fts5PhraseIter {
            a: ptr::null(),
            b: ptr::null(),
        };
        let (mut column, mut offset, mut twice) = (0, 0, 0u32);
        let found = first(note, 0, &mut place, &mut column, &mut offset);
        if found != ffi::SQLITE_OK {
            return found;
        }
        while column >= 0 {
            twice = twice.saturating_add(if column == 2 { 1 } else { 2 });
            next(note, &mut place, &mut column, &mut offset);
        }
        let bytes = &mut *bytes.cast::<Vec<u8>>();
        if bytes.try_reserve(ENTRY).is_err() {
            return ffi::SQLITE_NOMEM;
        }
        bytes.extend_from_slice(&row(note).to_ne_bytes());
        // Beyond that there is no number, and only `bm25()` can score.
        let count = match twice {
            0..=MOST => twice as f32 / 2.0,
            _ => f32::NAN,
        };
        bytes.extend_from_slice(&count.to_ne_bytes());
        ffi::SQLITE_OK
    }
}
