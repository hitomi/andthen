//! One writer for a live workspace, regardless of which platform supplies the
//! window. Platform adapters have no access to the connection.
use crate::{documents::Catalog, repository::Repository, schema, sqlite::Result};
use parking_lot::ReentrantMutex;
use std::{
    cell::RefCell,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

mod maintenance;
pub use maintenance::MoveTicket;
struct Writer {
    repository: Repository,
    reserved: Vec<[u8; 16]>,
}
// SAFETY: SQLite in multithread mode permits transferring the connection
// between threads. Live's recursive mutex serializes every access, and the
// final strong reference closes the connection after all borrowers return.
unsafe impl Send for Writer {}
pub struct Live(
    ReentrantMutex<RefCell<Writer>>,
    std::path::PathBuf,
    (u64, u64),
    uuid::Uuid,
    AtomicU64,
);

impl Live {
    pub fn open(root: &Path, existing: bool, capacity: i64) -> Result<Arc<Self>> {
        let repository = Repository::open_at(root, existing, capacity)?;
        let identity = crate::media::files::stamp(&root.join("AndThen.sqlite"), false)?
            .ok_or(crate::VOLUME_STALE)?
            .identity;
        Ok(Arc::new(Self(
            ReentrantMutex::new(RefCell::new(Writer {
                repository,
                reserved: vec![],
            })),
            root.to_owned(),
            identity,
            uuid::Uuid::new_v4(),
            AtomicU64::new(0),
        )))
    }

    /// Identifies only this live writer, even when the same file is reopened.
    pub fn generation(&self) -> uuid::Uuid {
        self.3
    }

    pub fn read<T>(&self, f: impl FnOnce(Catalog<'_>, &[[u8; 16]]) -> Result<T>) -> Result<T> {
        let lock = self.0.lock();
        let writer = lock.borrow();
        f(writer.repository.catalog(), &writer.reserved)
    }

    /// The caller owns the transaction boundary. Settings writes do not
    /// invalidate visible records or cause a search refresh.
    pub fn write<T>(&self, f: impl FnOnce(Catalog<'_>) -> Result<T>) -> Result<T> {
        self.read(|catalog, _| f(catalog))
    }

    /// Borrow the live repository without exposing the connection or creating
    /// a second writer. References to database rows cannot escape the lease.
    pub fn repository<T>(&self, read: impl FnOnce(&Repository) -> Result<T>) -> Result<T> {
        self.check()?;
        let lock = self.0.lock();
        let state = lock.borrow();
        read(&state.repository)
    }

    /// A publication may stage an image and journal the catalog entry. Hold
    /// one lease across both steps, excluding all outstanding media moves.
    pub fn publish<T, E: From<i32>>(
        &self,
        write: impl FnOnce(&Repository) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        self.publish_record(true, write)
    }

    /// A volume move blocks image publication, but never a text/file copy
    /// or a paste receipt. Both use the same revision and exclusive lease.
    pub fn publish_record<T, E: From<i32>>(
        &self,
        writes_image: bool,
        write: impl FnOnce(&Repository) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        self.publish_if_changed(writes_image, |repo| {
            write(repo).map(|result| (result, true))
        })
    }
    pub(crate) fn publish_if_changed<T, E: From<i32>>(
        &self,
        writes_image: bool,
        write: impl FnOnce(&Repository) -> std::result::Result<(T, bool), E>,
    ) -> std::result::Result<T, E> {
        self.check()?;
        let lock = self.0.lock();
        let state = lock.borrow_mut();
        if writes_image && !state.reserved.is_empty() {
            return Err(crate::media::operations::RESERVED.into());
        }
        let (result, changed) = write(&state.repository)?;
        if changed {
            self.4.fetch_add(1, Ordering::Release);
        }
        Ok(result)
    }

    /// A decoded video has a finite deadline. Never enqueue a write that
    /// could run after cancellation or wait indefinitely for a moving volume.
    pub fn try_movie_commit(
        &self,
        write: impl FnOnce(&Repository) -> Result<bool>,
    ) -> Result<Option<bool>> {
        let Some(lock) = self.0.try_lock() else {
            return Ok(None);
        };
        let Ok(state) = lock.try_borrow_mut() else {
            return Ok(None);
        };
        self.check()?;
        let changed = write(&state.repository)?;
        if changed {
            self.4.fetch_add(1, Ordering::Release);
        }
        Ok(Some(changed))
    }

    pub fn target(&self) -> i64 {
        self.0.lock().borrow().repository.target
    }
    pub fn capacity(&self, bytes: i64) -> Result<()> {
        let lock = self.0.lock();
        let mut writer = lock.borrow_mut();
        schema::set_capacity(&writer.repository.db.0, bytes)?;
        writer.repository.target = bytes;
        writer.repository.invalid_target = false;
        Ok(())
    }

    /// Publish the committed revision under the writer lease. Accepting a
    /// result never blocks the UI or rejects it because of another reader.
    pub fn accepts_revision(&self, expected: u64) -> bool {
        self.4.load(Ordering::Acquire) == expected
    }
    pub fn revision(&self) -> u64 {
        let _guard = self.0.lock();
        self.4.load(Ordering::Acquire)
    }
}

impl Live {
    pub fn apply_change<T>(
        &self,
        edit: impl FnOnce(Catalog<'_>) -> Result<(T, bool)>,
    ) -> Result<T> {
        self.apply_material_change(false, edit)
    }
    pub(crate) fn apply_material_change<T>(
        &self,
        images: bool,
        edit: impl FnOnce(Catalog<'_>) -> Result<(T, bool)>,
    ) -> Result<T> {
        self.check()?;
        let lock = self.0.lock();
        let state = lock.borrow_mut();
        if images && !state.reserved.is_empty() {
            return Err(crate::media::operations::RESERVED);
        }
        let (value, changed) = edit(state.repository.catalog())?;
        if changed {
            self.4.fetch_add(1, Ordering::Release);
        }
        Ok(value)
    }

    #[cfg(test)]
    pub(crate) fn reserve_for_test(&self, id: [u8; 16]) {
        self.0.lock().borrow_mut().reserved.push(id);
    }

    pub fn invalid_target(&self) -> bool {
        self.0.lock().borrow().repository.invalid_target
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workers_share_one_catalog_and_reservations() {
        let root = std::env::temp_dir().join(format!("AndThen-live-{}", uuid::Uuid::new_v4()));
        assert!(Live::open(&root, true, 4096).is_err() && !root.exists());
        let live = Live::open(&root, false, 4096).unwrap();
        let id = [7u8; 16];
        live.reserve_for_test(id);
        live.apply_change(|_| Ok(((), true))).unwrap();
        live.apply_change(|_| Ok(((), false))).unwrap();
        let guard = live.0.lock();
        let worker = live.clone();
        assert!(
            !std::thread::spawn(move || worker.0.try_lock().is_some())
                .join()
                .unwrap()
        );
        drop(guard);
        let worker = live.clone();
        std::thread::spawn(move || {
            worker
                .read(|_, reserved| {
                    assert_eq!(reserved, &[id]);
                    Ok(())
                })
                .unwrap();
            assert_eq!(worker.revision(), 1);
            worker.capacity(8192).unwrap();
        })
        .join()
        .unwrap();
        let generation = live.generation();
        drop(live);
        let reopened = Live::open(&root, true, 4096).unwrap();
        assert_eq!(reopened.0.lock().borrow().repository.target, 8192);
        assert_eq!(reopened.revision(), 0);
        assert_ne!(generation, reopened.generation());
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
    }
}
