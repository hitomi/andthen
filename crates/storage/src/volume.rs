//! SQLite volume v1. Every mutation checks the manifest inside the same
//! transaction. The host supplies file handles, timestamps and identifiers.
use crate::{
    DAMAGED_IMAGE, Request, VOLUME_CLOSED, VOLUME_MISMATCH, VOLUME_STALE, database,
    lifecycle::changed_one,
    sqlite::{
        Database, INVALID_ARGUMENT, Result,
        Value::{self, *},
    },
};
use andthen_core::volume::{CHUNK_SIZE, ImageVerifier, media_type};

fn manifest_state(db: &Database, expected: &str, version: Option<i64>) -> Result<bool> {
    let mut sealed = None;
    db.query(
        c"SELECT id,revision,sealed,target FROM manifest WHERE singleton=1",
        &[],
        |row| {
            let current = row.integer(1);
            let flag = row.integer(2);
            if current <= 0 || !(0..=1).contains(&flag) || row.integer(3) <= 0 {
                return Err(DAMAGED_IMAGE);
            }
            if !row.bytes(0)?.eq_ignore_ascii_case(expected.as_bytes()) {
                return Err(if version.is_some() {
                    VOLUME_STALE
                } else {
                    VOLUME_MISMATCH
                });
            }
            if version.is_some_and(|v| v != current) {
                return Err(VOLUME_STALE);
            }
            sealed = Some(flag != 0);
            Ok(())
        },
    )?;
    sealed.ok_or(DAMAGED_IMAGE)
}

pub(super) fn append(db: &Database, args: &[Value], _: &Request) -> Result<()> {
    let [
        Text(volume),
        id @ Text(_),
        operation @ Text(_),
        Blob(bytes),
        modified @ Real(_),
    ] = args
    else {
        return Err(INVALID_ARGUMENT);
    };
    let format = media_type(bytes).to_str().map_err(|_| INVALID_ARGUMENT)?;
    db.transaction(|| {
        if manifest_state(db, volume, None)? {
            return Err(VOLUME_CLOSED);
        }
        db.run(
            c"INSERT INTO images VALUES(?,?,?,?)",
            &[*id, *operation, Integer(bytes.len() as i64), Text(format)],
        )?;
        changed_one(db)?;
        for (i, chunk) in bytes.chunks(CHUNK_SIZE).enumerate() {
            db.run(
                c"INSERT INTO chunks VALUES(?,?,?)",
                &[*id, Integer(i as i64), Blob(chunk)],
            )?;
            changed_one(db)?;
        }
        db.run(
            c"UPDATE manifest SET modified=? WHERE singleton=1",
            &[*modified],
        )?;
        changed_one(db)
    })
}

pub(super) fn stream(
    db: &Database,
    id: &str,
    expected: i64,
    mut consumer: impl FnMut(&mut crate::Row) -> Result<()>,
) -> Result<()> {
    let mut verifier = ImageVerifier::new(expected);
    db.query(
        c"SELECT part,bytes FROM chunks WHERE digest=? ORDER BY part",
        &[Text(id)],
        |row| {
            let part = row.integer(0);
            if !verifier.push(part, row.bytes(1)?) {
                return Err(DAMAGED_IMAGE);
            }
            consumer(row)
        },
    )?;
    if !verifier.matches(id.as_bytes()) {
        return Err(DAMAGED_IMAGE);
    }
    Ok(())
}

