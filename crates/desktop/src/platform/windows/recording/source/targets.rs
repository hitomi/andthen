//! Opaque IDs belong to a continuous sighting of one native window. A missed
//! scan, a different owner, or a changed window class ends that generation.
//! Neither the application's u32 IDs nor their order encode any HWND bits.
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct Identity {
    pub handle: usize,
    pub owner: i32,
    pub thread: u32,
    pub class: u32,
}

#[derive(Default)]
pub(super) struct Registry {
    issued: u32,
    index: HashMap<Identity, u32>,
    live: HashMap<u32, Identity>,
}

impl Registry {
    /// Atomically replace the inventory after all potentially reentrant OS
    /// calls. Preserve front-to-back order for hit testing. Never recycle IDs,
    /// even when exhausted, because queued work can still reference old ones.
    pub fn publish<T>(&mut self, rows: Vec<(Identity, T)>) -> Vec<(u32, T)> {
        let old = std::mem::take(&mut self.index);
        self.live.clear();
        rows.into_iter()
            .filter_map(|(target, row)| {
                if self.index.contains_key(&target) {
                    return None;
                }
                let id = if let Some(id) = old.get(&target) {
                    *id
                } else {
                    self.issued = self.issued.checked_add(1)?;
                    self.issued
                };
                self.index.insert(target, id);
                self.live.insert(id, target);
                Some((id, row))
            })
            .collect()
    }

    pub fn resolve(&self, id: u32, owner: i32) -> Option<Identity> {
        self.live
            .get(&id)
            .copied()
            .filter(|target| target.owner == owner)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn target(handle: usize) -> Identity {
        Identity {
            handle,
            owner: 101,
            thread: 51,
            class: 42,
        }
    }
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn matching_low_words_and_reordered_windows_do_not_retarget_a_capture() {
        let mut registry = Registry::default();
        let a = target(0x0001_fedc_ba98);
        let b = target(0x0002_fedc_ba98);
        let rows = registry.publish(vec![(a, "left"), (b, "right")]);
        let first = rows[0].0;
        let second = rows[1].0;
        assert_ne!(first, second);
        assert_eq!(
            registry.publish(vec![(b, 1), (a, 2)]),
            vec![(second, 1), (first, 2)]
        );
        assert_eq!(registry.resolve(first, a.owner), Some(a));
        assert_eq!(registry.resolve(second, b.owner), Some(b));
        assert_eq!(registry.resolve(first, 999), None);
    }
    #[test]
    fn missing_or_reused_handle_invalidates_queued_work() {
        let mut registry = Registry::default();
        let window = target(64);
        let mut old = registry.publish(vec![(window, ())])[0].0;
        registry.publish(Vec::<(Identity, ())>::new());
        for replacement in [
            window,
            Identity {
                owner: 102,
                ..window
            },
            Identity {
                thread: 1,
                ..window
            },
            Identity {
                class: 1,
                thread: 1,
                ..window
            },
        ] {
            let next = registry.publish(vec![(replacement, ())])[0].0;
            assert_ne!(old, next);
            assert!(registry.resolve(old, window.owner).is_none());
            assert!(registry.resolve(old, replacement.owner).is_none());
            old = next;
        }
    }
    #[test]
    fn exhausted_ids_never_wrap_or_displace_existing_targets() {
        let mut registry = Registry {
            issued: u32::MAX - 1,
            ..Default::default()
        };
        let row = target(7);
        assert_eq!(registry.publish(vec![(row, 1)]), vec![(u32::MAX, 1)]);
        assert_eq!(
            registry.publish(vec![(target(8), 1), (row, 2)]),
            vec![(u32::MAX, 2)]
        );
        assert_eq!(registry.resolve(u32::MAX, row.owner), Some(row));
        assert!(registry.resolve(0, row.owner).is_none());
    }
}
