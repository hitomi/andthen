//! The writer serializes admission and publication. A slow external disk,
//! checksum, or backup copy never owns the writer while it is running.
use super::Live;
use crate::{
    VOLUME_STALE,
    archive::{Adapter, Outcome},
    connection::{Connection, File, Mode},
    documents::Catalog,
    media::{
        files,
        operations::{OFFLINE, RESERVED},
        overview::{Availability, Volume},
        transfer::{Operation, Prepared},
    },
    sqlite::Result,
};
use std::{collections::HashSet, fs, path::Path};
use uuid::Uuid;

fn key(s: &str) -> Result<[u8; 16]> {
    Uuid::parse_str(s)
        .map(|v| *v.as_bytes())
        .map_err(|_| VOLUME_STALE)
}

struct Reservation<'a> {
    live: &'a Live,
    ids: HashSet<[u8; 16]>,
}
impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        self.live
            .0
            .lock()
            .borrow_mut()
            .reserved
            .retain(|id| !self.ids.contains(id));
    }
}

pub struct MoveTicket(Prepared);
impl MoveTicket {
    pub fn changed(&self) -> (bool, bool) {
        (
            self.0.source_check().is_err(),
            self.0.target_check().is_err(),
        )
    }
    pub fn destination(&self) -> &Path {
        self.0.target()
    }
}

