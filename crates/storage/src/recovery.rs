//! Reconcile a durable catalog intent with the adapter's inspected header,
//! physical receipts, verified file checksum and any legacy pending owners.
//! Resolve it under one write transaction, never after a separate approval.
use crate::{
    DAMAGED_IMAGE, PURGE_CHANGED, PURGE_MISMATCH, Request, VOLUME_STALE, lifecycle,
    sqlite::{
        Database, INVALID_ARGUMENT, Result,
        Value::{self, *},
    },
};
use std::collections::HashSet;

fn compare(
    db: &Database,
    volume: &str,
    expected: i64,
    actual: i64,
    inventory: &[Value],
    append: Option<(&str, bool)>,
    purge: bool,
) -> Result<Vec<String>> {
    let mut present = HashSet::with_capacity(inventory.len());
    if expected < 0 || actual != inventory.len() as i64 {
        return Err(DAMAGED_IMAGE);
    }
    for image in inventory {
        let Text(id) = image else {
            return Err(INVALID_ARGUMENT);
        };
        if !present.insert(id.as_bytes()) {
            return Err(DAMAGED_IMAGE);
        }
    }
    if let Some((digest, written)) = append
        && present.remove(digest.as_bytes()) != written
    {
        return Err(DAMAGED_IMAGE);
    }
    let mut missing = Vec::new();
    let mut count = 0;
    db.query(
        c"SELECT digest FROM locations WHERE volume=?",
        &[Text(volume)],
        |row| {
            count += 1;
            let id = row.bytes(0)?;
            if append.is_some_and(|(digest, _)| digest.as_bytes() == id) {
                return Err(DAMAGED_IMAGE);
            }
            if !present.remove(id) {
                if !purge {
                    return Err(DAMAGED_IMAGE);
                }
                missing.push(
                    std::str::from_utf8(id)
                        .map_err(|_| DAMAGED_IMAGE)?
                        .to_owned(),
                );
            }
            Ok(())
        },
    )?;
    if count != expected || !present.is_empty() {
        return Err(DAMAGED_IMAGE);
    }
    Ok(missing)
}

pub(super) fn verify(db: &Database, args: &[Value], _: &Request) -> Result<()> {
    let [
        Text(volume),
        Integer(expected),
        Integer(actual),
        inventory @ ..,
    ] = args
    else {
        return Err(INVALID_ARGUMENT);
    };
    compare(db, volume, *expected, *actual, inventory, None, false).map(|_| ())
}

struct Intent {
    id: String,
    action: String,
    digest: Option<String>,
    size: Option<i64>,
    bytes: i64,
    checksum: Option<String>,
    sealed: bool,
}

fn intent(db: &Database, expected: &[Value]) -> Result<Intent> {
    let mut result = None;
    db.query(
        c"SELECT o.id,o.action,o.digest,o.size,o.digest IS NULL,o.size IS NULL,
              v.bytes,v.checksum,v.checksum IS NULL,v.sealed
              FROM volumes v JOIN operations o ON o.volume=v.id
              WHERE v.id=? AND v.version=? AND v.count=? AND v.target=?",
        expected,
        |row| {
            let text = |row: &mut crate::sqlite::Row, i| {
                std::str::from_utf8(row.bytes(i)?)
                    .map(str::to_owned)
                    .map_err(|_| DAMAGED_IMAGE)
            };
            result = Some(Intent {
                id: text(row, 0)?,
                action: text(row, 1)?,
                digest: (row.integer(4) == 0).then(|| text(row, 2)).transpose()?,
                size: (row.integer(5) == 0).then(|| row.integer(3)),
                bytes: row.integer(6),
                checksum: (row.integer(8) == 0).then(|| text(row, 7)).transpose()?,
                sealed: row.integer(9) != 0,
            });
            Ok(())
        },
    )?;
    result.ok_or(VOLUME_STALE)
}

