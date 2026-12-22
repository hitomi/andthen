//! The same ordered path list may be copied before and after replacement.
//! File identity therefore belongs to the observation, never to the most
//! recent path lookup or to clipboard deduplication.
use super::*;
use andthen_core::content::{Availability, FileRef, FileRevision};
use std::{
    fs,
    path::{Path, PathBuf},
};

type Identity = (u64, u64);

fn revision(metadata: &fs::Metadata) -> Option<FileRevision> {
    if !metadata.is_file() {
        return None;
    }
    #[cfg(unix)]
    let modified = {
        use std::os::unix::fs::MetadataExt;
        (metadata.mtime(), metadata.mtime_nsec())
    };
    #[cfg(windows)]
    let modified = {
        use std::os::windows::fs::MetadataExt;
        let ticks = metadata.last_write_time();
        (
            (ticks / 10_000_000) as i64 - 11644473600,
            ((ticks % 10_000_000) * 100) as i64,
        )
    };
    Some(FileRevision {
        length: metadata.len().try_into().ok()?,
        modified,
    })
}

fn inspect(path: &Path) -> std::result::Result<(Identity, Option<FileRevision>), Availability> {
    if !path.is_absolute() {
        return Err(Availability::Unreadable);
    }
    let metadata = fs::symlink_metadata(path).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound if path.parent().is_some_and(Path::is_dir) => {
            Availability::Missing
        }
        std::io::ErrorKind::NotFound => Availability::Offline,
        _ => Availability::Unreadable,
    })?;
    if metadata.is_symlink() {
        return Err(Availability::Replaced);
    }
    if !metadata.is_file() && !metadata.is_dir() {
        return Err(Availability::Unreadable);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(((metadata.dev(), metadata.ino()), revision(&metadata)))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        // Never follow a reparse point. Open directories for metadata only.
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(Availability::Replaced);
        }
        let handle = fs::OpenOptions::new()
            .access_mode(0x80)
            .custom_flags(0x0220_0000)
            .open(path)
            .map_err(|_| Availability::Unreadable)?;
        let id = crate::media::files::file_identity(&handle, false)
            .map_err(|_| Availability::Unreadable)?;
        let metadata = handle.metadata().map_err(|_| Availability::Unreadable)?;
        Ok((id, revision(&metadata)))
    }
}

/// Call only for an authorized new observation, never when hydrating history.
pub fn freeze_file(path: PathBuf) -> FileRef {
    let ((identity, revision), availability) = match inspect(&path) {
        Ok(identity) => (identity, Availability::Ready),
        Err(state) => (((0, 0), None), state),
    };
    FileRef {
        path,
        identity,
        revision,
        availability,
    }
}

/// Rechecking may change availability, never the expected object.
pub fn recheck_file(file: &mut FileRef) {
    file.availability = match inspect(&file.path) {
        Ok(_) if file.identity == (0, 0) => Availability::Unreadable,
        Ok(actual) if actual == (file.identity, file.revision) => Availability::Ready,
        Ok(_) => Availability::Replaced,
        Err(state) => state,
    }
}

/// Read through the returned handle. A successful path preflight alone
/// does not protect against replacement between inspection and open.
pub fn open_reviewed(file: &FileRef) -> std::result::Result<fs::File, Availability> {
    if file.identity == (0, 0) {
        return Err(Availability::Unreadable);
    }
    let expected = (file.identity, file.revision);
    if inspect(&file.path)? != expected {
        return Err(Availability::Replaced);
    }
    let handle = fs::File::open(&file.path).map_err(|_| Availability::Unreadable)?;
    let metadata = handle.metadata().map_err(|_| Availability::Unreadable)?;
    if !metadata.is_file() {
        return Err(Availability::Unreadable);
    }
    #[cfg(unix)]
    let actual = {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino())
    };
    #[cfg(windows)]
    let actual =
        crate::media::files::file_identity(&handle, false).map_err(|_| Availability::Unreadable)?;
    if (actual, revision(&metadata)) != expected || inspect(&file.path)? != expected {
        return Err(Availability::Replaced);
    }
    Ok(handle)
}

pub(super) fn witnesses(files: &[FileRef]) -> Result<Vec<u8>> {
    let values = files
        .iter()
        .map(|file| {
            let state = match file.availability {
                Availability::Ready if file.identity == (0, 0) => return Err(INVALID_ARGUMENT),
                Availability::Ready => "ready",
                Availability::Offline => "offline",
                Availability::Missing => "missing",
                Availability::Replaced => "replaced",
                Availability::Unreadable => "unreadable",
            };
            Ok((file.identity, file.revision, state))
        })
        .collect::<Result<Vec<_>>>()?;
    serde_json::to_vec(&values).map_err(|_| INVALID_ARGUMENT)
}

pub(crate) fn bind(db: &Database, id: &str, event: &str, encoded: &[u8]) -> Result<()> {
    db.run(
        c"UPDATE occurrences SET witnesses=?1 WHERE item=?2 AND id=?3 AND representation='files'
        AND (witnesses IS NULL OR witnesses=?1)",
        &[Blob(encoded), Text(id), Text(event)],
    )?;
    if db.changes() != 1 {
        return Err(VOLUME_STALE);
    }
    Ok(())
}

impl Catalog<'_> {
    /// Return the frozen evidence only. The caller refreshes availability
    /// outside the catalog lock before using a particular file.
    pub fn file_refs(&self, reference: ContentRef, event: Option<Uuid>) -> Result<Vec<FileRef>> {
        let mut files = None;
        let event = event.map(key);
        self.0.query(c"SELECT v.material,e.witnesses FROM revisions v
            JOIN occurrences e ON e.item=v.item AND e.version=v.version
            WHERE v.item=?1 AND v.version=?2 AND e.representation='files' AND (?3 IS NULL OR e.id=?3)
            LIMIT 2", &[Text(&key(reference.id())),Integer(reference.version().ok_or(INVALID_ARGUMENT)? as i64),event.as_deref().map_or(Null,Text)],|row|{
            if files.is_some(){return Err(VOLUME_STALE)}
            let material=parse(row.bytes(0)?)?;
            let paths=material["filePaths"].as_array().ok_or(INVALID_ARGUMENT)?;
            files=Some(decode(paths,row.bytes(1)?)?);
            Ok(())
        })?;
        files.ok_or(VOLUME_STALE)
    }
}

pub(super) fn decode(paths: &[Json], encoded: &[u8]) -> Result<Vec<FileRef>> {
    let frozen: Vec<(Identity, Option<FileRevision>, String)> =
        serde_json::from_slice(encoded).map_err(|_| VOLUME_STALE)?;
    if paths.is_empty() || paths.len() != frozen.len() {
        return Err(VOLUME_STALE);
    }
    paths
        .iter()
        .zip(frozen)
        .map(|(path, (identity, revision, state))| {
            let availability = match state.as_str() {
                "ready" if identity != (0, 0) => Availability::Ready,
                "missing" => Availability::Missing,
                "offline" => Availability::Offline,
                "unreadable" => Availability::Unreadable,
                "replaced" => Availability::Replaced,
                _ => return Err(INVALID_ARGUMENT),
            };
            Ok(FileRef {
                path: path.as_str().ok_or(INVALID_ARGUMENT)?.into(),
                identity,
                revision,
                availability,
            })
        })
        .collect()
}
