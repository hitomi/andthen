//! Backup and restoration change only the private snapshot, never the source.
//! Files are published only after checking the staged catalog and image copies.
pub(crate) mod files;
mod job;
pub use job::{Adapter, Outcome, Snapshot, restore};
mod plan;

use crate::{
    DAMAGED_IMAGE, INVALID_SNAPSHOT, OWNER_MISSING, Request, UNLOCATED, database,
    lifecycle::{UNINDEXED, changed_one},
    sqlite::{
        Database, INVALID_ARGUMENT, Result,
        Value::{self, *},
    },
};
use std::{ffi::CString, path::Path};

fn snapshot_kind(db: &Database) -> Result<bool> {
    let mut full = None;
    db.query(
        c"SELECT value FROM properties WHERE name='snapshot-kind'",
        &[],
        |row| {
            full = match row.bytes(0)? {
                b"catalog" => Some(false),
                b"full" => Some(true),
                _ => None,
            };
            Ok(())
        },
    )?;
    full.ok_or(INVALID_SNAPSHOT)
}

pub(super) fn mark_private(db: &Database, id: Value) -> Result<()> {
    db.run(
        c"DELETE FROM properties WHERE name='restore-source:'||?",
        &[id],
    )?;
    changed_one(db)?;
    if db.scalar(
        c"SELECT EXISTS(SELECT 1 FROM properties WHERE name='restore-source:'||?)",
        &[id],
    )? != 0
    {
        return Err(crate::VOLUME_STALE);
    }
    Ok(())
}

pub(super) fn directory(db: &Database, args: &[Value], request: &Request) -> Result<()> {
    let [Text(op), params @ ..] = args else {
        return Err(INVALID_ARGUMENT);
    };
    match (*op, params) {
        ("preview", []) => db.query(c"SELECT value='full',(SELECT coalesce(sum(count),0) FROM volumes),
            (SELECT count(*) FROM records) FROM properties WHERE name='snapshot-kind' AND value IN ('full','catalog')",
            &[], |row| request.read(row)),
        ("restored", []) => db.query(c"SELECT EXISTS(SELECT 1 FROM properties WHERE name='restored-from')",
            &[], |row| request.read(row)),
        // The host may unlink the source after this commit. A silent no-op
        // or a different version at the same path must preserve both files.
        ("relocate", [Text(_), Text(_), Integer(_), Text(_), Text(_)]) => db.transaction(|| {
            db.run(c"UPDATE volumes SET path=?1 WHERE id=?2 AND version=?3 AND checksum=?4 AND path=?5
                AND sealed=1 AND NOT EXISTS(SELECT 1 FROM operations WHERE volume=?2)", params)?;
            if db.changes() != 1 || db.scalar(
                c"SELECT EXISTS(SELECT 1 FROM volumes WHERE path=? AND id=? AND version=? AND checksum=? AND sealed=1)",
                &params[..4])? != 1 {
                return Err(crate::VOLUME_STALE);
            }
            Ok(())
        }),
        ("link", [path @ Text(_), volume @ Text(_), Integer(access @ 0..=2)]) => {
            db.run(c"UPDATE volumes SET path=? WHERE id=?", &[*path, *volume])?;
            changed_one(db)?;
            match access {
                1 => db.run(
                    c"DELETE FROM properties WHERE name='restore-source:'||?",
                    &[*volume],
                ),
                2 => db.run(
                    c"INSERT OR REPLACE INTO properties VALUES('restore-source:'||?,'readonly')",
                    &[*volume],
                ),
                _ => Ok(()),
            }
        }
        ("private", [id @ Text(_)]) => db.transaction(|| mark_private(db,*id)),
        ("reconnect", params) => crate::recovery::reconnect(db,params,request),
        _ => Err(INVALID_ARGUMENT),
    }
}

fn rewrite(db: &Database, mode: &str, root: &Path) -> Result<()> {
    match mode {
        "full" | "catalog" => db.run(
            c"INSERT OR REPLACE INTO properties VALUES('snapshot-kind',?)",
            &[Text(mode)],
        )?,
        "restore" => {
            crate::content::authority::initialize(db)?;
            // Keep the snapshot bytes available for an independent decision.
            // They do not own a writer, a volume operation or a backup barrier.
            if db.scalar(c"SELECT EXISTS(SELECT 1 FROM pending_writes w LEFT JOIN image_permits p ON w.id=p.item WHERE p.item IS NULL)",&[])?!=0{
                return Err(INVALID_SNAPSHOT)
            }
            db.run(c"INSERT INTO inherited_images SELECT p.publication,w.intent,c.fingerprint FROM image_permits p JOIN pending_writes w ON p.item=w.id JOIN commits c ON c.publication=p.publication",&[])?;
            db.run(c"INSERT INTO inherited_layers SELECT publication,digest,bytes FROM image_permits JOIN pending_layers USING(item)",&[])?;
            db.run(c"DELETE FROM pending_writes", &[])?;
            db.run(c"DELETE FROM operations", &[])?;
            db.run(
                c"UPDATE deliveries SET acknowledged=1 WHERE acknowledged=0",
                &[],
            )?;
            db.run(c"INSERT OR REPLACE INTO properties SELECT 'restored-from',value FROM properties WHERE name='snapshot-kind'",&[])?;
            db.run(
                c"INSERT OR IGNORE INTO image_refs(owner,digest)
                SELECT r.id, image.atom FROM records r, json_tree(json_extract(CAST(r.body AS TEXT),
                '$.imageID', '$.originalID', '$.attachments')) image WHERE r.kind<>'clipboard' AND image.type='text'",
                &[],
            )?;
            db.run(
                c"DELETE FROM pending_deletion WHERE EXISTS (
                SELECT 1 FROM image_refs WHERE digest=pending_deletion.digest)",
                &[],
            )?;
            db.run(c"DELETE FROM properties WHERE name='snapshot-kind'", &[])?;
            db.run(c"INSERT OR REPLACE INTO properties SELECT 'restore-source:'||id,'awaiting' FROM volumes",&[])?;
        }
        _ => return Err(INVALID_ARGUMENT),
    }
    if mode != "full" {
        db.run(
            c"UPDATE volumes SET count=(SELECT count(*) FROM locations WHERE volume=volumes.id)
            WHERE count<=0 AND EXISTS(SELECT 1 FROM locations WHERE volume=volumes.id)",
            &[],
        )?;
    }
    // Break unique-path cycles before rebasing every old path, even offline
    // volumes, inside the destination. Never use an untrusted path component.
    db.run(c"UPDATE volumes SET path='pending:'||id", &[])?;
    let mut volumes = Vec::new();
    db.query(c"SELECT id,number FROM volumes", &[], |row| {
        let number = row.integer(1);
        let id = row.bytes(0)?;
        if !andthen_core::storage::valid_uuid(id) {
            return Err(DAMAGED_IMAGE);
        }
        volumes.push((
            std::str::from_utf8(id)
                .map_err(|_| DAMAGED_IMAGE)?
                .to_owned(),
            number,
        ));
        Ok(())
    })?;
    for (id, number) in volumes {
        let path = root.join(format!("Images-{number:04}.sqlite"));
        db.run(
            c"UPDATE volumes SET path=?1 WHERE id=?2 AND path='pending:'||?2",
            &[Text(path.to_str().ok_or(INVALID_ARGUMENT)?), Text(&id)],
        )?;
        changed_one(db)?;
    }
    Ok(())
}

