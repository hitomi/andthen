//! Rehydrate only the image inventory frozen in a catalog-only backup.
//! Never link an active external volume as a writable destination.
use super::*;
use crate::archive::files::Cleanup;
use std::{
    collections::BTreeSet,
    time::{SystemTime, UNIX_EPOCH},
};

struct Receipt {
    operation: String,
    digest: String,
    length: i64,
}
impl Receipt {
    fn present(&self, file: &Database) -> Result<bool> {
        Ok(file.scalar(c"SELECT EXISTS(SELECT 1 FROM images WHERE operation=? COLLATE NOCASE AND digest=? AND size=?)",
          &[Text(&self.operation),Text(&self.digest),Integer(self.length)])?==1)
    }
}

pub(super) struct Snapshot {
    inventory: BTreeSet<String>,
    included: Option<Receipt>,
    header: Header,
    checksum: String,
}

fn inventory(
    db: &Database,
    id: &str,
    expected: i64,
    source: &Database,
) -> Result<(BTreeSet<String>, Option<Receipt>)> {
    let mut ids = BTreeSet::new();
    db.query(
        c"SELECT digest FROM locations WHERE volume=?",
        &[Text(id)],
        |row| {
            if !ids.insert(text(row, 0)?) {
                return Err(DAMAGED_IMAGE);
            }
            Ok(())
        },
    )?;
    if ids.len() as i64 != expected {
        return Err(DAMAGED_IMAGE);
    }
    // An append committed to the original before the catalog checkpoint
    // is recoverable only under that exact operation, digest and byte count.
    let mut pending = None;
    db.query(
        c"SELECT id,digest,size FROM operations WHERE volume=? AND action='append'",
        &[Text(id)],
        |row| {
            if pending.is_some() || !valid_uuid(row.bytes(0)?) || row.integer(2) <= 0 {
                return Err(DAMAGED_IMAGE);
            }
            pending = Some(Receipt {
                operation: text(row, 0)?,
                digest: text(row, 1)?,
                length: row.integer(2),
            });
            Ok(())
        },
    )?;
    if let Some(receipt) = &pending {
        if !receipt.present(source)? {
            return Ok((ids, None));
        }
        if !ids.insert(receipt.digest.clone()) {
            return Err(DAMAGED_IMAGE);
        }
    }
    Ok((ids, pending))
}

// Keep one SQLite chunk in memory at a time, and verify its digest in the
// same pass. A failed verification rolls back that image's staging write.
fn copy_image(source: &Database, output: &Database, digest: &str, operation: &str) -> Result<()> {
    let mut size = None;
    source.query(
        c"SELECT size,format FROM images WHERE digest=?",
        &[Text(digest)],
        |row| {
            if size.is_some() || row.integer(0) <= 0 {
                return Err(DAMAGED_IMAGE);
            }
            size = Some((row.integer(0), text(row, 1)?));
            Ok(())
        },
    )?;
    let (length, format) = size.ok_or(DAMAGED_IMAGE)?;
    output.transaction(|| {
        output.run(
            c"INSERT INTO images VALUES(?,?,?,?)",
            &[
                Text(digest),
                Text(operation),
                Integer(length),
                Text(&format),
            ],
        )?;
        volume::stream(source, digest, length, |chunk| {
            output.run(
                c"INSERT INTO chunks VALUES(?,?,?)",
                &[
                    Text(digest),
                    Integer(chunk.integer(0)),
                    Blob(chunk.bytes(1)?),
                ],
            )
        })
    })
}

fn stage<'a>(
    source: &Database,
    path: &'a Path,
    id: &str,
    capacity: i64,
    ids: &BTreeSet<String>,
    included: Option<&Receipt>,
) -> Result<Cleanup<'a>> {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| INVALID_ARGUMENT)?
        .as_secs_f64();
    let file = Connection::open(path, File::Volume, Mode::Create).map_err(|e| e.code)?;
    let cleanup = Cleanup::new(path)?;
    volume::manifest(
        &file.0,
        &[Text("create"), Text(id), Integer(capacity), Real(time)],
        &Request::silent(),
    )?;
    for digest in ids {
        let op = included
            .filter(|r| &r.digest == digest)
            .map(|r| r.operation.clone())
            .unwrap_or_else(new_id);
        copy_image(source, &file.0, digest, &op)?;
    }
    volume::manifest(
        &file.0,
        &[Text("seal"), Text(id), Integer(1)],
        &Request::silent(),
    )?;
    drop(file);
    cleanup.check()?;
    Ok(cleanup)
}

