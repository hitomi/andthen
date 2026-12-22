//! Local v1 image store. The caller serializes access to the catalog. The
//! catalog intent, volume transaction and catalog receipt commit separately.
//! Recovery touches only files named by an unfinished intent.
mod capture;
pub use capture::Layers;
pub(crate) mod files;
pub mod operations;
pub mod overview;
mod reader;
pub mod transfer;
use reader::{Lookup, find};
#[cfg(test)]
mod tests;

use crate::{
    DAMAGED_IMAGE, READ_ONLY, Request, VOLUME_MISMATCH, VOLUME_STALE,
    connection::{Connection, File, Mode},
    lifecycle, recovery,
    sqlite::{
        Database, INVALID_ARGUMENT, Result, Row,
        Value::{self, *},
    },
    volume,
};
use andthen_core::{
    storage::valid_uuid,
    volume::{Capacity, estimated_bytes, placement},
};
use sha2::{Digest, Sha256};
use std::{
    fmt::Write,
    path::{Path, PathBuf},
};

pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(64);
    for b in bytes {
        write!(output, "{b:02x}").expect("writing to String");
    }
    output
}
fn new_id() -> String {
    uuid::Uuid::new_v4()
        .hyphenated()
        .to_string()
        .to_ascii_uppercase()
}
fn text(row: &mut Row, column: i32) -> Result<String> {
    std::str::from_utf8(row.bytes(column)?)
        .map(str::to_owned)
        .map_err(|_| DAMAGED_IMAGE)
}

struct Entry {
    id: String,
    path: PathBuf,
    number: i64,
    sealed: bool,
    version: i64,
    capacity: Capacity,
    source: String,
}

struct Header {
    sealed: bool,
    version: i64,
    created: f64,
    modified: f64,
    capacity: Capacity,
}

impl Entry {
    fn read(row: &mut Row) -> Result<Self> {
        let id = text(row, 0)?;
        let path = PathBuf::from(text(row, 2)?);
        files::validate(&path)?;
        if !valid_uuid(id.as_bytes())
            || !(0..=1).contains(&row.integer(3))
            || row.integer(1) <= 0
            || row.integer(7) <= 0
            || row.integer(8) <= 0
        {
            return Err(DAMAGED_IMAGE);
        }
        Ok(Self {
            id,
            path,
            number: row.integer(1),
            sealed: row.integer(3) != 0,
            version: row.integer(8),
            capacity: Capacity {
                count: row.integer(4),
                bytes: row.integer(5),
                reusable: row.integer(6),
                target: row.integer(7),
            },
            source: text(row, 13)?,
        })
    }

    fn inspect(&self, db: &Database) -> Result<Header> {
        let mut info = None;
        volume::header(db, |row| {
            if !row.bytes(0)?.eq_ignore_ascii_case(self.id.as_bytes()) {
                return Err(VOLUME_MISMATCH);
            }
            if row.integer(3) != self.capacity.target {
                return Err(VOLUME_STALE);
            }
            info = Some(Header {
                sealed: row.integer(2) != 0,
                version: row.integer(1),
                created: row.real(4),
                modified: row.real(5),
                capacity: Capacity {
                    count: row.integer(6),
                    bytes: row.integer(7),
                    reusable: row.integer(8),
                    target: row.integer(3),
                },
            });
            Ok(())
        })?;
        info.ok_or(DAMAGED_IMAGE)
    }

    fn checked_writer(&self, db: &Database) -> Result<()> {
        let h = self.inspect(db)?;
        if h.sealed
            || self.sealed
            || h.version != self.version
            || h.capacity.count != self.capacity.count
            || h.capacity.bytes != self.capacity.bytes
            || h.capacity.reusable != self.capacity.reusable
        {
            return Err(VOLUME_STALE);
        }
        Ok(())
    }

