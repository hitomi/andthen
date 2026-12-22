//! Volume operations for the shared v1 catalog. The only durable state is
//! the operation row and the volume revision. Tickets own no SQLite handles.
use super::*;
use crate::{PURGE_CHANGED, documents::Catalog};
use std::collections::BTreeSet;

pub const OFFLINE: i32 = -101;
pub const EXTERNAL: i32 = -102;
pub const FOREIGN: i32 = -103;
pub const RESERVED: i32 = -104;
pub const REFERENCED: i32 = -105;
pub const PROVISIONAL: i32 = -106;
pub const NO_VOLUME: i32 = -107;

// A maintenance ticket authorizes publication against this exact file.
// On Unix, restoring mtime must not hide edits made during verification.
#[derive(PartialEq)]
struct Selection {
    stamp: files::Stamp,
    #[cfg(unix)]
    changed: (i64, i64),
}
fn selection(path: &Path, private: bool) -> Result<Selection> {
    let stamp = files::stamp(path, private)?.ok_or(OFFLINE)?;
    #[cfg(unix)]
    let changed = {
        use std::os::unix::fs::MetadataExt;
        let info = std::fs::symlink_metadata(path).map_err(files::io_code)?;
        (info.ctime(), info.ctime_nsec())
    };
    Ok(Selection {
        stamp,
        #[cfg(unix)]
        changed,
    })
}

pub(super) struct Audit {
    stamp: Selection,
    header: Header,
    checksum: Option<String>,
    inventory: Vec<String>,
    receipt: Option<(String, String, i64)>,
}

impl Entry {
    pub(super) fn lookup(catalog: &Database, id: &str) -> Result<Self> {
        if !valid_uuid(id.as_bytes()) {
            return Err(DAMAGED_IMAGE);
        }
        let mut entry = None;
        lifecycle::directory(catalog, "volume", &[Text(id)], |row| {
            entry = Some(Self::read(row)?);
            Ok(())
        })?;
        entry.ok_or(NO_VOLUME)
    }

    fn writable(&self, root: &Path) -> Result<()> {
        if !self.source.is_empty() {
            return Err(EXTERNAL);
        }
        if !files::local(&self.path, root) {
            let dir = self.path.parent().ok_or(INVALID_ARGUMENT)?;
            if !self.sealed
                || dir
                    .join("AndThen.sqlite")
                    .try_exists()
                    .map_err(|_| READ_ONLY)?
            {
                return Err(FOREIGN);
            }
        }
        files::stamp(&self.path, true)?.ok_or(OFFLINE)?;
        Ok(())
    }

    pub(super) fn audit(
        &self,
        db: &Database,
        append: Option<&str>,
        private: bool,
    ) -> Result<Audit> {
        let before = selection(&self.path, private)?;
        let header = self.inspect(db)?;
        let mut inventory = Vec::new();
        let mut receipt = None;
        db.query(c"SELECT operation,digest,size FROM images", &[], |row| {
            if !valid_uuid(row.bytes(0)?) {
                return Err(DAMAGED_IMAGE);
            }
            let id = text(row, 1)?;
            if append == Some(&id) {
                let size = row.integer(2);
                volume::stream(db, &id, size, |_| Ok(()))?;
                receipt = Some((text(row, 0)?, id.clone(), size));
            }
            inventory.push(id);
            Ok(())
        })?;
        if append.is_none() {
            volume::manifest(db, &[Text("verify"), Text(&self.id)], &Request::silent())?;
        }
        let checksum = header
            .sealed
            .then(|| files::checksum(&self.path))
            .transpose()?;
        if selection(&self.path, private)? != before {
            return Err(VOLUME_STALE);
        }
        Ok(Audit {
            stamp: before,
            header,
            checksum,
            inventory,
            receipt,
        })
    }