impl Live {
    pub fn image(&self, digest: &str) -> Result<Option<Vec<u8>>> {
        self.reader()?.image(self.root(), digest)
    }
    pub fn put_image(&self, bytes: &[u8], now: f64) -> Result<String> {
        self.check()?;
        let guard = self.0.lock();
        let state = guard.borrow();
        if !state.reserved.is_empty() {
            return Err(RESERVED);
        }
        let repo = &state.repository;
        repo.db.put_image(&self.1, bytes, repo.target, now)
    }
    pub fn root(&self) -> &Path {
        &self.1
    }
    pub fn check(&self) -> Result<()> {
        if files::stamp(&self.1.join("AndThen.sqlite"), false)?
            .is_some_and(|v| v.identity == self.2)
        {
            Ok(())
        } else {
            Err(VOLUME_STALE)
        }
    }
    fn reader(&self) -> Result<Connection> {
        self.check()?;
        let db = Connection::open(&self.1.join("AndThen.sqlite"), File::Catalog, Mode::Read)
            .map_err(|e| e.code)?;
        db.0.run(c"BEGIN", &[])?;
        db.0.scalar(c"SELECT count(*) FROM properties WHERE name='format'", &[])?;
        self.check()?;
        Ok(db)
    }
    pub fn snapshot<T>(
        &self,
        read: impl FnOnce(Catalog<'_>, &HashSet<String>) -> Result<T>,
    ) -> Result<T> {
        let (db, reserved) = {
            let lock = self.0.lock();
            let state = lock.borrow();
            let ids = state
                .reserved
                .iter()
                .map(|id| Uuid::from_bytes(*id).to_string().to_ascii_uppercase())
                .collect();
            (self.reader()?, ids)
        };
        read(Catalog(&db.0), &reserved)
    }
    fn reserve(&self, ids: HashSet<[u8; 16]>) -> Result<Reservation<'_>> {
        let lock = self.0.lock();
        let mut state = lock.borrow_mut();
        if state.reserved.iter().any(|id| ids.contains(id)) {
            return Err(RESERVED);
        }
        state.reserved.extend(ids.iter().copied());
        Ok(Reservation { live: self, ids })
    }
    pub fn checked<T>(
        &self,
        id: &str,
        approved: impl FnOnce(&Volume) -> bool,
        run: impl FnOnce(Catalog<'_>) -> Result<T>,
    ) -> Result<T> {
        self.check()?;
        self.read(|db, reserved| {
            if reserved.contains(&key(id)?) {
                return Err(RESERVED);
            }
            if !approved(&db.metadata(id)?) {
                return Err(VOLUME_STALE);
            }
            run(db)
        })
    }
    fn claim(&self, id: &str, approved: impl FnOnce(&Volume) -> bool) -> Result<Reservation<'_>> {
        let _lock = self.0.lock();
        self.checked(id, approved, |_| Ok(()))?;
        self.reserve([key(id)?].into())
    }
    fn seal_reserved(&self, id: &str) -> Result<()> {
        let seal = self.write(|db| db.begin_seal(&self.1, id))?;
        let verified = seal.verify()?;
        self.check()?;
        self.write(|db| verified.publish(&db))
    }
    pub fn seal(&self, id: &str, approved: impl FnOnce(&Volume) -> bool) -> Result<()> {
        let _reservation = self.claim(id, approved)?;
        self.seal_reserved(id)
    }
    pub fn verify(
        &self,
        id: &str,
        path: &Path,
        approved: impl FnOnce(&Volume) -> bool,
    ) -> Result<()> {
        let _reservation = self.claim(id, approved)?;
        self.snapshot(|db, _| db.verify_volume(id, path))
    }
    pub fn compact(&self, id: &str, approved: impl FnOnce(&Volume) -> bool) -> Result<i64> {
        self.checked(id, approved, |db| db.compact_volume(&self.1, id))
    }
    pub fn purge(
        &self,
        id: &str,
        proof: &str,
        approved: impl Fn(&Volume) -> bool,
        protect: impl FnOnce(&Catalog<'_>) -> Result<Vec<String>>,
    ) -> Result<i64> {
        let draft = self.checked(id, &approved, |db| db.reviewed_purge(id, proof))?;
        let checked = self.snapshot(|db, _| draft.check(&db))?;
        self.checked(id, approved, |db| {
            checked.apply(&db, &self.1, &protect(&db)?)
        })
    }

    pub fn backup(&self, folder: &Path, full: bool) -> Result<()> {
        struct Backup<'a>(&'a Live, &'a Connection);
        impl Adapter for Backup<'_> {
            fn available(&mut self, id: &str) -> bool {
                Catalog(&self.1.0)
                    .volume_probe(id, false)
                    .is_ok_and(|v| v.inspect().1 == Availability::Online)
            }
            fn seal(&mut self, id: &str) -> Result<()> {
                self.0.seal_reserved(id)
            }
            fn verify(&mut self, _: &str, _: &Path) -> Option<Result<()>> {
                None
            }
            fn report(&mut self, _: &str, _: Outcome) {}
        }
        let (reader, _reservations) = {
            let _lock = self.0.lock();
            let reader = self.reader()?;
            let mut ids = HashSet::new();
            if full {
                reader
                    .0
                    .query(c"SELECT id FROM volumes WHERE count>0", &[], |row| {
                        ids.insert(key(
                            std::str::from_utf8(row.bytes(0)?).map_err(|_| VOLUME_STALE)?
                        )?);
                        Ok(())
                    })?;
            }
            (reader, self.reserve(ids)?)
        };
        let dir = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let mut dir = dir;
            dir.mode(0o700);
            dir.create(folder).map_err(files::io_code)?;
        }
        #[cfg(not(unix))]
        dir.create(folder).map_err(files::io_code)?;
        Catalog(&reader.0).backup(folder, full, &mut Backup(self, &reader))
    }

    pub fn stage_move(
        &self,
        id: &str,
        folder: &Path,
        approved: impl FnOnce(&Volume) -> bool,
    ) -> Result<MoveTicket> {
        let _reservation = self.claim(id, |v| v.sealed && !v.external && approved(v))?;
        let copy = self.snapshot(|db, _| {
            db.prepare_transfer(id, &self.1, folder, Operation::Prepare, |_| Ok(false))
        })?;
        copy.source_check()?;
        copy.target_check()?;
        Ok(MoveTicket(copy))
    }
    pub fn finish_move(
        &self,
        id: &str,
        ticket: &MoveTicket,
        approved: impl FnOnce(&Volume) -> bool,
    ) -> Result<()> {
        let _reservation = self.claim(id, |v| v.sealed && !v.external && approved(v))?;
        let dest = ticket.destination().parent().ok_or(VOLUME_STALE)?;
        if ticket.changed() != (false, false) {
            return Err(VOLUME_STALE);
        }
        let prepared = self.snapshot(|db, _| {
            db.prepare_transfer(
                id,
                &self.1,
                dest,
                Operation::Move { confirmed: true },
                |_| Ok(false),
            )
        })?;
        if ticket.changed() != (false, false) || prepared.target() != ticket.destination() {
            return Err(VOLUME_STALE);
        }
        self.check()?;
        self.write(|db| prepared.commit(db))
    }

    pub fn attach(
        &self,
        id: &str,
        path: &Path,
        import: bool,
        approved: impl FnOnce(&Volume) -> bool,
    ) -> Result<Volume> {
        let _reservation = self.claim(id, approved)?;
        let prepared = self.snapshot(|db, _| {
            db.prepare_transfer(id, &self.1, path, Operation::Attach { import }, |_| {
                Ok(false)
            })
        })?;
        self.check()?;
        self.write(|db| {
            prepared.commit(Catalog(db.0))?;
            db.metadata(id)
        })
    }

    pub fn volume_id(file: &Path) -> Result<String> {
        let db = files::open(file, Mode::Read, false)?.ok_or(OFFLINE)?;
        let mut id = None;
        db.0.query(c"SELECT id FROM manifest WHERE singleton=1", &[], |row| {
            let s = std::str::from_utf8(row.bytes(0)?).map_err(|_| VOLUME_STALE)?;
            key(s)?;
            id = Some(s.to_ascii_uppercase());
            Ok(())
        })?;
        id.ok_or(VOLUME_STALE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_volume_move_flushes_an_existing_destination_and_refuses_a_replacement() {
        let root = std::env::temp_dir().join(format!("AndThen-move-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let library = root.join("library");
        let destination = root.join("archive");
        fs::create_dir(&destination).unwrap();
        let live = Live::open(&library, false, 1 << 20).unwrap();
        let key = live.put_image(b"original image", 1.).unwrap();
        let source = library.join("Images-0001.sqlite");
        let id = Live::volume_id(&source).unwrap();
        live.seal(&id, |_| true).unwrap();
        let stale = live.stage_move(&id, &destination, |_| true).unwrap();
        fs::rename(stale.destination(), destination.join("displaced")).unwrap();
        fs::write(stale.destination(), b"unrelated user data").unwrap();
        assert!(live.finish_move(&id, &stale, |_| true).is_err());
        assert_eq!(
            fs::read(stale.destination()).unwrap(),
            b"unrelated user data"
        );
        assert!(source.is_file());

        let second = root.join("second");
        fs::create_dir(&second).unwrap();
        let ticket = live.stage_move(&id, &second, |_| true).unwrap();
        live.finish_move(&id, &ticket, |_| true).unwrap();
        assert!(!source.exists());
        assert_eq!(Live::volume_id(ticket.destination()).unwrap(), id);
        drop(live);
        let reopened = Live::open(&library, true, 1 << 20).unwrap();
        assert_eq!(reopened.image(&key).unwrap().unwrap(), b"original image");
        drop(reopened);
        fs::remove_dir_all(root).unwrap();
    }
}
