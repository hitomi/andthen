//! A backup contains the work and its instance, never the local evidence
//! that permits continuing it. The evidence is bound to the actual file.
use super::*;
use crate::{
    live::Live,
    media::files::{io_code, stamp},
};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub(crate) fn initialize(db: &Database) -> Result<()> {
    let instance = key(Uuid::new_v4());
    db.run(c"DELETE FROM properties WHERE name='write-binding'", &[])?;
    db.run(c"INSERT OR REPLACE INTO properties VALUES('instance',?),('write-epoch','1'),('revoking','0')", &[Text(&instance)])
}

fn path(db: &Database) -> Result<PathBuf> {
    let mut name = None;
    db.query(c"PRAGMA database_list", &[], |r| {
        if r.bytes(1)? == b"main" {
            name = Some(PathBuf::from(string(r, 2)?))
        }
        Ok(())
    })?;
    name.ok_or(VOLUME_STALE)
}

fn binding(db: &Database, file: &Path) -> Result<(String, i64)> {
    let (volume, object) = stamp(file, true)?.ok_or(VOLUME_STALE)?.identity;
    let mut value = None;
    db.query(
        c"SELECT a.value, CAST(b.value AS INTEGER) FROM properties a,properties b
        WHERE a.name='instance' AND b.name='write-epoch'",
        &[],
        |r| {
            let instance = parse_uuid(r.bytes(0)?)?;
            let epoch = r.integer(1);
            if epoch <= 0 {
                return Err(VOLUME_STALE);
            }
            value = Some((format!("{instance} {volume} {object}"), epoch));
            Ok(())
        },
    )?;
    value.ok_or(VOLUME_STALE)
}

const RECORD: &str = ".andthen-write-authority";

fn proof(root: &Path, epoch: i64) -> PathBuf {
    if epoch == 1 {
        root.join(RECORD)
    } else {
        root.join(format!("{RECORD}-{epoch}"))
    }
}

fn verified_binding(db: &Database, file: &Path) -> Result<(String, i64)> {
    let (binding, epoch) = binding(db, file)?;
    if db.scalar(
        c"SELECT EXISTS(SELECT 1 FROM properties WHERE name='write-binding' AND value=?)",
        &[Text(&binding)],
    )? != 1
    {
        return Err(VOLUME_STALE);
    }
    Ok((binding, epoch))
}

/// Bind only new repositories and the private staging file of a restore.
pub(crate) fn provision(db: &Database, file: &Path, root: &Path) -> Result<()> {
    let (binding, epoch) = binding(db, file)?;
    db.run(
        c"INSERT INTO properties VALUES('write-binding',?)",
        &[Text(&binding)],
    )?;
    write_proof(root, &binding, epoch)
}

fn write_proof(root: &Path, binding: &str, epoch: i64) -> Result<()> {
    let bytes = format!("{binding} {epoch}");
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut out = options.open(proof(root, epoch)).map_err(io_code)?;
    out.write_all(bytes.as_bytes()).map_err(io_code)?;
    out.sync_all().map_err(io_code)
}

pub(crate) fn epoch(db: &Database) -> Result<i64> {
    let file = path(db)?;
    let (binding, epoch) = verified_binding(db, &file)?;
    let expected = format!("{binding} {epoch}");
    let record = proof(file.parent().ok_or(VOLUME_STALE)?, epoch);
    if db.scalar(
        c"SELECT EXISTS(SELECT 1 FROM properties WHERE name='revoking' AND value='0')",
        &[],
    )? == 0
        || stamp(&record, true)?.is_none()
        || fs::read(record).map_err(io_code)? != expected.as_bytes()
    {
        return Err(VOLUME_STALE);
    }
    Ok(epoch)
}

pub(crate) fn check(db: &Database, publication: &str) -> Result<()> {
    let current = epoch(db)?;
    if db.scalar(c"SELECT EXISTS(SELECT 1 FROM commits WHERE publication=? AND state='pending' AND epoch=? AND instance=(SELECT value FROM properties WHERE name='instance'))",&[Text(publication),Integer(current)])?!=1{
        return Err(VOLUME_STALE)
    }
    Ok(())
}