    fn verified(&self, catalog: &Database, private: bool) -> Result<Selection> {
        let before = selection(&self.path, private)?;
        let file = files::open(&self.path, Mode::Read, false)?.ok_or(OFFLINE)?;
        let audit = self.audit(&file.0, None, private)?;
        if before != audit.stamp
            || self.version != audit.header.version
            || self.sealed != audit.header.sealed
        {
            return Err(VOLUME_STALE);
        }
        if self.capacity.bytes != audit.header.capacity.bytes
            || catalog.scalar(
                c"SELECT EXISTS(SELECT 1 FROM volumes WHERE id=? AND checksum IS ?)",
                &[Text(&self.id), audit.checksum.as_deref().map_or(Null, Text)],
            )? == 0
        {
            return Err(DAMAGED_IMAGE);
        }
        let mut args = vec![
            Text(&self.id),
            Integer(self.capacity.count),
            Integer(audit.header.capacity.count),
        ];
        args.extend(audit.inventory.iter().map(|id| Text(id)));
        recovery::verify(catalog, &args, &Request::silent())?;
        Ok(audit.stamp)
    }

    fn maintain(&self, catalog: &Database, purge: Option<&Purge>) -> Result<i64> {
        let before = self.verified(catalog, true)?;
        let db = files::open(&self.path, Mode::Write, false)?.ok_or(OFFLINE)?;
        let mut args = vec![
            Text(&self.id),
            Integer(self.version),
            Integer(i64::from(purge.is_none())),
        ];
        let op = new_id();
        let mut stage = vec![Text(&self.id), Text(&op)];
        if let Some(purge) = purge {
            stage.push(Text("purge"));
            stage.extend(purge.ids.iter().map(|id| Text(id)));
            args.extend_from_slice(&stage[3..]);
        } else {
            stage.extend([Text("compact"), Null, Null]);
        }
        catalog.transaction(|| {
            self.require_current(catalog)?;
            if let Some(purge) = purge {
                purge.recheck(catalog)?;
            }
            if selection(&self.path, true)? != before {
                return Err(VOLUME_STALE);
            }
            lifecycle::stage(catalog, &stage, &Request::silent())
        })?;
        files::modify(&self.path, || {
            volume::maintain(&db.0, &args, &Request::silent())
        })?;
        let evidence = self.audit(&db.0, None, true)?;
        let reclaimed = self
            .capacity
            .bytes
            .saturating_sub(evidence.header.capacity.bytes)
            .max(0);
        evidence.publish(catalog, self, &op, None, false)?;
        Ok(purge.map_or(reclaimed, |batch| batch.ids.len() as i64))
    }
}

impl Audit {
    pub(super) fn publish(
        &self,
        catalog: &Database,
        entry: &Entry,
        op: &str,
        pending: Option<&[String]>,
        recovering: bool,
    ) -> Result<i64> {
        if !recovering && entry.version.checked_add(1) != Some(self.header.version) {
            return Err(VOLUME_STALE);
        }
        let mut args = entry.evidence(&self.header);
        args.extend([self.checksum.as_deref().map_or(Null, Text), Text(op)]);
        if let Some((operation, id, size)) = &self.receipt {
            args.extend([Text(operation), Text(id), Integer(*size)]);
        } else {
            args.extend([Null; 3]);
        }
        args.push(Integer(pending.map_or(-1, |p| p.len() as i64)));
        if let Some(pending) = pending {
            args.extend(pending.iter().map(|id| Text(id)));
        }
        args.extend(self.inventory.iter().map(|id| Text(id)));
        if selection(&entry.path, true)? != self.stamp {
            return Err(VOLUME_STALE);
        }
        entry.require_current(catalog)?;
        recovery::resolve(catalog, &args, &Request::silent())
    }
}

/// Verification may run after releasing the writer lock. The host must
/// keep this volume reserved until publication returns or the ticket drops.
pub struct Seal {
    entry: Entry,
    op: String,
    stamp: Selection,
}
pub struct VerifiedSeal {
    seal: Seal,
    evidence: Audit,
}