    fn evidence<'a>(&'a self, header: &Header) -> Vec<Value<'a>> {
        let cap = header.capacity;
        vec![
            Text(&self.id),
            Integer(self.version),
            Integer(self.capacity.count),
            Text(&self.id),
            Integer(header.sealed.into()),
            Integer(header.version),
            Real(header.created),
            Real(header.modified),
            Integer(cap.count),
            Integer(cap.bytes),
            Integer(cap.reusable),
            Integer(cap.target),
        ]
    }

    fn require_current(&self, catalog: &Database) -> Result<()> {
        if catalog.scalar(
            c"SELECT EXISTS(SELECT 1 FROM volumes WHERE id=? AND path=? AND version=? AND count=?
                AND target=? AND sealed=? AND bytes=? AND NOT EXISTS (
                    SELECT 1 FROM properties WHERE name='restore-source:'||volumes.id))",
            &[
                Text(&self.id),
                Text(self.path.to_str().ok_or(INVALID_ARGUMENT)?),
                Integer(self.version),
                Integer(self.capacity.count),
                Integer(self.capacity.target),
                Integer(self.sealed.into()),
                Integer(self.capacity.bytes),
            ],
        )? == 0
        {
            return Err(VOLUME_STALE);
        }
        Ok(())
    }

    fn stage(&self, catalog: &Database, action: &str, details: &[Value]) -> Result<String> {
        let op = new_id();
        let mut params = vec![Text(&self.id), Text(&op), Text(action)];
        params.extend_from_slice(details);
        catalog.transaction(|| {
            if action != "create" {
                self.require_current(catalog)?;
            }
            lifecycle::stage(catalog, &params, &Request::silent())
        })?;
        Ok(op)
    }

    fn complete(
        &mut self,
        catalog: &Database,
        db: &Database,
        op: &str,
        receipt: &[Value],
    ) -> Result<()> {
        let header = self.inspect(db)?;
        if !receipt.is_empty()
            && db.scalar(
                c"SELECT EXISTS(SELECT 1 FROM images WHERE operation=? AND digest=? AND size=?)",
                receipt,
            )? == 0
        {
            return Err(DAMAGED_IMAGE);
        }
        let mut args = self.evidence(&header);
        args.push(Text(op));
        args.extend_from_slice(receipt);
        recovery::complete_write(catalog, &args, &Request::silent())?;
        self.capacity = header.capacity;
        Ok(())
    }

    fn seal_file(&self, catalog: &Database, db: &Database) -> Result<String> {
        self.checked_writer(db)?;
        let op = self.stage(catalog, "seal", &[Null, Null])?;
        files::modify(&self.path, || {
            volume::manifest(
                db,
                &[Text("seal"), Text(&self.id), Integer(self.version)],
                &Request::silent(),
            )
        })?;
        Ok(op)
    }

    fn seal(&self, catalog: &Database, db: &Database) -> Result<()> {
        let op = self.seal_file(catalog, db)?;
        self.audit(db, None, true)?
            .publish(catalog, self, &op, None, false)
            .map(|_| ())
    }
}

/// One ingest, optionally borrowing archive reservations and synchronous
/// diagnostics. The catalog directory spelling
/// must be preserved (e.g. /var vs /private/var) for later backup checks.
struct MediaWriter<'a> {
    catalog: &'a Database,
    root: PathBuf,
    physical: PathBuf,
    reserved: &'a str,
    request: Option<&'a Request<'a>>,
}

impl<'a> MediaWriter<'a> {
    fn new(catalog: &'a Database, root: &'a Path) -> Result<Self> {
        if catalog.read_only() {
            return Err(READ_ONLY);
        }
        let physical = files::root(catalog, root)?;
        let root = if root.is_absolute()
            && !root
                .components()
                .any(|part| part == std::path::Component::ParentDir)
        {
            root.to_path_buf()
        } else {
            physical.clone()
        };
        Ok(Self {
            catalog,
            root,
            physical,
            reserved: "[]",
            request: None,
        })
    }

    fn issue(&self, number: i64, reason: &str) -> Result<()> {
        if let Some(request) = self.request {
            let name = format!("Images-{number:04}.sqlite");
            self.catalog
                .query(c"SELECT ?,?", &[Text(&name), Text(reason)], |row| {
                    request.read(row)
                })?;
        }
        Ok(())
    }

    fn active(&self, id: &str) -> Result<Option<(Entry, Connection)>> {
        let mut active = None;
        let mut skip = false;
        lifecycle::directory(
            self.catalog,
            "writer",
            &[Text(id), Text(self.reserved)],
            |row| {
                if active.is_some() || skip {
                    return Ok(());
                }
                let entry = Entry::read(row)?;
                if !files::local(&entry.path, &self.physical) {
                    return Ok(());
                }
                // Keep offline or stale copies intact. A shared physical file must
                // never receive a write, even when its contents match exactly.
                let Ok(Some(reader)) = files::open(&entry.path, Mode::Read, false) else {
                    return Ok(());
                };
                if entry.checked_writer(&reader.0).is_err() {
                    return Ok(());
                }
                drop(reader);
                if matches!(files::stamp(&entry.path, true), Err(READ_ONLY)) {
                    skip = true;
                    return self.issue(entry.number, "shared");
                }
                let db = files::open(&entry.path, Mode::Write, false)?.ok_or(VOLUME_STALE)?;
                entry.checked_writer(&db.0)?;
                active = Some((entry, db));
                Ok(())
            },
        )?;
        Ok(active)
    }

