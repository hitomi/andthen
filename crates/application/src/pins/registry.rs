//! Cross-window operations use pin identity, not the sorted library row or
//! the source document (several windows may share a source). The native host
//! retains window handles. Release every registry borrow before a native call.
pub mod managed;
pub mod manager;
use std::collections::HashSet;

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Key {
    pub(super) bytes: [u8; 16],
}

#[derive(Default)]
pub struct Registry {
    // Presentation order only. Every property belongs to the live instance.
    windows: Vec<Key>,
    managed: managed::Sessions,
    pub(crate) texts: super::text::Texts,
    images: usize,
    restored: bool,
    inspector: Inspector,
}

impl Registry {
    fn instances(&self) -> impl Iterator<Item = (Key, &managed::Instance)> {
        self.windows
            .iter()
            .filter_map(|&id| self.managed.rows.get(&id).map(|pin| (id, pin)))
    }

    pub(crate) fn content(&self, id: &str) -> Option<super::text::Body> {
        let pin = Key::parse(id)?;
        self.managed.rows.get(&pin)?;
        self.texts.get(pin)
    }

    pub(crate) fn linked_count(&self, sources: &HashSet<[u8; 16]>) -> usize {
        self.managed
            .rows
            .values()
            .filter(|p| {
                p.source()
                    .is_some_and(|source| sources.contains(&source.bytes))
            })
            .count()
    }

    pub(super) fn accepts_edit(&self, pin: Key, note: Key, check: Option<&str>) -> bool {
        self.managed
            .rows
            .get(&pin)
            .is_some_and(|p| !p.closing && p.note == Some(note))
            && check.is_none_or(|base| self.texts.get(pin).is_some_and(|b| b.text.as_ref() == base))
    }

    fn bound(&self, source: &[u8; 16]) -> impl Iterator<Item = Key> {
        let note = Key { bytes: *source };
        self.instances()
            .filter_map(move |(id, p)| (p.note == Some(note)).then_some(id))
    }

    pub(crate) fn note_committed(&self, source: &[u8; 16], version: i64) {
        for id in self.bound(source) {
            self.texts.set_version(id, version);
        }
    }

    pub(crate) fn publish_note(&mut self, source: &[u8; 16], text: std::sync::Arc<str>) {
        let changed = self
            .bound(source)
            .filter(|&id| self.texts.put(id, text.clone(), None) == Some(true))
            .collect::<Vec<_>>();
        for id in changed {
            managed::changed(self, id);
        }
    }

    pub(crate) fn shows_note(&self, id: &[u8; 16]) -> bool {
        self.bound(id).next().is_some()
    }
}

// At most one inspector is attached OR temporarily suspended, never both.
// Explicitly selecting another source or dismissing the inspector invalidates
// a pending resume, even while the original pin is both folded and hidden.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Inspector {
    #[default]
    Closed,
    Attached(Key),
    Suspended(Key),
}

impl Inspector {
    fn cancel(&mut self, id: Key) {
        if matches!(*self, Self::Attached(owner) | Self::Suspended(owner) if owner == id) {
            *self = Self::Closed;
        }
    }
}