impl Seal {
    pub fn verify(self) -> Result<VerifiedSeal> {
        let db = files::open(&self.entry.path, Mode::Read, false)?.ok_or(OFFLINE)?;
        let evidence = self.entry.audit(&db.0, None, true)?;
        if self.stamp != evidence.stamp || !evidence.header.sealed {
            return Err(VOLUME_STALE);
        }
        Ok(VerifiedSeal {
            seal: self,
            evidence,
        })
    }
}

impl VerifiedSeal {
    pub fn publish(self, catalog: &Catalog<'_>) -> Result<()> {
        self.evidence
            .publish(catalog.0, &self.seal.entry, &self.seal.op, None, false)
            .map(|_| ())
    }
}

pub struct Purge {
    id: String,
    version: i64,
    ids: BTreeSet<String>,
}
pub struct ScannedPurge(Purge);

fn pending(catalog: &Database, id: &str) -> Result<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    catalog.query(lifecycle::PENDING, &[Text(id)], |row| {
        ids.insert(text(row, 0)?);
        Ok(())
    })?;
    Ok(ids)
}

impl Purge {
    /// Bind confirmation to the exact sorted set without exporting a list of
    /// potentially thousands of original IDs through a native file lease.
    pub fn review(&self) -> (i64, String) {
        let mut hash = Sha256::new();
        for value in std::iter::once(&self.id).chain(&self.ids) {
            hash.update((value.len() as u64).to_be_bytes());
            hash.update(value.as_bytes());
        }
        (self.ids.len() as i64, hex(&hash.finalize()))
    }
    fn recheck(&self, catalog: &Database) -> Result<()> {
        if self.version != catalog.scalar(c"PRAGMA data_version", &[])?
            || self.ids != pending(catalog, &self.id)?
        {
            return Err(PURGE_CHANGED);
        }
        Ok(())
    }
    pub fn check(self, reader: &Catalog<'_>) -> Result<ScannedPurge> {
        if reader
            .0
            .scalar(&lifecycle::purge_query()?, &[Text(&self.id)])?
            != 0
        {
            return Err(REFERENCED);
        }
        Ok(ScannedPurge(self))
    }
}
impl ScannedPurge {
    pub fn apply(self, catalog: &Catalog<'_>, root: &Path, owners: &[String]) -> Result<i64> {
        self.0.recheck(catalog.0)?;
        if owners.iter().any(|id| self.0.ids.contains(id)) {
            return Err(PROVISIONAL);
        }
        let entry = Entry::lookup(catalog.0, &self.0.id)?;
        entry.writable(&files::root(catalog.0, root)?)?;
        entry.maintain(catalog.0, Some(&self.0))
    }
}

impl Catalog<'_> {
    pub fn verify_volume(&self, id: &str, path: &Path) -> Result<()> {
        let mut entry = Entry::lookup(self.0, id)?;
        files::validate(path)?;
        entry.path = path.to_path_buf();
        entry.verified(self.0, false).map(|_| ())
    }

    pub fn begin_seal(&self, root: &Path, id: &str) -> Result<Seal> {
        let root = files::root(self.0, root)?;
        let entry = Entry::lookup(self.0, id)?;
        if entry.capacity.count <= 0 || entry.sealed || !files::local(&entry.path, &root) {
            return Err(VOLUME_STALE);
        }
        entry.writable(&root)?;
        let file = files::open(&entry.path, Mode::Write, false)?.ok_or(OFFLINE)?;
        let op = entry.seal_file(self.0, &file.0)?;
        let stamp = selection(&entry.path, true)?;
        Ok(Seal { entry, op, stamp })
    }

    pub fn compact_volume(&self, root: &Path, id: &str) -> Result<i64> {
        let entry = Entry::lookup(self.0, id)?;
        if entry.capacity.reusable <= 0 {
            return Ok(0);
        }
        entry.writable(&files::root(self.0, root)?)?;
        entry.maintain(self.0, None)
    }

    pub fn reviewed_purge(&self, id: &str, proof: &str) -> Result<Purge> {
        self.plan_purge(id, None)?
            .filter(|plan| plan.review().1 == proof)
            .ok_or(PURGE_CHANGED)
    }

    pub fn plan_purge(
        &self,
        id: &str,
        confirmed: Option<&BTreeSet<String>>,
    ) -> Result<Option<Purge>> {
        Entry::lookup(self.0, id)?;
        let version = self.0.scalar(c"PRAGMA data_version", &[])?;
        let ids = pending(self.0, id)?;
        if confirmed.is_some_and(|expected| expected != &ids) {
            return Err(PURGE_CHANGED);
        }
        Ok((!ids.is_empty()).then(|| Purge {
            id: id.to_owned(),
            version,
            ids,
        }))
    }
}