    fn create(&self, target: i64, now: f64) -> Result<(Entry, Connection)> {
        let catalog = self.catalog;
        let mut next = None;
        catalog.query(lifecycle::NEXT, &[], |row| {
            next = Some((row.integer(0), self.root.join(text(row, 1)?)));
            Ok(())
        })?;
        let (number, path) = next.ok_or(DAMAGED_IMAGE)?;
        match files::vacant(&path) {
            Ok(true) => {}
            Ok(false) | Err(VOLUME_STALE) => {
                self.issue(number, "occupied")?;
                return Err(VOLUME_STALE);
            }
            Err(crate::JOURNAL) => {
                self.issue(number, "journal")?;
                return Err(crate::JOURNAL);
            }
            Err(error) => return Err(error),
        }
        let mut entry = Entry {
            id: new_id(),
            path,
            number,
            sealed: false,
            version: 1,
            source: String::new(),
            capacity: Capacity {
                count: 0,
                bytes: 0,
                reusable: 0,
                target,
            },
        };
        let op = entry.stage(
            catalog,
            "create",
            &[
                Integer(number),
                Text(entry.path.to_str().ok_or(INVALID_ARGUMENT)?),
                Real(now),
                Integer(target),
            ],
        )?;
        files::create(&entry, now)?;
        let db = files::open(&entry.path, Mode::Write, false)?.ok_or(VOLUME_STALE)?;
        entry.complete(catalog, &db.0, &op, &[])?;
        Ok((entry, db))
    }

    fn append(&self, bytes: &[u8], id: &str, target: i64, now: f64) -> Result<()> {
        let catalog = self.catalog;
        let size = bytes.len() as i64;
        let mut active = self.active(id)?;
        let plan = placement(
            active.as_ref().map(|(e, _)| e.capacity),
            estimated_bytes(size),
            size,
            target,
        );
        if plan.seal_current {
            let (entry, db) = active.take().ok_or(VOLUME_STALE)?;
            entry.seal(catalog, &db.0)?;
        }
        let (mut entry, db) = if plan.create {
            self.create(target, now)?
        } else {
            active.ok_or(VOLUME_STALE)?
        };
        let op = entry.stage(catalog, "append", &[Text(id), Integer(size)])?;
        files::modify(&entry.path, || {
            volume::append(
                &db.0,
                &[Text(&entry.id), Text(id), Text(&op), Blob(bytes), Real(now)],
                &Request::silent(),
            )
        })?;
        entry.complete(catalog, &db.0, &op, &[Text(&op), Text(id), Integer(size)])?;
        if plan.seal_written {
            entry.seal(catalog, &db.0)?;
        }

        Ok(())
    }
}

#[cfg(test)]
fn reservations(json: &str) -> Result<Vec<&str>> {
    if json == "[]" {
        return Ok(Vec::new());
    }
    let keys: Vec<&str> = serde_json::from_str(json).map_err(|_| INVALID_ARGUMENT)?;
    if !keys.iter().all(|key| valid_uuid(key.as_bytes())) {
        return Err(INVALID_ARGUMENT);
    }
    Ok(keys)
}

impl Connection {
    pub fn put_image(&self, root: &Path, bytes: &[u8], target: i64, now: f64) -> Result<String> {
        self.put_staged_image(root, bytes, target, now, |_| Ok(()))
    }

    /// The catalog owner may register its pending document before the first
    /// volume intent. A fully verified existing copy needs no staging.
    pub(crate) fn put_staged_image(
        &self,
        root: &Path,
        bytes: &[u8],
        target: i64,
        now: f64,
        stage: impl FnOnce(&str) -> Result<()>,
    ) -> Result<String> {
        if bytes.is_empty() || target <= 0 || !now.is_finite() {
            return Err(INVALID_ARGUMENT);
        }
        let writer = MediaWriter::new(&self.0, root)?;
        let id = hex(&Sha256::digest(bytes));
        if matches!(find(&self.0, &id, &[], |_| Ok(()))?, Lookup::Verified) {
            return Ok(id);
        }
        stage(&id)?;
        writer.append(bytes, &id, target, now)?;
        Ok(id)
    }

    /// Missing media remain pending. Continue independent recovery jobs
    /// after a damaged volume, then report the first failure to the caller.
    pub fn recover_media(&self, root: &Path) -> Result<()> {
        let mut first = Ok(());
        operations::recover(
            &crate::documents::Catalog(&self.0),
            root,
            &[],
            || Err(operations::PROVISIONAL),
            false,
            |_, code| {
                if let Err(error) = code {
                    first = first.and(Err(error));
                }
            },
        )?;
        first
    }
}