/// Fresh writes have an adapter receipt and a durable intent. Match both
/// inside the publication transaction. Only crash recovery needs to enumerate
/// every image in the file.
pub(super) fn complete_write(db: &Database, args: &[Value], request: &Request) -> Result<()> {
    let [
        Text(volume),
        Integer(previous),
        Integer(expected),
        Text(file),
        Integer(0),
        Integer(version),
        Real(_),
        Real(_),
        Integer(_),
        Integer(_),
        Integer(_),
        Integer(target),
        Text(operation),
        receipt @ ..,
    ] = args
    else {
        return Err(INVALID_ARGUMENT);
    };
    if volume != file || version != previous {
        return Err(VOLUME_STALE);
    }
    db.transaction(|| {
        let job = intent(
            db,
            &[
                Text(volume),
                Integer(*previous),
                Integer(*expected),
                Integer(*target),
            ],
        )?;
        if job.sealed || !job.id.eq_ignore_ascii_case(operation) {
            return Err(VOLUME_STALE);
        }
        let added = match (job.action.as_str(), receipt) {
            ("create", []) if *expected == 0 && job.digest.is_none() && job.size.is_none() => Null,
            ("append", [Text(actual), Text(id), Integer(size)])
                if *size > 0
                    && actual.eq_ignore_ascii_case(operation)
                    && job.size == Some(*size)
                    && job.digest.as_deref() == Some(*id) =>
            {
                Text(id)
            }
            _ => return Err(DAMAGED_IMAGE),
        };
        let mut publish = args[..3].to_vec();
        publish.extend_from_slice(&args[4..12]);
        publish.extend([Null, added]);
        lifecycle::publish(db, &publish, request)
    })
}

/// A catalog-only backup can be taken between the append and its catalog
/// commit. Accept exactly the frozen inventory plus that one receipt. The
/// source file may since have acquired other images and a different revision.
pub(super) fn reconnect(db: &Database, args: &[Value], request: &Request) -> Result<()> {
    let [
        Text(volume),
        Integer(_),
        Integer(expected),
        Integer(1),
        Integer(1..),
        Real(_),
        Real(_),
        Integer(count),
        Integer(_),
        Integer(_),
        Integer(_),
        Text(_),
        Text(path),
        operation,
        digest,
        length,
        inventory @ ..,
    ] = args
    else {
        return Err(INVALID_ARGUMENT);
    };
    db.transaction(|| {
        if db.scalar(
            c"SELECT EXISTS(SELECT 1 FROM volumes v
            JOIN properties p ON p.name='restore-source:'||v.id
            WHERE v.id=? AND v.sealed=0 AND v.path=?)",
            &[Text(volume), Text(path)],
        )? != 1
        {
            return Err(VOLUME_STALE);
        }
        let appended = match (operation, digest, length) {
            (Null, Null, Null) => None,
            (Text(op), Text(id), Integer(size @ 1..)) => {
                let pending = db.scalar(
                    c"SELECT EXISTS(SELECT 1 FROM operations WHERE volume=?
                    AND action='append' AND id=? COLLATE NOCASE AND digest=? AND size=?)",
                    &[Text(volume), Text(op), Text(id), Integer(*size)],
                )?;
                if pending != 1 {
                    return Err(VOLUME_STALE);
                }
                Some((*id, true))
            }
            _ => return Err(DAMAGED_IMAGE),
        };
        compare(db, volume, *expected, *count, inventory, appended, false)?;
        let mut publish = args[..12].to_vec();
        publish.push(*digest);
        lifecycle::publish(db, &publish, request)?;
        crate::archive::mark_private(db, Text(volume))
    })
}

fn confirm_purge(
    db: &Database,
    volume: &str,
    intent: &Intent,
    removed: &[String],
    pending: &[Value],
) -> Result<()> {
    if intent.digest.is_some() || intent.size.is_some() {
        let approval = andthen_core::volume::deletion_digest(removed.iter().map(String::as_str));
        if intent.size != Some(removed.len() as i64) || intent.digest.as_ref() != Some(&approval) {
            return Err(PURGE_MISMATCH);
        }
        return Ok(());
    }
    // Older intents lack an approval hash. Require the original pending
    // list, with no current record, preference or provisional owner.
    let mut missing: HashSet<_> = removed.iter().map(|s| s.as_bytes()).collect();
    if missing.is_empty()
        || pending.iter().any(|id| match id {
            Text(id) => missing.contains(id.as_bytes()),
            _ => true,
        })
    {
        return Err(PURGE_CHANGED);
    }
    db.query(
        c"SELECT digest FROM pending_deletion p WHERE volume=?
        AND NOT EXISTS(SELECT 1 FROM image_refs WHERE digest=p.digest)",
        &[Text(volume)],
        |row| {
            if !missing.remove(row.bytes(0)?) {
                return Err(PURGE_CHANGED);
            }
            Ok(())
        },
    )?;
    if missing.is_empty() {
        Ok(())
    } else {
        Err(PURGE_CHANGED)
    }
}

