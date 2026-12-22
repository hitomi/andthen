//! Borrow the host's SQLite connection. Never open a second writer, cross an
//! SQLite implementation boundary, or retain parameter/column storage.
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr;

type Handle = *mut c_void;
pub(crate) type Result<T> = std::result::Result<T, i32>;
pub(crate) const EMPTY_QUERY: i32 = -1;
pub(crate) const INVALID_ARGUMENT: i32 = -2;
const TOO_BIG: i32 = 18;
const NOMEM: i32 = 7;
const ROW: i32 = 100;
const DONE: i32 = 101;

// Link the host library, never an embedded copy. On Windows a caller must
// therefore lend a connection opened by winsqlite3.
#[cfg_attr(target_os = "windows", link(name = "winsqlite3"))]
#[cfg_attr(not(target_os = "windows"), link(name = "sqlite3"))]
unsafe extern "C" {
    fn sqlite3_prepare_v2(
        db: Handle,
        sql: *const c_char,
        bytes: c_int,
        stmt: *mut Handle,
        tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_finalize(stmt: Handle) -> c_int;
    fn sqlite3_step(stmt: Handle) -> c_int;
    fn sqlite3_bind_parameter_count(stmt: Handle) -> c_int;
    fn sqlite3_bind_null(stmt: Handle, i: c_int) -> c_int;
    fn sqlite3_bind_int64(stmt: Handle, i: c_int, value: i64) -> c_int;
    fn sqlite3_bind_double(stmt: Handle, i: c_int, value: f64) -> c_int;
    fn sqlite3_bind_blob(
        stmt: Handle,
        i: c_int,
        bytes: *const c_void,
        len: c_int,
        destroy: Option<unsafe extern "C" fn(Handle)>,
    ) -> c_int;
    fn sqlite3_bind_text(
        stmt: Handle,
        i: c_int,
        bytes: *const c_char,
        len: c_int,
        destroy: Option<unsafe extern "C" fn(Handle)>,
    ) -> c_int;
    fn sqlite3_column_double(stmt: Handle, i: c_int) -> f64;
    fn sqlite3_column_int64(stmt: Handle, i: c_int) -> i64;
    fn sqlite3_column_bytes(stmt: Handle, i: c_int) -> c_int;
    fn sqlite3_column_blob(stmt: Handle, i: c_int) -> *const u8;
    fn sqlite3_backup_init(
        output: Handle,
        dst: *const c_char,
        input: Handle,
        src: *const c_char,
    ) -> Handle;
    fn sqlite3_backup_step(backup: Handle, pages: c_int) -> c_int;
    fn sqlite3_backup_finish(backup: Handle) -> c_int;
    fn sqlite3_errcode(db: Handle) -> c_int;
    fn sqlite3_changes(db: Handle) -> c_int;
    fn sqlite3_db_readonly(db: Handle, name: *const c_char) -> c_int;
}

#[derive(Clone, Copy)]
pub(crate) enum Value<'a> {
    Null,
    Integer(i64),
    Real(f64),
    Text(&'a str),
    Blob(&'a [u8]),
}

pub(crate) struct Database(Handle);
pub(crate) struct Row(Handle);

impl Drop for Row {
    fn drop(&mut self) {
        // SAFETY: created by query and never escapes it.
        unsafe {
            sqlite3_finalize(self.0);
        }
    }
}
fn check(code: i32) -> Result<()> {
    if code == 0 { Ok(()) } else { Err(code) }
}
impl Row {
    pub(crate) fn real(&self, i: i32) -> f64 {
        // SAFETY: the statement is positioned on the current row.
        unsafe { sqlite3_column_double(self.0, i) }
    }
    pub(crate) fn integer(&self, i: i32) -> i64 {
        // SAFETY: read while the statement is positioned on a valid row.
        unsafe { sqlite3_column_int64(self.0, i) }
    }
    pub(crate) fn bytes(&mut self, i: i32) -> Result<&[u8]> {
        // SAFETY: the mutable borrow excludes other column conversions
        // and stepping/finalizing this statement while bytes are in use.
        unsafe {
            let ptr = sqlite3_column_blob(self.0, i);
            let count = sqlite3_column_bytes(self.0, i);
            if count == 0 {
                return Ok(&[]);
            }
            if ptr.is_null() || count < 0 {
                return Err(NOMEM);
            }
            Ok(std::slice::from_raw_parts(ptr, count as usize))
        }
    }
}

impl Database {
    pub(super) fn raw(&self) -> Handle {
        self.0
    }
    pub(super) fn from_open(handle: Handle) -> Self {
        Self(handle)
    }

    pub(crate) fn query(
        &self,
        sql: &CStr,
        params: &[Value],
        mut read: impl FnMut(&mut Row) -> Result<()>,
    ) -> Result<()> {
        let mut raw = ptr::null_mut();
        // SAFETY: the caller owns the live handle, and SQL is NUL-terminated.
        check(unsafe { sqlite3_prepare_v2(self.0, sql.as_ptr(), -1, &mut raw, ptr::null_mut()) })?;
        if raw.is_null() {
            return Err(EMPTY_QUERY);
        }
        let mut row = Row(raw);
        if unsafe { sqlite3_bind_parameter_count(raw) } as usize != params.len() {
            return Err(INVALID_ARGUMENT);
        }
        for (offset, &value) in params.iter().enumerate() {
            let i = (offset + 1) as i32;
            // SAFETY: NULL destructors select SQLITE_STATIC. The borrowed
            // arguments outlive the statement's Drop, including error exits.
            let rc = unsafe {
                match value {
                    Value::Null => sqlite3_bind_null(raw, i),
                    Value::Integer(n) => sqlite3_bind_int64(raw, i, n),
                    Value::Real(n) => sqlite3_bind_double(raw, i, n),
                    Value::Text(s) => sqlite3_bind_text(
                        raw,
                        i,
                        s.as_ptr().cast(),
                        s.len().try_into().map_err(|_| TOO_BIG)?,
                        None,
                    ),
                    Value::Blob(b) => sqlite3_bind_blob(
                        raw,
                        i,
                        b.as_ptr().cast(),
                        b.len().try_into().map_err(|_| TOO_BIG)?,
                        None,
                    ),
                }
            };
            check(rc)?;
        }
        loop {
            match unsafe { sqlite3_step(raw) } {
                ROW => read(&mut row)?,
                DONE => return Ok(()),
                code => return Err(code),
            }
        }
    }

    pub(crate) fn run(&self, sql: &CStr, params: &[Value]) -> Result<()> {
        self.query(sql, params, |_| Ok(()))
    }

    pub(crate) fn changes(&self) -> i32 {
        // SAFETY: the writer holds this connection exclusively between the
        // mutation and this check. Trigger and FK side effects do not count.
        unsafe { sqlite3_changes(self.0) }
    }

    pub(crate) fn read_only(&self) -> bool {
        // SAFETY: a borrowed, open connection has a main schema.
        unsafe { sqlite3_db_readonly(self.0, c"main".as_ptr()) != 0 }
    }

    pub(crate) fn scalar(&self, sql: &CStr, params: &[Value]) -> Result<i64> {
        let mut value = None;
        self.query(sql, params, |row| {
            value = Some(row.integer(0));
            Ok(())
        })?;
        value.ok_or(EMPTY_QUERY)
    }

    pub(crate) fn transaction<T>(&self, body: impl FnOnce() -> Result<T>) -> Result<T> {
        self.run(c"BEGIN IMMEDIATE", &[])?;
        let result = body().and_then(|value| {
            self.run(c"COMMIT", &[])?;
            Ok(value)
        });
        if result.is_err() {
            let _ = self.run(c"ROLLBACK", &[]);
        }
        result
    }

    pub(crate) fn snapshot(&self, output: &Self) -> Result<()> {
        // SAFETY: borrowed, distinct connections. No calls on output from
        // backup_init until the exactly matching finish, even on step failure.
        unsafe {
            let backup = sqlite3_backup_init(output.0, c"main".as_ptr(), self.0, c"main".as_ptr());
            if backup.is_null() {
                return Err(sqlite3_errcode(output.0));
            }
            let step = sqlite3_backup_step(backup, -1);
            let finish = sqlite3_backup_finish(backup);
            if step != DONE {
                return Err(step);
            }
            check(finish)?;
        }
        output.run(c"PRAGMA journal_mode=DELETE", &[])
    }
}
