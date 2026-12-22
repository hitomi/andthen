//! A catalog digest may have several physical copies. Stream each candidate
//! straight into the consumer's temporary buffer, never a second full buffer.
//! The first part of a retry starts a new image. Only Verified commits it.
use super::*;
use andthen_core::volume::version_matches;

const SQLITE_NOMEM: i32 = 7;

#[derive(Debug, PartialEq)]
pub(super) enum Lookup {
    Missing,
    Verified,
    Unusable { code: i32, number: i64 },
}

impl Entry {
    fn stream(
        &self,
        db: &Database,
        digest: &str,
        reserved: bool,
        consume: impl FnMut(&mut Row) -> Result<()>,
    ) -> Result<()> {
        // Hold one SQLite read snapshot across the header, receipt and last
        // chunk. Individual reads need neither a count(*) nor a volume hash.
        let mut consumer = Some(consume);
        db.query(
            c"SELECT id,revision,sealed,target,(SELECT size FROM images WHERE digest=?)
            FROM manifest WHERE singleton=1",
            &[Text(digest)],
            |row| {
                let version = row.integer(1);
                let sealed = row.integer(2);
                let target = row.integer(3);
                if version <= 0 || !(0..=1).contains(&sealed) || target <= 0 {
                    return Err(DAMAGED_IMAGE);
                }
                if !row.bytes(0)?.eq_ignore_ascii_case(self.id.as_bytes()) {
                    return Err(VOLUME_MISMATCH);
                }
                if target != self.capacity.target
                    || !version_matches(version, sealed != 0, self.version, self.sealed, reserved)
                {
                    return Err(VOLUME_STALE);
                }
                // The catalog advertised this location. An absent receipt in
                // an online file is damage, not a temporarily unplugged volume.
                let size = row.integer(4);
                if size <= 0 {
                    return Err(DAMAGED_IMAGE);
                }
                volume::stream(db, digest, size, consumer.take().ok_or(DAMAGED_IMAGE)?)
            },
        )?;
        if consumer.is_some() {
            return Err(DAMAGED_IMAGE);
        }
        Ok(())
    }
}

pub(super) fn find(
    catalog: &Database,
    digest: &str,
    reserved: &[&str],
    mut consume: impl FnMut(&mut Row) -> Result<()>,
) -> Result<Lookup> {
    let mut result = Lookup::Missing;
    lifecycle::directory(catalog, "copies", &[Text(digest)], |row| {
        if result == Lookup::Verified {
            return Ok(());
        }
        let number = row.integer(1);
        let mut read = || {
            let entry = Entry::read(row)?;
            // An explicitly attached legacy volume may be outside the
            // library even when unsealed. It remains read-only here.
            if !matches!(entry.source.as_str(), "" | "readonly") {
                return Ok(false);
            }
            let Some(db) = files::open(&entry.path, Mode::Read, false)? else {
                return Ok(false);
            };
            let pending_seal = reserved.iter().any(|id| entry.id.eq_ignore_ascii_case(id));
            entry.stream(&db.0, digest, pending_seal, &mut consume)?;
            Ok(true)
        };
        match read() {
            Ok(true) => result = Lookup::Verified,
            Ok(false) => {}
            // A consumer cancellation / allocation failure is independent
            // of the chosen file and must not invoke the consumer again.
            Err(code @ (crate::CANCELLED | SQLITE_NOMEM)) => return Err(code),
            Err(code) => result = Lookup::Unusable { code, number },
        }
        Ok(())
    })?;
    Ok(result)
}

impl Connection {
    /// Returns None only for missing/offline originals. A corrupt copy does
    /// not hide a verified older copy, nor is it ever replaced in place.
    pub fn image(&self, root: &Path, digest: &str) -> Result<Option<Vec<u8>>> {
        files::root(&self.0, root)?;
        read_verified(&self.0, digest, &[])
    }

    pub(crate) fn original_available(&self, root: &Path, digest: &str) -> Result<bool> {
        files::root(&self.0, root)?;
        Ok(matches!(
            find(&self.0, digest, &[], |_| Ok(()))?,
            Lookup::Verified
        ))
    }
}

fn read_verified(db: &Database, digest: &str, reserved: &[&str]) -> Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    match find(db, digest, reserved, |row| {
        if row.integer(0) == 0 {
            bytes.clear();
        }
        let part = row.bytes(1)?;
        bytes.try_reserve(part.len()).map_err(|_| SQLITE_NOMEM)?;
        bytes.extend_from_slice(part);
        Ok(())
    })? {
        Lookup::Verified => Ok(Some(bytes)),
        Lookup::Missing => Ok(None),
        Lookup::Unusable { code, .. } => Err(code),
    }
}

impl crate::documents::Catalog<'_> {
    /// Read a verified original through the same directory and version checks
    /// while the workspace is holding the record and its volume reservations.
    pub fn original_for_paste(
        &self,
        root: &Path,
        digest: &str,
        reserved: &[[u8; 16]],
    ) -> Result<Option<Vec<u8>>> {
        files::root(self.0, root)?;
        let ids = reserved
            .iter()
            .map(|id| uuid::Uuid::from_bytes(*id).to_string())
            .collect::<Vec<_>>();
        let refs = ids.iter().map(String::as_str).collect::<Vec<_>>();
        read_verified(self.0, digest, &refs)
    }
}
