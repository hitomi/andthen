//! Coordinate changes to the catalog with independently committed image
//! files. Never start a transaction here: the caller owns its connection and
//! wraps all publications (including owner and locator changes) atomically.
use crate::{
    DAMAGED_IMAGE, Request,
    sqlite::{
        Database, INVALID_ARGUMENT, Result,
        Value::{self, *},
    },
};

pub(super) fn changed_one(db: &Database) -> Result<()> {
    if db.changes() == 1 {
        Ok(())
    } else {
        Err(DAMAGED_IMAGE)
    }
}

pub(super) fn stage(db: &Database, args: &[Value], _: &Request) -> Result<()> {
    let [
        volume @ Text(_),
        operation @ Text(_),
        action @ Text(kind),
        detail @ ..,
    ] = args
    else {
        return Err(INVALID_ARGUMENT);
    };
    let approval;
    let (digest, size) = match (*kind, detail) {
        (
            "create",
            [
                number @ Integer(_),
                path @ Text(_),
                now @ Real(_),
                target @ Integer(_),
            ],
        ) => {
            db.run(
                c"INSERT INTO volumes(id,number,path,created,modified,target) VALUES(?,?,?,?,?,?)",
                &[*volume, *number, *path, *now, *now, *target],
            )?;
            (Null, Null)
        }
        ("seal" | "compact", [Null, Null]) => (Null, Null),
        ("append", [digest @ Text(_), size @ Integer(1..)]) => (*digest, *size),
        ("purge", ids) if !ids.is_empty() => {
            let digests = ids
                .iter()
                .map(|v| {
                    if let Text(id) = v {
                        Ok(*id)
                    } else {
                        Err(INVALID_ARGUMENT)
                    }
                })
                .collect::<Result<Vec<_>>>()?;
            approval = andthen_core::volume::deletion_digest(digests);
            (Text(&approval), Integer(ids.len() as i64))
        }
        _ => return Err(INVALID_ARGUMENT),
    };
    db.run(
        c"INSERT INTO operations VALUES(?,?,?,?,?)",
        &[*volume, *operation, *action, digest, size],
    )?;
    // No adapter mutation without a durable, newly inserted intent.
    changed_one(db)
}

// Locations.volume has a cascading foreign key from pending_deletion. Only
// remove locations after the host verified the exact approved set on disk.
pub(super) fn publish(db: &Database, args: &[Value], _: &Request) -> Result<()> {
    let [
        volume @ Text(_),
        old_version @ Integer(_),
        old_count @ Integer(previous),
        sealed @ Integer(0 | 1),
        version @ Integer(_),
        created @ Real(_),
        modified @ Real(_),
        count @ Integer(current),
        bytes @ Integer(_),
        reusable @ Integer(_),
        target @ Integer(_),
        checksum @ (Text(_) | Null),
        added @ (Text(_) | Null),
        removed @ ..,
    ] = args
    else {
        return Err(INVALID_ARGUMENT);
    };
    if !removed.iter().all(|item| matches!(item, Text(_)))
        || !removed.is_empty() && !matches!(added, Null)
    {
        return Err(INVALID_ARGUMENT);
    }
    let expected = *previous as i128 + i128::from(matches!(added, Text(_))) - removed.len() as i128;
    if expected < 0 || expected != *current as i128 {
        return Err(DAMAGED_IMAGE);
    }
    if let Text(_) = added {
        db.run(c"INSERT INTO locations VALUES(?,?)", &[*added, *volume])?;
    }
    for digest in removed {
        db.run(
            c"DELETE FROM locations WHERE volume=? AND digest=?",
            &[*volume, *digest],
        )?;
        changed_one(db)?;
    }
    db.run(c"UPDATE volumes SET sealed=?,version=?,created=?,modified=?,count=?,bytes=?,reusable=?,checksum=?
              WHERE id=? AND version=? AND count=? AND target=?",
        &[*sealed,*version,*created,*modified,*count,*bytes,*reusable,*checksum,*volume,*old_version,*old_count,*target])?;
    changed_one(db)?;
    db.run(c"DELETE FROM operations WHERE volume=?", &[*volume])
}

