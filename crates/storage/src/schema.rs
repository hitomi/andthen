//! Install the workspace schema and its derived search caches atomically.
use crate::{
    Request, catalog,
    sqlite::{
        Database, INVALID_ARGUMENT, Result,
        Value::{self, *},
    },
};
use andthen_core::{search::document, storage::INDEXED_BYTES};
use std::ffi::CStr;

const SEARCHABLE: &CStr = c"CREATE TABLE IF NOT EXISTS searchable(
    id INTEGER PRIMARY KEY REFERENCES records(rowid) ON DELETE CASCADE,
    fields BLOB NOT NULL, long_document INTEGER NOT NULL)";
const LONG_DOCUMENTS: &CStr =
    c"CREATE INDEX IF NOT EXISTS large_documents ON searchable(id) WHERE long_document=1";

// A different product generation must never mount a prototype library writable.
pub(crate) const FORMAT: &str = "AndThen-Content-6";
const SCHEMA: &[&CStr] = &[
    c"CREATE TABLE properties(name TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID",
    c"CREATE TABLE pending_writes(id TEXT PRIMARY KEY, intent BLOB NOT NULL) WITHOUT ROWID",
    c"CREATE TABLE pending_layers(
        item TEXT REFERENCES pending_writes(id) ON DELETE CASCADE,
        digest TEXT, bytes BLOB NOT NULL, PRIMARY KEY(item,digest)
    ) WITHOUT ROWID",
    c"CREATE TABLE records(
        rowid INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT UNIQUE NOT NULL, kind TEXT NOT NULL,
        created REAL NOT NULL, fingerprint TEXT UNIQUE, body BLOB NOT NULL
    )",
    c"CREATE INDEX chronological ON records(kind,created DESC,rowid DESC)",
    c"CREATE INDEX newest ON records(created DESC,rowid DESC) WHERE kind<>'member'",
    c"CREATE TABLE ranking(
        item TEXT PRIMARY KEY REFERENCES records(id) ON DELETE CASCADE,
        used REAL NOT NULL, pinned REAL,
        change INTEGER NOT NULL DEFAULT 0 CHECK(typeof(change)='integer')
    ) WITHOUT ROWID",
    c"CREATE INDEX recently_used ON ranking(pinned DESC,used DESC)",
    c"CREATE INDEX quick_order ON ranking(used DESC)",
    c"CREATE INDEX history_order ON ranking(ifnull(pinned,-1e300) DESC,used DESC)",
    SEARCHABLE,
    LONG_DOCUMENTS,
    c"CREATE TABLE attachments(
        item TEXT REFERENCES records(id) ON DELETE CASCADE,
        slot INTEGER, bytes BLOB NOT NULL, PRIMARY KEY(item,slot)
    ) WITHOUT ROWID",
    c"CREATE TABLE formats(hash TEXT PRIMARY KEY, bytes BLOB NOT NULL) WITHOUT ROWID",
    c"CREATE TABLE events(
        serial INTEGER PRIMARY KEY, id TEXT UNIQUE NOT NULL,
        item TEXT REFERENCES records(id) ON DELETE CASCADE, stamp REAL NOT NULL,
        body BLOB NOT NULL, format_hash TEXT REFERENCES formats(hash)
    )",
    c"CREATE INDEX event_order ON events(item,stamp DESC,serial DESC)",
    c"CREATE INDEX format_refs ON events(format_hash) WHERE format_hash IS NOT NULL",
    // Content versions do not cover metadata or usage. A review binds the
    // incarnation (rowid) and every change, even a toggle that was undone.
    c"CREATE TRIGGER record_edit AFTER UPDATE OF body,fingerprint ON records
        BEGIN UPDATE ranking SET change=change+1 WHERE item=NEW.id; END",
    c"CREATE TRIGGER rank_edit AFTER UPDATE OF used,pinned ON ranking
        BEGIN UPDATE ranking SET change=change+1 WHERE item=NEW.item; END",
    c"CREATE TRIGGER event_added AFTER INSERT ON events
        BEGIN UPDATE ranking SET change=change+1 WHERE item=NEW.item; END",
    c"CREATE TRIGGER event_changed AFTER UPDATE ON events
        BEGIN UPDATE ranking SET change=change+1 WHERE item IN (OLD.item,NEW.item); END",
    c"CREATE TRIGGER event_removed AFTER DELETE ON events
        BEGIN UPDATE ranking SET change=change+1 WHERE item=OLD.item; END",
    c"CREATE TRIGGER attachment_write AFTER INSERT ON attachments
        BEGIN UPDATE ranking SET change=change+1 WHERE item=NEW.item; END",
    c"CREATE TRIGGER attachment_remove AFTER DELETE ON attachments
        BEGIN UPDATE ranking SET change=change+1 WHERE item=OLD.item; END",
    c"CREATE TABLE preferences(
        namespace TEXT, key TEXT, value BLOB NOT NULL, PRIMARY KEY(namespace,key)
    ) WITHOUT ROWID",
    c"CREATE TABLE image_refs(
        owner TEXT, digest TEXT, PRIMARY KEY(owner,digest)
    ) WITHOUT ROWID",
    c"CREATE INDEX by_image ON image_refs(digest)",
    c"CREATE TABLE volumes(
        id TEXT PRIMARY KEY, number INTEGER UNIQUE NOT NULL, path TEXT UNIQUE NOT NULL,
        sealed INTEGER NOT NULL DEFAULT 0, version INTEGER NOT NULL DEFAULT 1,
        created REAL NOT NULL, modified REAL NOT NULL, count INTEGER NOT NULL DEFAULT 0,
        bytes INTEGER NOT NULL DEFAULT 0, reusable INTEGER NOT NULL DEFAULT 0,
        target INTEGER NOT NULL, checksum TEXT
    )",
    c"CREATE TABLE locations(
        digest TEXT, volume TEXT REFERENCES volumes(id), PRIMARY KEY(digest,volume)
    ) WITHOUT ROWID",
    c"CREATE INDEX volume_inventory ON locations(volume)",
    c"CREATE TABLE pending_deletion(
        digest TEXT, volume TEXT, PRIMARY KEY(digest,volume),
        FOREIGN KEY(digest,volume) REFERENCES locations(digest,volume) ON DELETE CASCADE
    ) WITHOUT ROWID",
    c"CREATE TABLE operations(
        volume TEXT PRIMARY KEY REFERENCES volumes(id), id TEXT NOT NULL,
        action TEXT NOT NULL, digest TEXT, size INTEGER
    ) WITHOUT ROWID",
];

