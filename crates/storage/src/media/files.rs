//! Physical guards for v1 volumes. Only private files beside the catalog
//! are eligible for writes. Linked archives are opened read-only.
use super::*;
use std::{
    fs,
    io::{self, Read},
    path::Component,
    time::SystemTime,
};

pub(crate) fn io_code(error: io::Error) -> i32 {
    match error.kind() {
        io::ErrorKind::PermissionDenied => READ_ONLY,
        io::ErrorKind::StorageFull => 13, // SQLITE_FULL
        _ => 10,                          // SQLITE_IOERR
    }
}

pub(super) fn root(db: &Database, path: &Path) -> Result<PathBuf> {
    let root = path.canonicalize().map_err(io_code)?;
    let mut matches = false;
    db.query(c"PRAGMA database_list", &[], |row| {
        if row.bytes(1)? == b"main" {
            let file = PathBuf::from(text(row, 2)?);
            matches = file
                .parent()
                .is_some_and(|p| p.canonicalize().ok().as_ref() == Some(&root));
        }
        Ok(())
    })?;
    if !matches {
        return Err(INVALID_ARGUMENT);
    }
    Ok(root)
}

fn metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(value) if value.is_file() => Ok(Some(value)),
        Ok(_) => Err(VOLUME_STALE),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_code(e)),
    }
}

pub(super) fn local(path: &Path, root: &Path) -> bool {
    path.parent()
        .is_some_and(|p| p.canonicalize().is_ok_and(|p| p == root))
}

pub(super) fn validate(path: &Path) -> Result<()> {
    if !path.is_absolute()
        || path.components().any(|c| c == Component::ParentDir)
        || path.file_name().is_none()
    {
        return Err(INVALID_ARGUMENT);
    }
    Ok(())
}

pub(crate) fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

pub(crate) fn journals(path: &Path, recovering: bool) -> Result<()> {
    for suffix in ["-journal", "-wal", "-shm"] {
        let file = sidecar(path, suffix);
        if let Some(data) = metadata(&file)? {
            if !recovering || suffix != "-journal" {
                return Err(crate::JOURNAL);
            }
            identity(&file, &data, true)?;
        }
    }
    Ok(())
}

pub(crate) fn vacant(path: &Path) -> Result<bool> {
    if metadata(path)?.is_some() {
        return Ok(false);
    }
    journals(path, false)?;
    Ok(true)
}

#[derive(PartialEq)]
pub(crate) struct Stamp {
    pub(crate) identity: (u64, u64),
    length: u64,
    modified: SystemTime,
}

#[cfg(unix)]
fn identity(_path: &Path, data: &fs::Metadata, private: bool) -> Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    if private && data.nlink() != 1 {
        return Err(READ_ONLY);
    }
    Ok((data.dev(), data.ino()))
}

#[cfg(windows)]
fn identity(path: &Path, _data: &fs::Metadata, private: bool) -> Result<(u64, u64)> {
    file_identity(&fs::File::open(path).map_err(io_code)?, private)
}

#[cfg(windows)]
pub(crate) fn file_identity(file: &fs::File, private: bool) -> Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    // BY_HANDLE_FILE_INFORMATION contains only DWORDs and three FILETIMEs.
    #[repr(C)]
    #[derive(Default)]
    struct Info {
        attributes: u32,
        times: [u32; 6],
        serial: u32,
        size: [u32; 2],
        links: u32,
        index_high: u32,
        index_low: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(file: *mut std::ffi::c_void, info: *mut Info) -> i32;
    }
    let mut info = Info::default();
    // SAFETY: the handle and output buffer live throughout this synchronous call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io_code(io::Error::last_os_error()));
    }
    if private && info.links != 1 {
        return Err(READ_ONLY);
    }
    Ok((
        u64::from(info.serial),
        u64::from(info.index_high) << 32 | u64::from(info.index_low),
    ))
}

