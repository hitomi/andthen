//! A catalog digest may have several physical copies. Stream each candidate
//! straight into the consumer's temporary buffer, never a second full buffer.
//! The first part of a retry starts a new image. Only Verified commits it.
use super::*;
use andthen_core::{content::Availability, volume::version_matches};

const SQLITE_NOMEM: i32 = 7;

#[derive(Debug, PartialEq)]
pub(super) enum Lookup {
    Missing,
    Verified,
    Unusable { code: i32, number: i64 },
}

impl Entry {
    fn with_receipt(
        &self,
        db: &Database,
        digest: &str,
        reserved: bool,
        check: impl FnOnce(i64) -> Result<()>,
    ) -> Result<()> {
        // Hold one SQLite read snapshot across the header, receipt and last
        // chunk. Individual reads need neither a count(*) nor a volume hash.
        let mut check = Some(check);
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
                check.take().ok_or(DAMAGED_IMAGE)?(size)
            },
        )?;
        if check.is_some() {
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
    Ok(check_copies(catalog, digest, reserved, |db, size| {
        volume::stream(db, digest, size, &mut consume)
    })?
    .unwrap_or(Lookup::Missing))
}

// None means the catalog has no location. A location whose file is
// temporarily offline can become available again without republishing.
fn check_copies(
    catalog: &Database,
    digest: &str,
    reserved: &[&str],
    mut check: impl FnMut(&Database, i64) -> Result<()>,
) -> Result<Option<Lookup>> {
    let mut result = None;
    lifecycle::directory(catalog, "copies", &[Text(digest)], |row| {
        let result = result.get_or_insert(Lookup::Missing);
        if *result == Lookup::Verified {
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
            entry.with_receipt(&db.0, digest, pending_seal, |size| check(&db.0, size))?;
            Ok(true)
        };
        match read() {
            Ok(true) => *result = Lookup::Verified,
            Ok(false) => {}
            // A consumer cancellation / allocation failure is independent
            // of the chosen file and must not invoke the consumer again.
            Err(code @ (crate::CANCELLED | SQLITE_NOMEM)) => return Err(code),
            Err(code) => *result = Lookup::Unusable { code, number },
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

    pub(crate) fn image_status(&self, root: &Path, digest: &str) -> Result<Availability> {
        files::root(&self.0, root)?;
        Ok(match check_copies(&self.0, digest, &[], |_, _| Ok(()))? {
            None => Availability::Missing,
            Some(Lookup::Missing) => Availability::Offline,
            Some(Lookup::Verified) => Availability::Ready,
            Some(Lookup::Unusable {
                code: VOLUME_MISMATCH | VOLUME_STALE,
                ..
            }) => Availability::Replaced,
            Some(Lookup::Unusable { .. }) => Availability::Unreadable,
        })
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
    /// One candidate at a time, in the same read snapshot as the catalog.
    /// The first block resets any abandoned candidate. Bytes may be consumed
    /// only after the final digest check has returned success.
    pub fn stream_original(
        &self,
        root: &Path,
        digest: &str,
        reserved: &[[u8; 16]],
        mut accept: impl FnMut(bool, &[u8]) -> bool,
    ) -> Result<bool> {
        files::root(self.0, root)?;
        let ids = reserved
            .iter()
            .map(|id| uuid::Uuid::from_bytes(*id).to_string())
            .collect::<Vec<_>>();
        let refs = ids.iter().map(String::as_str).collect::<Vec<_>>();
        match find(self.0, digest, &refs, |row| {
            if accept(row.integer(0) == 0, row.bytes(1)?) {
                Ok(())
            } else {
                Err(crate::CANCELLED)
            }
        })? {
            Lookup::Verified => Ok(true),
            Lookup::Missing => Ok(false),
            Lookup::Unusable { code, .. } => Err(code),
        }
    }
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