const PUBLISHED: i64 = 0;
const ROLLED_BACK: i64 = 1;
const INCOMPLETE: i64 = 2;

pub(super) fn resolve(db: &Database, args: &[Value], request: &Request) -> Result<i64> {
    let [
        Text(volume),
        Integer(previous),
        Integer(expected),
        Text(file),
        Integer(sealed @ 0..=1),
        Integer(version),
        Real(_),
        Real(_),
        Integer(count),
        Integer(bytes),
        Integer(_),
        Integer(target),
        checksum @ (Text(_) | Null),
        recovering @ (Text(_) | Null),
        verified_op,
        verified_digest,
        verified_size,
        Integer(owners),
        tail @ ..,
    ] = args
    else {
        return Err(INVALID_ARGUMENT);
    };
    if volume != file {
        return Err(VOLUME_STALE);
    }
    let legacy = usize::try_from((*owners).max(0)).map_err(|_| INVALID_ARGUMENT)?;
    let (pending, inventory) = tail.split_at_checked(legacy).ok_or(INVALID_ARGUMENT)?;
    db.transaction(|| {
        let job = intent(
            db,
            &[
                Text(volume),
                Integer(*previous),
                Integer(*expected),
                Integer(*target),
            ],
        )?;
        if let Text(id) = recovering
            && !job.id.eq_ignore_ascii_case(id)
        {
            return Err(VOLUME_STALE);
        }
        let mut append = None;
        let mut added = Null;
        let mut outcome = PUBLISHED;
        let action = job.action.as_str();
        match action {
            "append" | "create" if matches!(recovering, Text(_)) => {
                if job.sealed || *sealed != 0 || version != previous {
                    return Err(VOLUME_STALE);
                }
                if action == "create" {
                    if *count != 0 || job.digest.is_some() || job.size.is_some() {
                        return Err(DAMAGED_IMAGE);
                    }
                } else {
                    let (Some(id), Some(size @ 1..)) = (job.digest.as_deref(), job.size) else {
                        return Err(DAMAGED_IMAGE);
                    };
                    if id.is_empty() {
                        return Err(DAMAGED_IMAGE);
                    }
                    match (verified_op, verified_digest, verified_size) {
                        (Text(op), Text(image), Integer(length))
                            if job.id.eq_ignore_ascii_case(op)
                                && *image == id
                                && *length == size =>
                        {
                            append = Some((id, true));
                            added = Text(id);
                        }
                        (Null, Null, Null) => {
                            append = Some((id, false));
                            outcome = INCOMPLETE;
                        }
                        _ => return Err(DAMAGED_IMAGE),
                    }
                }
            }
            "purge" | "compact" | "seal" => {
                if matches!(recovering, Text(_)) && version == previous {
                    let digest = if let Text(s) = checksum {
                        Some(*s)
                    } else {
                        None
                    };
                    if job.sealed != (*sealed != 0)
                        || job.bytes != *bytes
                        || job.checksum.as_deref() != digest
                        || (job.sealed && digest.is_none())
                    {
                        return Err(DAMAGED_IMAGE);
                    }
                    compare(db, volume, *expected, *count, inventory, None, false)?;
                    lifecycle::rollback(db, &[Text(volume), Text(action)], request)?;
                    return Ok(ROLLED_BACK);
                }
                if previous.checked_add(1) != Some(*version)
                    || (job.sealed || action == "seal") != (*sealed != 0)
                {
                    return Err(VOLUME_STALE);
                }
            }
            _ => return Err(DAMAGED_IMAGE),
        }
        if (*sealed != 0) != matches!(checksum, Text(_)) {
            return Err(DAMAGED_IMAGE);
        }
        let removed = compare(
            db,
            volume,
            *expected,
            *count,
            inventory,
            append,
            action == "purge",
        )?;
        if action == "purge" {
            if job.digest.is_none()
                && job.size.is_none()
                && (*owners < 0 || !matches!(recovering, Text(_)))
            {
                return Err(PURGE_CHANGED);
            }
            confirm_purge(db, volume, &job, &removed, pending)?;
        }
        let mut publish = args[..3].to_vec();
        publish.extend_from_slice(&args[4..13]);
        publish.push(added);
        publish.extend(removed.iter().map(|id| Text(id)));
        lifecycle::publish(db, &publish, request)?;
        Ok(outcome)
    })
}
