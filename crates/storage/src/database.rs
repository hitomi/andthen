//! Apply one journal, identity and format policy to all system connections.
use crate::{
    DAMAGED_IMAGE, INCOMPATIBLE, JOURNAL, READ_ONLY, SNAPSHOT,
    connection::{File, Mode},
    sqlite::{Database, Result},
};

pub(super) fn integrity(db: &Database) -> Result<()> {
    let mut checked = false;
    db.query(c"PRAGMA quick_check", &[], |row| {
        if checked || row.bytes(0)? != b"ok" {
            return Err(DAMAGED_IMAGE);
        }
        checked = true;
        Ok(())
    })?;
    if !checked
        || db.scalar(
            c"SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
            &[],
        )? != 0
    {
        return Err(DAMAGED_IMAGE);
    }
    Ok(())
}

pub(super) fn configure(db: &Database, kind: File, mode: Mode) -> Result<()> {
    let catalog = kind == File::Catalog;
    db.run(c"PRAGMA trusted_schema=OFF", &[])?;
    if catalog && mode == Mode::PrepareSnapshot {
        // These writers only open a private staging copy. Keep its WAL
        // index in memory before any schema reads. Otherwise switching back
        // to DELETE can leave a -shm, even when a changed stage is rejected.
        db.run(c"PRAGMA locking_mode=EXCLUSIVE", &[])?;
    }
    // Never change a journal mode before the format and backup guards pass.
    validate(db, kind, mode)?;
    if mode == Mode::Read {
        return Ok(());
    }
    if db.read_only() {
        return Err(READ_ONLY);
    }
    for pragma in [
        c"PRAGMA foreign_keys=ON",
        c"PRAGMA synchronous=FULL",
        c"PRAGMA secure_delete=ON",
    ] {
        db.run(pragma, &[])?;
    }
    if mode == Mode::Create {
        db.run(c"PRAGMA auto_vacuum=INCREMENTAL", &[])?;
        db.run(
            if catalog {
                c"PRAGMA application_id=0x4154434C"
            } else {
                c"PRAGMA application_id=0x41544356"
            },
            &[],
        )?;
        db.run(c"PRAGMA user_version=2", &[])?;
    }
    if catalog {
        return db.run(c"PRAGMA journal_mode=WAL", &[]);
    }
    let mut portable = false;
    db.query(c"PRAGMA journal_mode=DELETE", &[], |row| {
        portable = row.bytes(0)? == b"delete";
        Ok(())
    })?;
    if portable { Ok(()) } else { Err(JOURNAL) }
}

pub(super) fn validate(db: &Database, kind: File, mode: Mode) -> Result<()> {
    let catalog = kind == File::Catalog;
    if mode != Mode::Create {
        if db.scalar(c"PRAGMA application_id", &[])? != kind as i64
            || db.scalar(c"PRAGMA user_version", &[])? != 2
            || (catalog
                && db.scalar(
                    c"SELECT EXISTS(SELECT 1 FROM properties WHERE name='format' AND value=?)",
                    &[crate::sqlite::Value::Text(crate::schema::FORMAT)],
                )? == 0)
        {
            return Err(INCOMPATIBLE);
        }
        if catalog
            && mode == Mode::Write
            && db.scalar(
                c"SELECT EXISTS(SELECT 1 FROM properties WHERE name='snapshot-kind')",
                &[],
            )? != 0
        {
            return Err(SNAPSHOT);
        }
    }
    Ok(())
}