// A new catalog starts at the configured capacity. Only an explicit
// change writes volumeBytes, and only newly created volumes consume it.
pub(super) fn open(db: &Database, create: bool, fallback: i64) -> Result<(i64, bool)> {
    if create {
        for statement in SCHEMA.iter().chain(crate::content::schema::TABLES) {
            db.run(statement, &[])?;
        }
        crate::content::authority::initialize(db)?;
        db.run(
            c"INSERT INTO properties VALUES('format',?)",
            &[Text(FORMAT)],
        )?;
    }
    db.run(
        c"CREATE INDEX IF NOT EXISTS pending_by_volume ON pending_deletion(volume)",
        &[],
    )?;
    let mut target = fallback.max(1);
    let mut invalid = false;
    db.query(
        c"SELECT value FROM properties WHERE name='volumeBytes'",
        &[],
        |row| {
            let bytes = std::str::from_utf8(row.bytes(0)?)
                .ok()
                .and_then(|s| s.parse::<i64>().ok());
            match bytes {
                Some(n) if n > 0 => target = n,
                _ => invalid = true,
            }
            Ok(())
        },
    )?;
    Ok((target, invalid))
}

pub(super) fn set_capacity(db: &Database, bytes: i64) -> Result<()> {
    if bytes <= 0 {
        return Err(INVALID_ARGUMENT);
    }
    let value = bytes.to_string();
    db.transaction(|| {
        db.run(
            c"INSERT INTO properties VALUES('volumeBytes',?)
            ON CONFLICT(name) DO UPDATE SET value=excluded.value WHERE value<>excluded.value",
            &[Text(&value)],
        )?;
        // A trigger can silently ignore or rewrite the operation. Returning
        // success must authorize the caller to publish exactly this target.
        if db.scalar(
            c"SELECT EXISTS(SELECT 1 FROM properties WHERE name='volumeBytes' AND value=?)",
            &[Text(&value)],
        )? != 1
        {
            return Err(crate::VOLUME_STALE);
        }
        Ok(())
    })
}

#[cfg(test)]
pub(super) fn install(db: &Database, args: &[Value], request: &Request) -> Result<()> {
    match args {
        [Text("capacity"), Integer(bytes)] => set_capacity(db, *bytes),
        [Text("open"), Integer(create @ 0..=1), Integer(fallback)] => {
            let (target, invalid) = open(db, *create != 0, *fallback)?;
            db.query(
                c"SELECT ?,?",
                &[Integer(target), Integer(invalid.into())],
                |row| request.read(row),
            )
        }
        _ => Err(INVALID_ARGUMENT),
    }
}