fn include_seals(db: &Database, seals: &[Value]) -> Result<()> {
    let (rows, remainder) = seals.as_chunks::<9>();
    if !remainder.is_empty() {
        return Err(INVALID_ARGUMENT);
    }
    for row in rows {
        let [
            Integer(_),
            Integer(_),
            Integer(_),
            Real(_),
            Real(_),
            Text(_),
            Text(_),
            Integer(_),
            Integer(_),
        ] = row
        else {
            return Err(DAMAGED_IMAGE);
        };
        // Preserve the pinned reader's references and owner edits. Only seal
        // metadata may cross the snapshot boundary.
        db.run(c"UPDATE volumes SET sealed=1,version=?1,bytes=?2,reusable=?3,created=?4,modified=?5,checksum=?6
             WHERE id=?7 AND sealed=0 AND version=?1-1 AND count=?8 AND target=?9",row)?;
        changed_one(db)?;
    }
    Ok(())
}

fn prepare(db: &Database, args: &[Value]) -> Result<()> {
    let [
        Text(mode @ ("restore" | "full" | "catalog")),
        Text(folder),
        seals @ ..,
    ] = args
    else {
        return Err(INVALID_ARGUMENT);
    };
    let root = Path::new(folder);
    if !root.is_absolute() || folder.contains('\0') || (*mode != "full" && !seals.is_empty()) {
        return Err(INVALID_ARGUMENT);
    }
    database::integrity(db)?;
    db.transaction(|| {
        match *mode {
            "restore" => {
                snapshot_kind(db)?;
            }
            "full" => {
                let sql = CString::new(format!("SELECT EXISTS({UNINDEXED})"))
                    .map_err(|_| INVALID_ARGUMENT)?;
                if db.scalar(&sql, &[])? != 0 {
                    return Err(OWNER_MISSING);
                }
                if db.scalar(
                    c"SELECT EXISTS(SELECT 1 FROM image_refs r WHERE NOT EXISTS
                        (SELECT 1 FROM locations WHERE digest=r.digest))",
                    &[],
                )? != 0
                {
                    return Err(UNLOCATED);
                }
                include_seals(db, seals)?;
            }
            _ => {}
        }
        rewrite(db, mode, root)
    })?;
    db.query(c"PRAGMA wal_checkpoint(TRUNCATE)", &[], |row| {
        if row.integer(0) == 0 { Ok(()) } else { Err(5) } // SQLITE_BUSY
    })?;
    db.query(c"PRAGMA journal_mode=DELETE", &[], |row| {
        if row.bytes(0)? == b"delete" {
            Ok(())
        } else {
            Err(5)
        }
    })
}