impl Live {
    pub fn revoke_writes(&self) -> Result<()> {
        self.write(|catalog| {
            self.check()?;
            let db = catalog.0;
            let previous = epoch(db)?;
            let next = previous.checked_add(1).ok_or(VOLUME_STALE)?;
            let file = path(db)?;
            let root = file.parent().ok_or(VOLUME_STALE)?;
            let (binding, _) = verified_binding(db, &file)?;
            // A crash or error after either marker leaves no usable proof.
            let marker = db.run(
                c"UPDATE properties SET value='1' WHERE name='revoking'",
                &[],
            );
            let removed = fs::remove_file(proof(root, previous)).map_err(io_code);
            marker?;
            removed?;
            db.run(
                c"UPDATE properties SET value=? WHERE name='write-epoch'",
                &[Integer(next)],
            )?;
            write_proof(root, &binding, next)?;
            db.run(
                c"UPDATE properties SET value='0' WHERE name='revoking'",
                &[],
            )
        })
    }

    pub fn reauthorize_publication(&self, id: Uuid) -> Result<()> {
        self.write(|catalog| {
            self.check()?;
            catalog.0.transaction(|| catalog.reauthorize(id, None))
        })
    }
}

impl Catalog<'_> {
    /// Only an explicit grant may replace a lost proof. A different file or
    /// instance cannot adopt the old work, even with a byte-for-byte copy.
    pub(crate) fn reauthorize(&self, id: Uuid, plan: Option<(&[u8], Option<Uuid>)>) -> Result<()> {
        if id.is_nil() {
            return Err(INVALID_ARGUMENT);
        }
        let db = self.0;
        let publication = key(id);
        let p = Text(&publication);
        if db.scalar(
            c"SELECT NOT EXISTS(SELECT 1 FROM commits WHERE publication=?)",
            &[p],
        )? == 1
        {
            // The result is still entirely in memory.
            return epoch(db).map(drop);
        }
        let mut eligible = false;
        db.query(c"SELECT purpose,fingerprint FROM commits WHERE publication=? AND state='pending'
              AND instance=(SELECT value FROM properties WHERE name='instance') AND length(fingerprint)=32",
              &[p],|row|{
            let purpose=string(row,0)?;
            let fingerprint=row.bytes(1)?;
            if let Some((hash,_))=plan && (purpose!="publication"||hash!=fingerprint){return Err(VOLUME_STALE)}
            eligible=match purpose.as_str(){
                "turn"=>db.scalar(c"SELECT EXISTS(SELECT 1 FROM chat_turns WHERE final_key=? AND finished IS NULL AND digest=?)",&[p,Blob(fingerprint)])?==1,
                "image"=>{
                    use sha2::{Digest,Sha256};
                    let mut matches=false;
                    db.query(c"SELECT intent FROM pending_writes w JOIN image_permits p ON w.id=p.item WHERE publication=?",&[p],|r|{
                        matches=Sha256::digest(r.bytes(0)?).as_slice()==fingerprint;
                        Ok(())
                    })?;
                    matches
                }
                "history"|"publication"|"acquisition"=>{
                    if db.scalar(c"SELECT EXISTS(SELECT 1 FROM publish_jobs WHERE publication=?)",&[p])?==1 {
                        if self.source_generation(&publication)? != plan.and_then(|(_,owner)|owner){return Err(VOLUME_STALE)}
                        self.verify_manifest(&publication)?;
                        true
                    }else{plan.is_some()}
                }
                _=>false,
            };
            Ok(())
        })?;
        if !eligible {
            return Err(VOLUME_STALE);
        }
        let now = match epoch(db) {
            Ok(current) => current,
            Err(_) => {
                // Never overwrite an unverifiable file. Publish a new proof
                // under a fresh epoch. All other grants remain at the old one.
                let file = path(db)?;
                let root = file.parent().ok_or(VOLUME_STALE)?;
                let (binding, mut next) = verified_binding(db, &file)?;
                loop {
                    next = next.checked_add(1).ok_or(VOLUME_STALE)?;
                    match fs::symlink_metadata(proof(root, next)) {
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                        Err(e) => return Err(io_code(e)),
                        Ok(_) => continue,
                    }
                }
                write_proof(root, &binding, next)?;
                db.run(
                    c"UPDATE properties SET value=? WHERE name='write-epoch'",
                    &[Integer(next)],
                )?;
                db.run(
                    c"UPDATE properties SET value='0' WHERE name='revoking'",
                    &[],
                )?;
                epoch(db)?
            }
        };
        db.run(
            c"UPDATE commits SET epoch=? WHERE publication=? AND state='pending'",
            &[Integer(now), p],
        )?;
        if db.changes() != 1 {
            return Err(VOLUME_STALE);
        }
        Ok(())
    }
}