pub(crate) fn stamp(path: &Path, private: bool) -> Result<Option<Stamp>> {
    let Some(data) = metadata(path)? else {
        return Ok(None);
    };
    Ok(Some(Stamp {
        identity: identity(path, &data, private)?,
        length: data.len(),
        modified: data.modified().map_err(io_code)?,
    }))
}

pub(crate) fn open(path: &Path, mode: Mode, recovering: bool) -> Result<Option<Connection>> {
    let private = mode != Mode::Read;
    let Some(before) = stamp(path, private)? else {
        return Ok(None);
    };
    journals(path, recovering)?;
    let db = Connection::open(path, File::Volume, mode).map_err(|e| e.code)?;
    let after = stamp(path, private)?.ok_or(VOLUME_STALE)?;
    if before.identity != after.identity || (!recovering && before != after) {
        return Err(VOLUME_STALE);
    }
    Ok(Some(db))
}

// The adapter's transaction may change length and timestamps, but never
// the physical file that should receive the corresponding catalog receipt.
pub(super) fn modify(path: &Path, write: impl FnOnce() -> Result<()>) -> Result<()> {
    let before = stamp(path, true)?.ok_or(VOLUME_STALE)?;
    write()?;
    if stamp(path, true)?.is_some_and(|s| s.identity == before.identity) {
        Ok(())
    } else {
        Err(VOLUME_STALE)
    }
}

pub(super) fn checksum(path: &Path) -> Result<String> {
    let mut input = fs::File::open(path).map_err(io_code)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0_u8; 256 * 1024];
    loop {
        let count = input.read(&mut buffer).map_err(io_code)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(hex(&hash.finalize()))
}

// Publish without overwriting an unrelated file created after vacant().
// macOS can do this atomically even on a volume without hard-link support.
#[cfg(target_os = "macos")]
pub(crate) fn publish(temp: &Path, path: &Path) -> Result<()> {
    use std::{
        ffi::{CString, c_char},
        os::unix::ffi::OsStrExt,
    };
    unsafe extern "C" {
        fn renamex_np(from: *const c_char, to: *const c_char, flags: u32) -> i32;
    }
    const RENAME_EXCL: u32 = 0x00000004;
    let from = CString::new(temp.as_os_str().as_bytes()).map_err(|_| INVALID_ARGUMENT)?;
    let to = CString::new(path.as_os_str().as_bytes()).map_err(|_| INVALID_ARGUMENT)?;
    // SAFETY: both terminated paths remain alive until renamex_np returns.
    if unsafe { renamex_np(from.as_ptr(), to.as_ptr(), RENAME_EXCL) } != 0 {
        return Err(io_code(io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn publish(temp: &Path, path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }
    const MOVEFILE_WRITE_THROUGH: u32 = 8;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let from = wide(temp);
    let to = wide(path);
    // SAFETY: both paths came from successful filesystem calls. Keep them
    // alive across the rename. Never request REPLACE_EXISTING or COPY_ALLOWED.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io_code(io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) fn publish(temp: &Path, path: &Path) -> Result<()> {
    fs::hard_link(temp, path).map_err(io_code)?;
    fs::remove_file(temp).map_err(io_code)
}

pub(super) fn create(entry: &Entry, now: f64) -> Result<()> {
    let path = &entry.path;
    let temp = path.with_file_name(format!(".AndThen-{}.partial", new_id()));
    let db = Connection::open(&temp, File::Volume, Mode::Create).map_err(|e| e.code)?;
    let result = (|| {
        volume::manifest(
            &db.0,
            &[
                Text("create"),
                Text(&entry.id),
                Integer(entry.capacity.target),
                Real(now),
            ],
            &Request::silent(),
        )?;
        drop(db);
        journals(&temp, false)?;
        if !vacant(path)? {
            return Err(VOLUME_STALE);
        }
        publish(&temp, path)
    })();
    if let Err(code) = result {
        let _ = fs::remove_file(&temp);
        return Err(code);
    }
    #[cfg(unix)]
    fs::File::open(path.parent().ok_or(INVALID_ARGUMENT)?)
        .and_then(|dir| dir.sync_all())
        .map_err(io_code)?;
    Ok(())
}
