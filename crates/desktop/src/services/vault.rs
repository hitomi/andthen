//! One platform-specific transaction journal per live provider book.
use andthen_application::ai::service::Platform;
#[cfg(any(windows, test))]
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zeroize::Zeroizing;

pub(crate) const SERVICE: &str = "AndThen.Content.AI";

// Win32 generic credential names are case-insensitive. Hash the exact
// endpoint so two case-sensitive paths cannot alias by case folding.
#[cfg(any(windows, test))]
pub(crate) fn target(id: Uuid, endpoint: &str) -> String {
    use std::fmt::Write;
    let mut key = format!("{SERVICE}:{id}:");
    for byte in Sha256::digest(endpoint.as_bytes()) {
        write!(key, "{byte:02x}").expect("writing to a String is infallible");
    }
    key
}

pub(crate) trait Credentials {
    fn account(id: Uuid, endpoint: &str) -> String;
    fn read(&self, key: &str) -> Result<Option<Vec<u8>>, ()>;
    fn replace(&mut self, key: &str, value: Option<&[u8]>) -> bool;
}

struct Undo {
    key: String,
    old: Option<Zeroizing<Vec<u8>>>,
}

pub(crate) struct Vault<C> {
    store: C,
    undo: Vec<Undo>,
}

impl<C> Vault<C> {
    pub(crate) fn new(store: C) -> Self {
        Self {
            store,
            undo: Vec::new(),
        }
    }
}

impl<C: Credentials> Platform for Vault<C> {
    fn write(&mut self, id: Uuid, url: &str, secret: Option<&str>) -> bool {
        let key = C::account(id, url);
        let Ok(old) = self.store.read(&key) else {
            return false;
        };
        let old = old.map(Zeroizing::new);
        if !self.store.replace(&key, secret.map(str::as_bytes)) {
            return false;
        }
        self.undo.push(Undo { key, old });
        true
    }
    fn restore_last(&mut self) -> bool {
        let Some(undo) = self.undo.pop() else {
            return false;
        };
        self.store
            .replace(&undo.key, undo.old.as_ref().map(|v| v.as_slice()))
    }
    fn finish(&mut self, _: bool) {
        self.undo.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    #[derive(Default)]
    struct Memory(HashMap<String, Vec<u8>>);
    impl Credentials for Memory {
        fn account(id: Uuid, endpoint: &str) -> String {
            target(id, endpoint)
        }
        fn read(&self, key: &str) -> Result<Option<Vec<u8>>, ()> {
            Ok(self.0.get(key).cloned())
        }
        fn replace(&mut self, key: &str, value: Option<&[u8]>) -> bool {
            if let Some(v) = value {
                if v == b"fail" {
                    return false;
                }
                self.0.insert(key.into(), v.into());
            } else {
                self.0.remove(key);
            }
            true
        }
    }
    #[test]
    fn changing_provider_preserves_distinct_paths_and_compensates_in_reverse() {
        let id = Uuid::nil();
        let a = "https://example.test/Alpha/chat/completions";
        let b = "https://example.test/alpha/chat/completions";
        assert_ne!(target(id, a).to_lowercase(), target(id, b).to_lowercase());
        assert_ne!(target(id, a), target(Uuid::from_bytes([3; 16]), a));
        let mut vault = Vault::new(Memory::default());
        assert_eq!(vault.store.read(&target(id, a)), Ok(None));
        assert!(vault.write(id, a, Some("original")));
        vault.finish(true);
        assert!(!vault.restore_last());
        assert!(vault.write(id, b, Some("replacement")));
        assert!(vault.write(id, a, None));
        assert!(!vault.write(id, a, Some("fail")));
        assert!(vault.restore_last());
        assert_eq!(
            vault.store.read(&target(id, a)),
            Ok(Some(b"original".to_vec()))
        );
        assert!(vault.restore_last());
        assert_eq!(vault.store.read(&target(id, b)), Ok(None));
        vault.finish(false);
        assert!(!vault.restore_last());
    }
}