pub(super) fn index(db: &Database, args: &[Value], request: &Request) -> Result<()> {
    match args {
        [Text("install"), version @ Text(_)] => {
            // Avoid a record traversal on healthy catalogs. Missing tables
            // require a complete adapter rebuild, not just an FTS refresh.
            let rebuild = db.scalar(c"SELECT EXISTS(SELECT 1 FROM properties WHERE name='search' AND value=?)",
                &[*version])? == 0 ||
                db.scalar(c"SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN ('search_fts','searchable')",&[])? != 2 ||
                db.scalar(c"SELECT NOT EXISTS(SELECT 1 FROM searchable) AND EXISTS(SELECT 1 FROM records)", &[])? != 0;
            if !rebuild {
                return db.run(LONG_DOCUMENTS, &[]);
            }
            db.query(c"SELECT 1", &[], |row| request.read(row))
        }
        [Text("reset")] => {
            db.run(SEARCHABLE, &[])?;
            db.run(LONG_DOCUMENTS, &[])?;
            db.run(c"DELETE FROM searchable", &[])
        }
        [Text("rebuild"), version @ Text(_)] => {
            db.run(c"DROP TABLE IF EXISTS search_fts", &[])?;
            db.run(
                c"CREATE VIRTUAL TABLE search_fts USING fts5(
                terms, content='', detail=none, tokenize='ascii', columnsize=0)",
                &[],
            )?;
            db.query(
                c"SELECT id,fields FROM searchable WHERE id>0 AND length(fields)<=? ORDER BY id",
                &[Integer(INDEXED_BYTES as i64)],
                |row| {
                    let id = row.integer(0);
                    let terms = document(row.bytes(1)?);
                    db.run(
                        c"INSERT INTO search_fts(rowid,terms) VALUES(?,?)",
                        &[Integer(id), Text(&terms)],
                    )
                },
            )?;
            db.run(
                c"INSERT OR REPLACE INTO properties VALUES('search',?)",
                &[*version],
            )
        }
        _ => Err(INVALID_ARGUMENT),
    }
}

// A recovery batch owns both its preference blobs and every referenced image.
// Deleting a key releases its references even if the same batch inserts others.
pub(super) fn preferences(db: &Database, args: &[Value], request: &Request) -> Result<()> {
    match args {
        [Text("read"), namespace @ Text(_), key @ Text(_)] => db.query(
            c"SELECT value FROM preferences WHERE namespace=? AND key=?",
            &[*namespace, *key],
            |row| request.read(row),
        ),
        [Text("read"), namespace @ Text(_)] => db.query(
            c"SELECT key,value FROM preferences WHERE namespace=?",
            &[*namespace],
            |row| request.read(row),
        ),
        [Text("write"), Integer(count), values @ ..] => {
            let offset = usize::try_from(*count)
                .ok()
                .and_then(|n| n.checked_mul(3))
                .ok_or(INVALID_ARGUMENT)?;
            let (changes, images) = values.split_at_checked(offset).ok_or(INVALID_ARGUMENT)?;
            db.transaction(|| {
                for change in changes.as_chunks::<3>().0 {
                    let [Text(namespace), Text(key), data @ (Blob(_) | Null)] = change else { return Err(INVALID_ARGUMENT); };
                    let owner = format!("kv:{}:{namespace}:{key}",namespace.len());
                    let mut refs = vec![Text(&owner)];
                    match data {
                        Blob(_) => {
                            db.run(c"INSERT INTO preferences VALUES(?,?,?)
                            ON CONFLICT(namespace,key) DO UPDATE SET value=excluded.value WHERE value<>excluded.value", change)?;
                            refs.extend_from_slice(images);
                        }
                        _ => db.run(c"DELETE FROM preferences WHERE namespace=? AND key=?",&change[..2])?,
                    }
                    catalog::references(db,&refs,request)?;
                }
                Ok(())
            })
        }
        _ => Err(INVALID_ARGUMENT),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::{Connection, File, Mode};

    #[test]
    fn capacity_is_catalog_local_and_a_silent_rewrite_rolls_back() {
        let path = std::env::temp_dir().join(format!("AndThen-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        let file = path.join("AndThen.sqlite");
        {
            let db = Connection::open(&file, File::Catalog, Mode::Create).unwrap();
            assert_eq!(open(&db.0, true, 0), Ok((1, false)));
            db.0.run(c"INSERT INTO properties VALUES('volumeBytes','123x')", &[])
                .unwrap();
            assert_eq!(open(&db.0, false, 1024), Ok((1024, true)));
            assert_eq!(set_capacity(&db.0, -1), Err(INVALID_ARGUMENT));
            assert_eq!(set_capacity(&db.0, 0), Err(INVALID_ARGUMENT));
            assert_eq!(open(&db.0, false, 1024), Ok((1024, true)));
            set_capacity(&db.0, 2048).unwrap();
            db.0.run(
                c"CREATE TEMP TRIGGER change_capacity AFTER UPDATE ON properties
                WHEN NEW.name='volumeBytes' AND NEW.value='4096'
                BEGIN UPDATE properties SET value='0' WHERE name='volumeBytes'; END",
                &[],
            )
            .unwrap();
            assert_eq!(set_capacity(&db.0, 4096), Err(crate::VOLUME_STALE));
            assert_eq!(open(&db.0, false, 1024), Ok((2048, false)));
        }
        let db = Connection::open(&file, File::Catalog, Mode::Write).unwrap();
        assert_eq!(open(&db.0, false, 512), Ok((2048, false)));
        drop(db);
        std::fs::remove_dir_all(path).unwrap();
    }
}