pub(super) fn maintain(db: &Database, args: &[Value], _: &Request) -> Result<()> {
    let [
        Text(volume),
        Integer(version),
        Integer(compact @ 0..=1),
        ids @ ..,
    ] = args
    else {
        return Err(INVALID_ARGUMENT);
    };
    if !ids.iter().all(|v| matches!(v, Text(_))) {
        return Err(INVALID_ARGUMENT);
    }
    // SQLite promotes an overflowing INTEGER to REAL. Never begin deleting
    // bytes unless the resulting revision is representable by both catalogs.
    let next = version.checked_add(1).ok_or(VOLUME_STALE)?;
    db.transaction(|| {
        manifest_state(db, volume, Some(*version))?;
        for id in ids {
            db.run(c"DELETE FROM images WHERE digest=?", &[*id])?;
            changed_one(db)?;
        }
        if *compact != 0 {
            db.run(c"PRAGMA incremental_vacuum", &[])?;
        }
        db.run(
            c"UPDATE manifest SET revision=? WHERE singleton=1 AND revision=?",
            &[Integer(next), Integer(*version)],
        )?;
        changed_one(db)
    })
}

pub(super) fn manifest(db: &Database, args: &[Value], request: &Request) -> Result<()> {
    match args {
        [Text("create"), id @ Text(_), target @ Integer(_), now @ Real(_)] => db.transaction(|| {
            db.run(
                c"CREATE TABLE manifest (
                singleton INTEGER PRIMARY KEY CHECK(singleton = 1), id TEXT NOT NULL,
                revision INTEGER NOT NULL, sealed INTEGER NOT NULL, target INTEGER NOT NULL,
                created REAL NOT NULL, modified REAL NOT NULL)",
                &[],
            )?;
            db.run(
                c"INSERT INTO manifest VALUES(1,?,1,0,?,?,?)",
                &[*id, *target, *now, *now],
            )?;
            db.run(
                c"CREATE TABLE images (
                digest TEXT PRIMARY KEY, operation TEXT UNIQUE NOT NULL,
                size INTEGER NOT NULL, format TEXT NOT NULL) WITHOUT ROWID",
                &[],
            )?;
            db.run(c"CREATE TABLE chunks (
                digest TEXT REFERENCES images(digest) ON DELETE CASCADE,
                part INTEGER NOT NULL, bytes BLOB NOT NULL, PRIMARY KEY(digest, part)) WITHOUT ROWID",&[])
        }),
        [Text("header")] => header(db, |row| request.read(row)),
        [Text("seal"), Text(volume), Integer(revision)] => db.transaction(|| {
            if manifest_state(db,volume,Some(*revision))? { return Ok(()); }
            let next = revision.checked_add(1).ok_or(VOLUME_STALE)?;
            db.run(c"UPDATE manifest SET sealed=1,revision=? WHERE singleton=1 AND revision=? AND sealed=0",
                &[Integer(next), Integer(*revision)])?;
            changed_one(db)
        }),
        [Text("inventory")] => db.query(c"SELECT operation,digest,size FROM images", &[], |row| request.read(row)),
        [Text("verify"), Text(volume)] => {
            manifest_state(db,volume,None)?;
            database::integrity(db)?;
            // Keep only one receipt and its active chunk live, including for very large volumes.
            db.query(c"SELECT operation,digest,size FROM images", &[], |row| {
                if !andthen_core::storage::valid_uuid(row.bytes(0)?) { return Err(DAMAGED_IMAGE); }
                let size = row.integer(2);
                let id = std::str::from_utf8(row.bytes(1)?).map_err(|_| DAMAGED_IMAGE)?;
                stream(db,id,size,|_| Ok(()))
            })
        }
        _ => Err(INVALID_ARGUMENT),
    }
}

pub(super) fn header(
    db: &Database,
    mut read: impl FnMut(&mut crate::Row) -> Result<()>,
) -> Result<()> {
    db.query(
            c"SELECT id,revision,sealed,target,created,modified,(SELECT count(*) FROM images),
            (SELECT page_size FROM pragma_page_size)*(SELECT page_count FROM pragma_page_count),
            (SELECT page_size FROM pragma_page_size)*(SELECT freelist_count FROM pragma_freelist_count)
            FROM manifest WHERE singleton=1", &[], |row| {
                if row.integer(1)<=0 || !(0..=1).contains(&row.integer(2)) || row.integer(3)<=0 {
                    return Err(DAMAGED_IMAGE);
                }
                read(row)
            })
}