/// Continue independently after any malformed or inaccessible job. Only
/// host-approved external archives can be repaired outside the library.
pub fn recover(
    catalog: &Catalog<'_>,
    root: &Path,
    reserved: &[String],
    protected: impl FnOnce() -> Result<Vec<String>>,
    external: bool,
    mut report: impl FnMut(i64, Result<i64>),
) -> Result<()> {
    let catalog = catalog.0;
    if catalog.read_only() {
        return Err(READ_ONLY);
    }
    let root = files::root(catalog, root)?;
    let mut jobs = Vec::new();
    catalog.query(lifecycle::RECOVERY, &[], |row| {
        let job = (|| {
            Ok((
                text(row, 0)?,
                text(row, 1)?,
                text(row, 2)?,
                text(row, 3)?,
                row.integer(4) != 0,
            ))
        })();
        jobs.push(job);
        Ok(())
    })?;
    // A modern purge carries an exact authorization digest. Only replay
    // legacy jobs against the current provisional document references.
    let mut provisional = Some(protected);
    let mut pending = None;
    for job in jobs {
        let (id, op, action, digest, legacy) = match job {
            Ok(job) => job,
            Err(error) => {
                report(0, Err(error));
                continue;
            }
        };
        if reserved.iter().any(|v| v.eq_ignore_ascii_case(&id)) {
            continue;
        }
        let mut number = 0;
        let result = (|| {
            if !valid_uuid(op.as_bytes()) {
                return Err(DAMAGED_IMAGE);
            }
            let entry = Entry::lookup(catalog, &id)?;
            number = entry.number;
            let local = files::local(&entry.path, &root);
            if !external && (!local || !entry.source.is_empty()) {
                return Ok(0);
            }
            if action == "create"
                && local
                && entry.path.file_name()
                    == Some(std::ffi::OsStr::new(&format!(
                        "Images-{:04}.sqlite",
                        entry.number
                    )))
                && files::vacant(&entry.path)?
            {
                catalog.transaction(|| {
                    lifecycle::rollback(catalog, &[Text(&id), Text("create")], &Request::silent())
                })?;
                return Ok(0);
            }
            if !external && files::stamp(&entry.path, true)?.is_none() {
                return Ok(0);
            }
            entry.writable(&root)?;
            let db = files::open(&entry.path, Mode::Write, true)?.ok_or(OFFLINE)?;
            let audit =
                entry.audit(&db.0, (action == "append").then_some(digest.as_str()), true)?;
            let owners = if !legacy {
                None
            } else if catalog.scalar(c"SELECT NOT EXISTS(SELECT 1 FROM pending_writes)", &[])? != 0
            {
                Some(&[][..])
            } else {
                if let Some(read) = provisional.take() {
                    pending = Some(read());
                }
                match &pending {
                    Some(Ok(owners)) => Some(owners.as_slice()),
                    Some(Err(error)) => return Err(*error),
                    None => return Err(PROVISIONAL),
                }
            };
            audit.publish(catalog, &entry, &op, owners, true)
        })();
        if result != Ok(0) {
            report(number, result);
        }
    }
    Ok(())
}
