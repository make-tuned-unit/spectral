//! The same bundled SQLite tokenizer as the document index, without
//! inserting temporary rows to read their terms back. The tokenizer stays
//! on a private, thread-local connection that never opens a brain.
//! See [Extending FTS5](https://www.sqlite.org/fts5.html#extending_fts5).
use rusqlite::{ffi, Connection};
use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_void};
use std::ptr::{self, NonNull};

struct Porter {
    methods: ffi::fts5_tokenizer,
    data: *mut c_void,
    // The API and tokenizer module belong to this connection.
    _db: Connection,
}

/// The full-text interface of a connection. It is valid while that is open.
pub(crate) fn fts5_api(db: &Connection) -> Option<NonNull<ffi::fts5_api>> {
    let mut api: *mut ffi::fts5_api = ptr::null_mut();
    let mut stmt = ptr::null_mut();
    // SAFETY: Follow SQLite's fts5_api_from_db protocol on a live
    // connection with fixed, NUL-terminated strings. The typed output slot
    // remains live until the statement is finalized. The binding has no
    // destructor. No early return or fallible Rust operation between
    // prepare and finalize.
    unsafe {
        if ffi::sqlite3_prepare_v2(
            db.handle(),
            c"SELECT fts5(?1)".as_ptr(),
            -1,
            &mut stmt,
            ptr::null_mut(),
        ) != ffi::SQLITE_OK
            || stmt.is_null()
        {
            return None;
        }
        let bound = ffi::sqlite3_bind_pointer(
            stmt,
            1,
            ptr::addr_of_mut!(api).cast(),
            c"fts5_api_ptr".as_ptr(),
            None,
        );
        let ready = bound == ffi::SQLITE_OK && ffi::sqlite3_step(stmt) == ffi::SQLITE_ROW;
        if ffi::sqlite3_finalize(stmt) != ffi::SQLITE_OK || !ready {
            return None;
        }
    }
    NonNull::new(api)
}

impl Porter {
    fn open() -> Option<Self> {
        let db = Connection::open_in_memory().ok()?;
        let api = fts5_api(&db)?.as_ptr();
        let mut methods = ffi::fts5_tokenizer {
            xCreate: None,
            xDelete: None,
            xTokenize: None,
        };
        let mut data = ptr::null_mut();

        // SAFETY: SQLite supplied the live connection's API. Resolve the
        // built-in module, require all three methods before acquisition,
        // and keep their opaque module context tied to this connection.
        unsafe {
            let find = (*api).xFindTokenizer?;
            if find(api, c"porter".as_ptr(), &mut data, &mut methods) != ffi::SQLITE_OK {
                return None;
            }
            methods.xDelete?;
            methods.xTokenize?;
            methods.xCreate?;
        }
        Some(Self {
            methods,
            data,
            _db: db,
        })
    }
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        // SAFETY: The sole owner of a successful xCreate result, with
        // _db still open. The instance is never transferred or shared.
        unsafe { (self.porter.methods.xDelete.unwrap())(self.instance.as_ptr()) }
    }
}

#[derive(Default)]
struct Row {
    text: String,
    ends: Vec<usize>,
}

// No application callbacks or panicking allocations across the C boundary.
unsafe extern "C" fn collect(
    context: *mut c_void,
    flags: c_int,
    token: *const c_char,
    size: c_int,
    _: c_int,
    _: c_int,
) -> c_int {
    // Defer truncation, empty terms and nonstandard tokenizer flags to
    // the real FTS index. This call never publishes a partial row.
    if flags != 0 || !(1..=32_768).contains(&size) || token.is_null() || context.is_null() {
        return ffi::SQLITE_ERROR;
    }
    // SAFETY: xTokenize synchronously returns our pointer to the exclusive
    // output row. SQLite owns size readable bytes until this callback
    // returns. Only copied, validated bytes can outlive the callback.
    let row = unsafe { &mut *context.cast::<Row>() };
    let bytes = unsafe { std::slice::from_raw_parts(token.cast::<u8>(), size as usize) };
    let Ok(term) = std::str::from_utf8(bytes) else {
        return ffi::SQLITE_ERROR;
    };
    if row.text.try_reserve(term.len()).is_err() || row.ends.try_reserve(1).is_err() {
        return ffi::SQLITE_NOMEM;
    }
    row.text.push_str(term);
    row.ends.push(row.text.len());
    ffi::SQLITE_OK
}

pub(super) struct Batch<'a> {
    porter: &'a mut Porter,
    instance: NonNull<ffi::Fts5Tokenizer>,
    row: Row,
}

impl Batch<'_> {
    /// Terms in order. The next document cannot overwrite a live iterator.
    pub(super) fn tokens(&mut self, text: &str) -> Option<impl Iterator<Item = &str>> {
        if text.len() > 32_768 {
            return None;
        }
        self.row.text.clear();
        self.row.ends.clear();
        if !text.is_empty() {
            let tokenize = self.porter.methods.xTokenize?;
            // SAFETY: A live tokenizer with exclusive access. Both input
            // and output stay put until the built-in call returns. It uses
            // a byte count, including for embedded NUL, and retains neither.
            let rc = unsafe {
                tokenize(
                    self.instance.as_ptr(),
                    ptr::addr_of_mut!(self.row).cast(),
                    ffi::FTS5_TOKENIZE_DOCUMENT,
                    text.as_ptr().cast(),
                    text.len() as c_int,
                    Some(collect),
                )
            };
            if rc != ffi::SQLITE_OK {
                return None;
            }
        }
        let mut start = 0;
        let row = &self.row;
        Some(row.ends.iter().map(move |&end| {
            let term = &row.text[start..end];
            start = end;
            term
        }))
    }
}

thread_local! {
    static TOKENIZER: RefCell<Option<Porter>> = RefCell::new(Porter::open());
}

/// Only the SQLite handle is reused. Drop all returned text at the
/// end of a batch. A missing API or a nested invocation uses SQL instead.
pub(super) fn batch<R>(read: impl FnOnce(&mut Batch<'_>) -> Option<R>) -> Option<R> {
    TOKENIZER
        .try_with(|cell| {
            let mut slot = cell.try_borrow_mut().ok()?;
            let porter = slot.as_mut()?;
            let mut args = [c"unicode61".as_ptr()];
            let mut raw = ptr::null_mut();
            // SAFETY: The module data belongs to the open connection and
            // we pass a single static argument, as in "porter unicode61".
            let create = porter.methods.xCreate?;
            if unsafe { create(porter.data, args.as_mut_ptr(), 1, &mut raw) } != ffi::SQLITE_OK {
                return None;
            }
            let mut batch = Batch {
                porter,
                instance: NonNull::new(raw)?,
                row: Row::default(),
            };
            read(&mut batch)
        })
        .ok()
        .flatten()
}
