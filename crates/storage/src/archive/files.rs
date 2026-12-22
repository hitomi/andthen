//! Publication never overwrites a name. Preserve a verified file's original
//! identity through nested callbacks and the copies of all its neighbors.
use crate::{
    VOLUME_STALE,
    media::files::{self, Stamp, io_code, journals, stamp, vacant},
    sqlite::Result,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub(crate) struct Checked {
    path: PathBuf,
    stamp: Stamp,
    #[cfg(unix)]
    changed: (i64, i64),
}

impl Checked {
    pub fn new(path: &Path) -> Result<Self> {
        journals(path, false)?;
        let stamp = stamp(path, true)?.ok_or(VOLUME_STALE)?;
        #[cfg(unix)]
        let changed = {
            use std::os::unix::fs::MetadataExt;
            let meta = fs::symlink_metadata(path).map_err(io_code)?;
            (meta.ctime(), meta.ctime_nsec())
        };
        Ok(Self {
            path: path.to_owned(),
            stamp,
            #[cfg(unix)]
            changed,
        })
    }

    pub fn check(&self) -> Result<()> {
        let current = Self::new(&self.path)?;
        #[cfg(unix)]
        if self.changed != current.changed {
            return Err(VOLUME_STALE);
        }
        if self.stamp != current.stamp {
            return Err(VOLUME_STALE);
        }
        Ok(())
    }

    pub fn publish(self, destination: &Path) -> Result<Self> {
        self.check()?;
        if !vacant(destination)? {
            return Err(VOLUME_STALE);
        }
        files::publish(&self.path, destination)?;
        // A successful rename changes ctime only. Rebind before checking
        // for changes made during the next volume's copy.
        let published = Self::new(destination)?;
        if published.stamp != self.stamp {
            return Err(VOLUME_STALE);
        }
        Ok(published)
    }
}

pub(super) fn temporary(folder: &Path, suffix: &str) -> PathBuf {
    folder.join(format!(".AndThen-{}.{suffix}", uuid::Uuid::new_v4()))
}

// Do not delete a replacement at a previously staged path.
pub(crate) struct Cleanup<'a>(&'a Path, (u64, u64));
impl<'a> Cleanup<'a> {
    pub fn new(path: &'a Path) -> Result<Self> {
        Ok(Self(path, stamp(path, true)?.ok_or(VOLUME_STALE)?.identity))
    }
    pub fn check(&self) -> Result<()> {
        if stamp(self.0, true)?.is_some_and(|s| s.identity == self.1) {
            Ok(())
        } else {
            Err(VOLUME_STALE)
        }
    }
}
impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        if self.check().is_ok() {
            let _ = fs::remove_file(self.0);
        }
    }
}

pub(crate) fn copy(
    source: &Path,
    target: &Path,
    reuse: bool,
    verify: impl FnOnce(&Path) -> Result<()>,
) -> Result<Checked> {
    let folder = target.parent().ok_or(VOLUME_STALE)?;
    journals(source, false)?;
    let source_stamp = stamp(source, false)?.ok_or(VOLUME_STALE)?;
    if !vacant(target)? {
        let existing = Checked::new(target)?;
        if !reuse || source_stamp.identity == existing.stamp.identity {
            return Err(VOLUME_STALE);
        }
        verify(target)?;
        existing.check()?;
        return Ok(existing);
    }
    let temp = temporary(folder, "partial");
    if !vacant(&temp)? {
        return Err(VOLUME_STALE);
    }
    let _cleanup = private_copy(source, &temp)?;
    if stamp(source, false)?.as_ref() != Some(&source_stamp) {
        return Err(VOLUME_STALE);
    }
    let checked = Checked::new(&temp)?;
    verify(&temp)?;
    checked.publish(target)
}

fn private_copy<'a>(source: &Path, temp: &'a Path) -> Result<Cleanup<'a>> {
    let mut input = fs::File::open(source).map_err(io_code)?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut output = options.open(temp).map_err(io_code)?;
    let cleanup = Cleanup::new(temp)?;
    io::copy(&mut input, &mut output).map_err(io_code)?;
    output.sync_all().map_err(io_code)?;
    drop(output);
    cleanup.check()?;
    Ok(cleanup)
}

/// Never let SQLite open the backup itself. Even READONLY may create a
/// shared-memory index in its directory. Replay committed WAL frames on
/// the private copy only. An active rollback journal needs the original
/// writer to finish recovery before we can use this snapshot.
pub(super) fn snapshot<'a>(
    source: &Path,
    temp: &'a Path,
    temp_wal: &'a Path,
) -> Result<(Cleanup<'a>, Option<Cleanup<'a>>)> {
    let wal = files::sidecar(source, "-wal");
    let before = versions(source)?;
    if !vacant(temp)? {
        return Err(VOLUME_STALE);
    }
    let main = private_copy(source, temp)?;
    let log = before
        .1
        .as_ref()
        .map(|_| private_copy(&wal, temp_wal))
        .transpose()?;
    if versions(source)? != before {
        return Err(VOLUME_STALE);
    }
    Ok((main, log))
}

pub(super) fn versions(source: &Path) -> Result<(Stamp, Option<Stamp>)> {
    if stamp(&files::sidecar(source, "-journal"), false)?.is_some() {
        return Err(crate::JOURNAL);
    }
    Ok((
        stamp(source, false)?.ok_or(VOLUME_STALE)?,
        stamp(&files::sidecar(source, "-wal"), false)?,
    ))
}