pub(super) fn prepare(
    catalog: &Catalog<'_>,
    id: &str,
    revision: &Revision,
    source: &Path,
    original: &files::Stamp,
    destination: &Path,
) -> Result<Option<(Checked, Snapshot)>> {
    if revision.path != destination {
        return Err(VOLUME_STALE);
    }
    let input = files::open(source, Mode::Read, false)?.ok_or(operations::OFFLINE)?;
    let entry = Entry {
        id: id.to_owned(),
        path: destination.to_path_buf(),
        number: revision.number,
        version: revision.version,
        sealed: false,
        source: String::new(),
        capacity: Capacity {
            count: revision.count,
            bytes: revision.bytes,
            reusable: 0,
            target: revision.target,
        },
    };
    let current = entry.inspect(&input.0)?;
    if source == destination && !current.sealed {
        return Ok(None);
    }
    let (inventory, included) = inventory(catalog.0, id, revision.count, &input.0)?;
    let temp = destination.with_file_name(format!(".AndThen-{}.partial", new_id()));
    let cleanup = if files::vacant(destination)? {
        Some(stage(
            &input.0,
            &temp,
            id,
            revision.target,
            &inventory,
            included.as_ref(),
        )?)
    } else {
        None
    };
    drop(input);

    // A crash after rename leaves a sealed candidate. Verify the entire
    // inventory and original receipt again before adopting it.
    let candidate = if cleanup.is_some() {
        temp.as_path()
    } else {
        destination
    };
    let checked = Checked::new(candidate)?;
    let file = files::open(candidate, Mode::Read, false)?.ok_or(VOLUME_STALE)?;
    let header = entry.inspect(&file.0)?;
    if !header.sealed || header.capacity.count != inventory.len() as i64 {
        return Err(VOLUME_STALE);
    }
    file.0.query(c"SELECT digest FROM images", &[], |row| {
        if !inventory.contains(&text(row, 0)?) {
            return Err(VOLUME_STALE);
        }
        Ok(())
    })?;
    if let Some(receipt) = &included
        && !receipt.present(&file.0)?
    {
        return Err(VOLUME_STALE);
    }
    volume::manifest(&file.0, &[Text("verify"), Text(id)], &Request::silent())?;
    drop(file);
    let checksum = files::checksum(candidate)?;
    checked.check()?;
    files::journals(source, false)?;
    if files::stamp(source, false)?.as_ref() != Some(original) {
        return Err(VOLUME_STALE);
    }
    let checked = if let Some(guard) = cleanup {
        guard.check()?;
        checked.publish(destination)?
    } else {
        checked
    };
    Ok(Some((
        checked,
        Snapshot {
            inventory,
            included,
            header,
            checksum,
        },
    )))
}

impl Snapshot {
    pub(super) fn register(
        &self,
        db: &Database,
        id: &str,
        revision: &Revision,
        target: Value<'_>,
    ) -> Result<()> {
        let info = &self.header;
        let cap = info.capacity;
        let mut args = vec![
            Text(id),
            Integer(revision.version),
            Integer(revision.count),
            Integer(1),
            Integer(info.version),
            Real(info.created),
            Real(info.modified),
            Integer(cap.count),
            Integer(cap.bytes),
            Integer(cap.reusable),
            Integer(cap.target),
            Text(&self.checksum),
            target,
        ];
        match &self.included {
            Some(receipt) => args.extend([
                Text(&receipt.operation),
                Text(&receipt.digest),
                Integer(receipt.length),
            ]),
            None => args.extend([Null, Null, Null]),
        }
        args.extend(self.inventory.iter().map(|digest| Text(digest)));
        recovery::reconnect(db, &args, &Request::silent())
    }
}
