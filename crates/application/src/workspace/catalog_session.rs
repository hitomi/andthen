//! Native async work echoes a generation. Only Rust can resolve it to the
//! original workspace. No connection, storage owner or SQL lease crosses ABI.
use andthen_storage::live::Live;
use std::{
    collections::HashMap,
    sync::{
        Arc, LazyLock, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

static ACTIVE: LazyLock<Mutex<HashMap<u64, Weak<Live>>>> = LazyLock::new(Default::default);
pub struct CatalogSession(u64);
impl CatalogSession {
    pub fn new(store: Arc<Live>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let token = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("workspace generations exhausted");
        ACTIVE.lock().unwrap().insert(token, Arc::downgrade(&store));
        Self(token)
    }
    pub fn token(&self) -> u64 {
        self.0
    }
    pub fn resolve(token: u64) -> Option<Arc<Live>> {
        ACTIVE.lock().ok()?.get(&token)?.upgrade()
    }
    #[cfg(test)]
    pub fn remove(token: u64, ids: &[String]) -> Result<(), i32> {
        let store = Self::resolve(token).ok_or(-1)?;
        if ids.is_empty() {
            return Ok(());
        }
        store.publish_record(false, |repository| repository.remove(ids))
    }
}
impl Drop for CatalogSession {
    fn drop(&mut self) {
        if let Ok(mut sessions) = ACTIVE.lock() {
            sessions.remove(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_worker_cannot_address_the_replacement_catalog() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let store = Live::open(&root, false, 1 << 30).unwrap();
        let original = CatalogSession::new(store.clone());
        let ticket = original.token();
        assert!(Arc::ptr_eq(
            &CatalogSession::resolve(ticket).unwrap(),
            &store
        ));
        drop(original);
        let replacement = CatalogSession::new(store.clone());
        assert_ne!(ticket, replacement.token());
        assert!(CatalogSession::resolve(ticket).is_none());
        assert!(CatalogSession::remove(ticket, &[]).is_err());
        drop(store);
        assert!(CatalogSession::resolve(replacement.token()).is_none());
        std::fs::remove_dir_all(root).unwrap();
    }
}