pub(super) fn rollback(db: &Database, args: &[Value], _: &Request) -> Result<()> {
    let [key @ Text(_), Text(action)] = args else {
        return Err(INVALID_ARGUMENT);
    };
    let params = &[*key];
    match *action {
        "create" => {
            // Physical absence and the absence of sidecar journals are checked
            // through the host filesystem immediately before this transaction.
            db.run(
                c"DELETE FROM operations WHERE volume=? AND action='create'
                AND digest IS NULL AND size IS NULL
                AND NOT EXISTS(SELECT 1 FROM locations WHERE volume=operations.volume)",
                params,
            )?;
            changed_one(db)?;
            db.run(
                c"DELETE FROM properties WHERE name='restore-source:'||?",
                params,
            )?;
            db.run(
                c"DELETE FROM volumes WHERE id=? AND sealed=0 AND version=1 AND checksum IS NULL
                    AND count=0 AND bytes=0 AND reusable=0",
                params,
            )?;
        }
        "seal" | "compact" | "purge" => {
            db.run(c"DELETE FROM operations WHERE volume=? AND action=?", args)?
        }
        _ => return Err(INVALID_ARGUMENT),
    }
    changed_one(db)
}

// The expensive owner scan runs once on an isolated snapshot/reader. JSON
// extraction is limited to image fields, never the event or thumbnail tables.
pub(super) const UNINDEXED: &str = "SELECT r.id AS owner, image.atom AS digest FROM records r,
    json_tree(json_extract(CAST(r.body AS TEXT),'$.imageID','$.originalID','$.attachments')) image
    WHERE r.kind<>'clipboard' AND image.type='text' AND NOT EXISTS (
        SELECT 1 FROM image_refs WHERE owner=r.id AND digest=image.atom)";

// Never probe a read-only restore source, a reserved volume or an unfinished
// transaction when selecting a writer. Copies are read newest first.
pub(super) fn directory(
    db: &Database,
    op: &str,
    params: &[Value],
    read: impl FnMut(&mut crate::Row) -> Result<()>,
) -> Result<()> {
    const COLUMNS: &str =
        "SELECT v.id,v.number,v.path,v.sealed,v.count,v.bytes,v.reusable,v.target,v.version,
        v.checksum,v.created,v.modified,(SELECT count(*) FROM pending_deletion WHERE volume=v.id),
        (SELECT value FROM properties WHERE name='restore-source:'||v.id) FROM volumes v";
    let filter = match (op, params) {
        ("volumes", []) => "ORDER BY v.number",
        ("volume", [Text(_)]) => "WHERE v.id=?",
        ("copies", [Text(_)]) => {
            "JOIN locations l ON v.id=l.volume WHERE l.digest=? ORDER BY v.number DESC"
        }
        ("writer", [Text(_), Text(_)]) => {
            "WHERE v.sealed=0
            AND NOT EXISTS(SELECT 1 FROM operations WHERE volume=v.id)
            AND NOT EXISTS(SELECT 1 FROM locations WHERE volume=v.id AND digest=?)
            AND NOT EXISTS(SELECT 1 FROM properties WHERE name='restore-source:'||v.id)
            AND v.id NOT IN (SELECT value FROM json_each(?)) ORDER BY v.number DESC"
        }
        _ => return Err(INVALID_ARGUMENT),
    };
    let sql =
        std::ffi::CString::new(format!("{COLUMNS} {filter}")).map_err(|_| INVALID_ARGUMENT)?;
    db.query(&sql, params, read)
}

pub(super) const RECOVERY: &std::ffi::CStr = c"SELECT volume,id,action,digest,
    action='purge' AND digest IS NULL AND size IS NULL FROM operations";

pub(super) const NEXT: &std::ffi::CStr = c"SELECT n,printf('Images-%04lld.sqlite',n) FROM
    (SELECT coalesce(max(number),0)+1 AS n FROM volumes WHERE number>=0) WHERE typeof(n)='integer' AND n>0";

pub(super) const PENDING: &std::ffi::CStr = c"SELECT digest FROM pending_deletion p WHERE volume=?
    AND NOT EXISTS(SELECT 1 FROM image_refs WHERE digest=p.digest)";

pub(super) fn purge_query() -> Result<std::ffi::CString> {
    std::ffi::CString::new(format!(
        "SELECT EXISTS(SELECT 1 FROM ({UNINDEXED}) missing WHERE EXISTS(
        SELECT 1 FROM pending_deletion p WHERE p.volume=? AND p.digest=missing.digest))"
    ))
    .map_err(|_| INVALID_ARGUMENT)
}

pub(super) const OFFLINE: &std::ffi::CStr = c"WITH offline(id) AS (SELECT value FROM json_each(?))
            SELECT count(DISTINCT l.digest) FROM locations l
            WHERE l.volume IN offline AND EXISTS(SELECT 1 FROM image_refs WHERE digest=l.digest)
            AND NOT EXISTS(SELECT 1 FROM locations WHERE digest=l.digest AND volume NOT IN offline)";

pub(super) const MISSING: &std::ffi::CStr =
    c"SELECT count(DISTINCT r.digest) FROM image_refs r WHERE NOT EXISTS(
            SELECT 1 FROM locations WHERE digest=r.digest)";
