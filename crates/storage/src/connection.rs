//! An owning system SQLite connection. Each instance has one serial owner.
//! Only the isolated adapter test build exposes raw SQLite handles.
use crate::{
    READ_ONLY, database,
    sqlite::{Database, INVALID_ARGUMENT},
};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    fs::OpenOptions,
    path::Path,
    ptr,
};

type Handle = *mut c_void;
#[cfg_attr(windows, link(name = "winsqlite3"))]
#[cfg_attr(not(windows), link(name = "sqlite3"))]
unsafe extern "C" {
    fn sqlite3_open_v2(
        path: *const c_char,
        out: *mut Handle,
        flags: i32,
        vfs: *const c_char,
    ) -> i32;
    fn sqlite3_extended_result_codes(db: Handle, on: i32) -> i32;
    fn sqlite3_busy_timeout(db: Handle, ms: i32) -> i32;
    fn sqlite3_close_v2(db: Handle) -> i32;
    fn sqlite3_errmsg(db: Handle) -> *const c_char;
    #[cfg(unix)]
    fn sqlite3_system_errno(db: Handle) -> i32;
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum File {
    Catalog = 0x4154434C,
    Volume = 0x41544356,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Create,
    Read,
    Write,
    PrepareSnapshot,
}

pub struct Connection(pub(crate) Database);

impl Drop for Connection {
    fn drop(&mut self) {
        // SAFETY: this object owns its handle, including on configuration failure.
        unsafe {
            sqlite3_close_v2(self.0.raw());
        }
    }
}

#[derive(Debug)]
pub struct Failure {
    pub code: i32,
    pub detail: String,
}
impl Failure {
    fn invalid() -> Self {
        Self {
            code: INVALID_ARGUMENT,
            detail: String::new(),
        }
    }

    fn sqlite(code: i32, db: Handle) -> Self {
        // SAFETY: called before dropping the live connection. Do not let
        // SQLite's scratch buffer escape, even when an open failed.
        let detail = unsafe {
            let msg = sqlite3_errmsg(db);
            if msg.is_null() {
                String::new()
            } else {
                CStr::from_ptr(msg).to_string_lossy().into_owned()
            }
        };
        Self { code, detail }
    }
}

mod inspect;

impl Connection {
    pub fn open(path: &Path, file: File, mode: Mode) -> Result<Self, Failure> {
        if mode == Mode::Write {
            inspect::validate(path, file, mode).map_err(|code| Failure {
                code,
                detail: String::new(),
            })?;
        }
        let connection = Self::open_file(path, mode)?;
        database::configure(&connection.0, file, mode)
            .map_err(|code| Failure::sqlite(code, connection.0.raw()))?;
        Ok(connection)
    }

    pub(crate) fn open_file(path: &Path, mode: Mode) -> Result<Self, Failure> {
        Self::connect(path, mode, false)
    }

    fn connect(path: &Path, mode: Mode, immutable: bool) -> Result<Self, Failure> {
        // Canonicalize only the parent. Following a substituted final symlink
        // would open a different library and bypass SQLITE_OPEN_NOFOLLOW.
        let io = |err: std::io::Error| Failure {
            code: if err.kind() == std::io::ErrorKind::PermissionDenied {
                READ_ONLY
            } else {
                14
            },
            detail: err.to_string(),
        };
        let path = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .canonicalize()
            .map_err(io)?
            .join(path.file_name().ok_or_else(Failure::invalid)?);
        let raw = path.to_str().ok_or_else(Failure::invalid)?;
        let name = if immutable {
            // SQLite URI mode only for inspection. Quote user-controlled
            // separators so names cannot inject additional URI options.
            #[cfg(windows)]
            let raw = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
                format!("////{}", unc.replace('\\', "/"))
            } else {
                format!(
                    "/{}",
                    raw.strip_prefix(r"\\?\").unwrap_or(raw).replace('\\', "/")
                )
            };
            let raw = raw
                .replace('%', "%25")
                .replace('?', "%3F")
                .replace('#', "%23");
            CString::new(format!("file:{raw}?immutable=1"))
        } else {
            CString::new(raw)
        }
        .map_err(|_| Failure::invalid())?;
        if mode == Mode::Create {
            // Do not allow CREATE to silently open an existing, unrelated file.
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options.open(&path).map_err(io)?;
        } else if !std::fs::symlink_metadata(&path).map_err(io)?.is_file() {
            return Err(Failure::invalid());
        }
        const OPEN_READONLY: i32 = 1;
        const OPEN_READWRITE: i32 = 2;
        const OPEN_NOMUTEX: i32 = 0x8000;
        const OPEN_NOFOLLOW: i32 = 0x01000000;
        const OPEN_URI: i32 = 0x40;
        let flags = if immutable {
            OPEN_READONLY | OPEN_URI
        } else if mode == Mode::Read {
            OPEN_READONLY
        } else {
            OPEN_READWRITE
        };
        let mut handle = ptr::null_mut();
        // SAFETY: path storage lives through open, SQLite initializes handle.
        let status = unsafe {
            sqlite3_open_v2(
                name.as_ptr(),
                &mut handle,
                flags | OPEN_NOMUTEX | OPEN_NOFOLLOW,
                ptr::null(),
            )
        };
        if handle.is_null() {
            return Err(Failure {
                code: status,
                detail: String::new(),
            });
        }
        let connection = Self(Database::from_open(handle));
        if status != 0 {
            #[cfg(unix)]
            let status = if matches!(unsafe { sqlite3_system_errno(handle) }, 1 | 13) {
                READ_ONLY
            } else {
                status
            };
            return Err(Failure::sqlite(status, handle));
        }
        // SAFETY: no statement or other owner exists at this point.
        for code in unsafe {
            [
                sqlite3_busy_timeout(handle, 4000),
                sqlite3_extended_result_codes(handle, 1),
            ]
        } {
            if code != 0 {
                return Err(Failure::sqlite(code, handle));
            }
        }
        Ok(connection)
    }

    pub fn check_integrity(&self) -> Result<(), i32> {
        database::integrity(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_stops_row_delivery_and_rolls_back_transaction() {
        let directory = Directory::new();
        let connection = Connection::open(
            &directory.0.join("fixture.sqlite"),
            File::Catalog,
            Mode::Create,
        )
        .unwrap();
        let db = &connection.0;
        db.run(c"CREATE TABLE progress(id INTEGER)", &[]).unwrap();
        let mut seen = 0;
        let result = db.transaction(|| {
            db.run(c"INSERT INTO progress VALUES(1)", &[])?;
            db.query(c"SELECT id FROM progress UNION ALL SELECT 2", &[], |_| {
                seen += 1;
                Err(crate::CANCELLED)
            })
        });
        assert_eq!(result, Err(crate::CANCELLED));
        assert_eq!(seen, 1);
        assert_eq!(db.scalar(c"SELECT COUNT(*) FROM progress", &[]), Ok(0));
    }

    struct Directory(std::path::PathBuf);
    impl Directory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("AndThen-连接-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Directory {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap()
        }
    }

    #[test]
    fn create_never_reuses_files_and_reopening_checks_identity() {
        let directory = Directory::new();
        let path = directory.0.join("卷.sqlite");
        assert!(Connection::open(&path, File::Volume, Mode::Write).is_err());
        assert!(!path.exists());
        let db = Connection::open(&path, File::Volume, Mode::Create).unwrap();
        db.0.run(c"CREATE TABLE entries(value)", &[]).unwrap();
        db.0.run(c"INSERT INTO entries VALUES (13)", &[]).unwrap();
        drop(db);
        let before = std::fs::read(&path).unwrap();
        assert!(Connection::open(&path, File::Catalog, Mode::Create).is_err());
        assert!(matches!(
            Connection::open(&path, File::Catalog, Mode::Write),
            Err(Failure {
                code: crate::INCOMPATIBLE,
                ..
            })
        ));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let reader = Connection::open(&path, File::Volume, Mode::Read).unwrap();
        assert_eq!(reader.0.scalar(c"SELECT value FROM entries", &[]), Ok(13));
        assert!(reader.0.run(c"DELETE FROM entries", &[]).is_err());
        reader.check_integrity().unwrap();
    }

    #[test]
    fn unrelated_catalog_is_rejected_before_changing_its_journal_or_contents() {
        let directory = Directory::new();
        let path = directory.0.join("AndThen.sqlite");
        let db = Connection::open(&path, File::Catalog, Mode::Create).unwrap();
        db.0.run(c"CREATE TABLE properties(name TEXT,value TEXT)", &[])
            .unwrap();
        db.0.run(c"INSERT INTO properties VALUES ('format','AndThen-1')", &[])
            .unwrap();
        drop(db);
        let original = std::fs::read(&path).unwrap();
        assert!(matches!(
            Connection::open(&path, File::Catalog, Mode::Write),
            Err(Failure {
                code: crate::INCOMPATIBLE,
                ..
            })
        ));
        assert_eq!(original, std::fs::read(&path).unwrap());
    }

    #[test]
    fn content_five_cannot_be_opened_or_restored_by_the_new_writer() {
        let directory = Directory::new();
        let path = directory.0.join("AndThen.sqlite");
        let db = Connection::open(&path, File::Catalog, Mode::Create).unwrap();
        db.0.run(
            c"CREATE TABLE properties(name TEXT PRIMARY KEY,value TEXT)",
            &[],
        )
        .unwrap();
        db.0.run(
            c"INSERT INTO properties VALUES('format','AndThen-Content-5')",
            &[],
        )
        .unwrap();
        let snapshot = || {
            ["", "-wal", "-shm"]
                .map(|suffix| std::fs::read(crate::media::files::sidecar(&path, suffix)).ok())
        };
        let reject = || {
            let before = snapshot();
            assert!(matches!(
                crate::live::Live::open(&directory.0, true, 4096),
                Err(crate::INCOMPATIBLE)
            ));
            assert!(matches!(
                crate::archive::Snapshot::inspect(&path),
                Err(crate::INCOMPATIBLE)
            ));
            assert_eq!(snapshot(), before);
        };
        reject();
        drop(db);
        reject();
    }

    #[test]
    fn foreign_format_in_a_live_wal_never_touches_source_or_sidecars() {
        let directory = Directory::new();
        let path = directory.0.join("candidate#%.sqlite");
        let db = Connection::open(&path, File::Catalog, Mode::Create).unwrap();
        db.0.run(c"CREATE TABLE properties(name TEXT,value TEXT)", &[])
            .unwrap();
        db.0.run(c"INSERT INTO properties VALUES ('format','foreign')", &[])
            .unwrap();
        let snapshot = || {
            ["", "-wal", "-shm"]
                .map(|suffix| std::fs::read(crate::media::files::sidecar(&path, suffix)).ok())
        };
        let before = snapshot();
        assert!(before.iter().all(Option::is_some));
        assert!(matches!(
            Connection::open(&path, File::Catalog, Mode::Write),
            Err(Failure {
                code: crate::INCOMPATIBLE,
                ..
            })
        ));
        assert_eq!(snapshot(), before);
        drop(db);
        let closed = snapshot();
        assert!(matches!(
            Connection::open(&path, File::Catalog, Mode::Write),
            Err(Failure {
                code: crate::INCOMPATIBLE,
                ..
            })
        ));
        assert_eq!(snapshot(), closed);
    }

    #[test]
    fn snapshot_sees_wal_and_cannot_replace_an_existing_destination() {
        let directory = Directory::new();
        let path = directory.0.join("AndThen.sqlite");
        let copy = directory.0.join("backup.sqlite");
        let db = Connection::open(&path, File::Catalog, Mode::Create).unwrap();
        db.0.run(c"CREATE TABLE properties(name TEXT,value TEXT)", &[])
            .unwrap();
        db.0.run(
            c"INSERT INTO properties VALUES ('format',?)",
            &[crate::sqlite::Value::Text(crate::schema::FORMAT)],
        )
        .unwrap();
        let output = Connection::open_file(&copy, Mode::Create).unwrap();
        db.0.snapshot(&output.0).unwrap();
        drop(output);
        assert!(Connection::open_file(&copy, Mode::Create).is_err());
        let restored = Connection::open(&copy, File::Catalog, Mode::Read).unwrap();
        assert_eq!(
            restored.0.scalar(c"SELECT count(*) FROM properties", &[]),
            Ok(1)
        );
    }
}
