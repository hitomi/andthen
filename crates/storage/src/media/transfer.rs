//! Two-step transfer. Hash and stage outside the writer lock. The ticket holds
//! file evidence, never the catalog reader or a borrowed SQLite pointer.
mod rebuild;
use super::*;
use crate::{
    archive::{
        self,
        files::{Checked, copy},
    },
    documents::Catalog,
};
use std::fs;

pub const REMOVE_FAILED: i32 = -108;
pub const TARGET_CHANGED: i32 = -109;

pub enum Operation {
    Prepare,
    Move { confirmed: bool },
    Attach { import: bool },
}

fn foreign(root: &Path, file: &Path) -> Result<bool> {
    let dir = file.parent().ok_or(INVALID_ARGUMENT)?;
    Ok(!files::local(file, root)
        && dir
            .join("AndThen.sqlite")
            .try_exists()
            .map_err(files::io_code)?)
}

fn private(root: &Path, file: &Path) -> Result<()> {
    if foreign(root, file)? {
        return Err(operations::FOREIGN);
    }
    files::stamp(file, true)?.ok_or(operations::OFFLINE)?;
    Ok(())
}

#[derive(PartialEq)]
struct Revision {
    path: PathBuf,
    number: i64,
    version: i64,
    bytes: i64,
    target: i64,
    count: i64,
    checksum: Option<String>,
    external: bool,
    sealed: bool,
}

impl Revision {
    fn read(db: &Database, id: &str) -> Result<Self> {
        let mut revision = None;
        lifecycle::directory(db, "volume", &[Text(id)], |row| {
            let entry = Entry::read(row)?;
            revision = Some(Self {
                path: entry.path,
                number: entry.number,
                version: entry.version,
                bytes: entry.capacity.bytes,
                target: entry.capacity.target,
                count: entry.capacity.count,
                checksum: entry.sealed.then(|| text(row, 9)).transpose()?,
                external: !entry.source.is_empty(),
                sealed: entry.sealed,
            });
            Ok(())
        })?;
        revision.ok_or(operations::NO_VOLUME)
    }
}

// Preserve the selected directory even if the same file is moved into
// a replacement folder while the catalog transaction is committing.
#[cfg(unix)]
fn folder_id(path: &Path) -> Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let dir = fs::metadata(path.parent().ok_or(INVALID_ARGUMENT)?).map_err(files::io_code)?;
    Ok((dir.dev(), dir.ino()))
}

pub struct Prepared {
    #[cfg(unix)]
    folder: (u64, u64),
    root: PathBuf,
    id: String,
    revision: Revision,
    source: PathBuf,
    original: files::Stamp,
    target: PathBuf,
    checked: Option<Checked>,
    action: Action,
}
enum Action {
    Prepare,
    Move { original: Checked, output: fs::File },
    Link { local: bool },
    Rebuild(Box<rebuild::Snapshot>),
}

impl Catalog<'_> {
    /// An injected codec verifies test/custom formats. Native v1 verification
    /// streams the volume and matches the complete catalog inventory in Rust.
    pub fn prepare_transfer(
        &self,
        id: &str,
        root: &Path,
        selected: &Path,
        op: Operation,
        mut verify: impl FnMut(&Path) -> Result<bool>,
    ) -> Result<Prepared> {
        let canonical = files::root(self.0, root)?;
        files::validate(selected)?;
        let revision = Revision::read(self.0, id)?;
        let name = format!("Images-{:04}.sqlite", revision.number);
        let (source, target, local) = match op {
            Operation::Attach { import } => {
                let local = root.join(name);
                let linked = if import {
                    local.clone()
                } else {
                    selected.to_path_buf()
                };
                (selected.to_path_buf(), linked.clone(), linked == local)
            }
            _ => {
                if !revision.sealed || revision.checksum.is_none() {
                    return Err(VOLUME_STALE);
                }
                if matches!(op, Operation::Move { confirmed: false }) {
                    fs::create_dir_all(selected).map_err(files::io_code)?;
                }
                (revision.path.clone(), selected.join(name), false)
            }
        };
        files::validate(&source)?;
        #[cfg(unix)]
        let folder = folder_id(&target)?;
        files::journals(&source, false)?;
        let original = files::stamp(&source, false)?.ok_or(operations::OFFLINE)?;
        // An external active volume can now contain newer images, or the
        // selected file may be the sealed result of a previous interrupted
        // restore. A direct link would make the wrong inventory writable.
        if revision.external && !revision.sealed && matches!(op, Operation::Attach { .. }) {
            let destination = root.join(format!("Images-{:04}.sqlite", revision.number));
            #[cfg(unix)]
            let home = folder_id(&destination)?;
            if let Some((checked, snapshot)) =
                rebuild::prepare(self, id, &revision, &source, &original, &destination)?
            {
                return Ok(Prepared {
                    #[cfg(unix)]
                    folder: home,
                    root: canonical,
                    id: id.to_owned(),
                    revision,
                    source,
                    original,
                    target: destination,
                    checked: Some(checked),
                    action: Action::Rebuild(Box::new(snapshot)),
                });
            }
        }
        let mut audit = |file: &Path| {
            if !verify(file)? {
                self.verify_volume(id, file)?;
            }
            Ok(())
        };
        let moving = if matches!(op, Operation::Move { .. }) {
            if revision.external {
                return Err(operations::EXTERNAL);
            }
            private(&canonical, &source)?;
            Some(Checked::new(&source)?)
        } else {
            None
        };
        let confirmed = matches!(op, Operation::Move { confirmed: true })
            .then(|| Checked::new(&target))
            .transpose()?;
        audit(&source)?;
        if files::stamp(&source, false)?.as_ref() != Some(&original) {
            return Err(VOLUME_STALE);
        }
        let checked = if let Some(existing) = confirmed {
            // Consent never authorizes recreating a vanished destination.
            existing.check()?;
            if files::stamp(&target, true)?.is_none_or(|s| s.identity == original.identity) {
                return Err(VOLUME_STALE);
            }
            audit(&target)?;
            existing.check()?;
            Some(existing)
        } else if matches!(op, Operation::Attach { .. }) && source == target {
            None
        } else {
            if foreign(&canonical, &target)? {
                return Err(operations::FOREIGN);
            }
            Some(copy(&source, &target, true, &mut audit)?)
        };
        let action = if let Some(original) = moving {
            // FlushFileBuffers needs GENERIC_WRITE on Windows. Keep this exact
            // handle through the final checks, without truncating or creating.
            let mut options = fs::OpenOptions::new();
            options.read(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                // No replacement or new writer while committing. Open the
                // reparse point itself to avoid following a swapped link.
                options.write(true).share_mode(1).custom_flags(0x00200000);
            }
            let output = options.open(&target).map_err(files::io_code)?;
            output.sync_all().map_err(files::io_code)?;
            if files::checksum(&source)? != revision.checksum.as_deref().ok_or(VOLUME_STALE)? {
                return Err(VOLUME_STALE);
            }
            Action::Move { original, output }
        } else if matches!(op, Operation::Attach { .. }) {
            Action::Link { local }
        } else {
            Action::Prepare
        };
        Ok(Prepared {
            #[cfg(unix)]
            folder,
            root: canonical,
            id: id.to_owned(),
            revision,
            source,
            original,
            target,
            checked,
            action,
        })
    }
}

impl Prepared {
    pub fn target(&self) -> &Path {
        &self.target
    }

    pub(crate) fn source_check(&self) -> Result<()> {
        files::journals(&self.source, false)?;
        if files::stamp(&self.source, false)?.as_ref() != Some(&self.original) {
            return Err(VOLUME_STALE);
        }
        if let Action::Move { original, .. } = &self.action {
            private(&self.root, &self.source)?;
            original.check()?;
        }
        Ok(())
    }

    pub(crate) fn target_check(&self) -> Result<()> {
        #[cfg(unix)]
        if folder_id(&self.target)? != self.folder {
            return Err(TARGET_CHANGED);
        }
        if let Some(ticket) = &self.checked {
            private(&self.root, &self.target)?;
            ticket.check()?;
        }
        if let Action::Move { output, .. } = &self.action {
            let metadata = output.metadata().map_err(files::io_code)?;
            if i64::try_from(metadata.len()) != Ok(self.revision.bytes) {
                return Err(TARGET_CHANGED);
            }
            #[cfg(unix)]
            let identity = {
                use std::os::unix::fs::MetadataExt;
                (metadata.dev(), metadata.ino())
            };
            #[cfg(windows)]
            let identity = files::file_identity(output, true)?;
            let expected = files::stamp(&self.target, true)?.ok_or(TARGET_CHANGED)?;
            if identity != expected.identity {
                return Err(TARGET_CHANGED);
            }
        }
        Ok(())
    }

    pub fn commit(self, catalog: Catalog<'_>) -> Result<()> {
        let db = catalog.0;
        files::root(db, &self.root)?;
        if Revision::read(db, &self.id)? != self.revision {
            return Err(VOLUME_STALE);
        }
        self.source_check()?;
        self.target_check()?;
        let target = Text(self.target.to_str().ok_or(INVALID_ARGUMENT)?);
        let id = Text(&self.id);
        match &self.action {
            Action::Prepare => Ok(()),
            Action::Rebuild(snapshot) => snapshot.register(db, &self.id, &self.revision, target),
            Action::Link { local } => {
                let access = if *local {
                    private(&self.root, &self.target)?;
                    1
                } else if self.revision.external || foreign(&self.root, &self.target)? {
                    2
                } else {
                    0
                };
                db.transaction(|| {
                    archive::directory(
                        db,
                        &[Text("link"), target, id, Integer(access)],
                        &Request::silent(),
                    )?;
                    self.source_check()?;
                    self.target_check()?;
                    Ok(())
                })
            }
            Action::Move { .. } => {
                let source = Text(self.source.to_str().ok_or(INVALID_ARGUMENT)?);
                let digest = Text(self.revision.checksum.as_deref().ok_or(VOLUME_STALE)?);
                let relocate = |from, to| {
                    archive::directory(
                        db,
                        &[
                            Text("relocate"),
                            to,
                            id,
                            Integer(self.revision.version),
                            digest,
                            from,
                        ],
                        &Request::silent(),
                    )
                };
                relocate(source, target)?;
                // An unplug or replacement during commit must preserve the
                // original. Only roll back to a still-verified source.
                self.source_check()?;
                if self.target_check().is_err() {
                    self.source_check()?;
                    relocate(target, source)?;
                    return Err(TARGET_CHANGED);
                }
                self.source_check()?;
                fs::remove_file(&self.source).map_err(|_| REMOVE_FAILED)
            }
        }
    }
}
