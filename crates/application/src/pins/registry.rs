//! Cross-window operations use pin identity, not the sorted library row or
//! the source document (several windows may share a source). The native host
//! retains window handles. Release every registry borrow before a native call.
pub mod managed;
pub mod manager;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
};

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Key {
    pub(super) bytes: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Member {
    id: Key,
    source: Key,
    note: Key,
    has_source: bool,
    has_note: bool,
    hidden: bool,
    pass: bool,
}

#[derive(Default)]
pub struct Registry {
    windows: Vec<Member>,
    managed: managed::Sessions,
    pub(crate) texts: super::text::Texts,
    views: HashMap<Key, manager::Row>,
    images: usize,
    closing: HashSet<Key>,
    restored: bool,
    inspector: Inspector,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Batch {
    Checkpoint,
    Sources,
    Notes,
    Hide,
    Show,
    Toggle,
    ClearPass,
}

impl Registry {
    #[cfg(test)]
    pub(crate) fn test_bind(&mut self, owner: [u8; 16], id: [u8; 16]) {
        let source = Key { bytes: id };
        open(
            self,
            Member {
                id: Key { bytes: owner },
                note: source,
                source,
                has_source: true,
                has_note: true,
                hidden: false,
                pass: false,
            },
            false,
        );
    }

    pub(crate) fn content(&self, id: &str) -> Option<super::text::Body> {
        let pin = Key::parse(id)?;
        self.windows.iter().find(|w| w.id == pin)?;
        self.texts.get(pin)
    }

    pub(crate) fn linked_count(&self, sources: &HashSet<[u8; 16]>) -> usize {
        self.windows
            .iter()
            .filter(|w| w.has_source && sources.contains(&w.source.bytes))
            .count()
    }
    pub(super) fn accepts_edit(&self, pin: Key, note: Key, check: Option<&str>) -> bool {
        self.windows
            .iter()
            .any(|w| w.id == pin && w.has_note && w.note == note)
            && !self.closing.contains(&pin)
            && check.is_none_or(|base| self.texts.get(pin).is_some_and(|b| b.text.as_ref() == base))
    }

    pub(crate) fn note_committed(&self, source: &[u8; 16], version: i64) {
        for window in &self.windows {
            if window.has_note && &window.note.bytes == source {
                self.texts.set_version(window.id, version);
            }
        }
    }

    pub(crate) fn publish_note(&mut self, source: &[u8; 16], text: std::sync::Arc<str>) {
        let changed = self
            .windows
            .iter()
            .filter(|w| w.has_note && &w.note.bytes == source)
            .filter_map(|w| {
                self.texts
                    .put(w.id, text.clone(), None)
                    .is_some_and(|v| v)
                    .then_some(w.id)
            })
            .collect::<Vec<_>>();
        for id in changed {
            managed::changed(self, id);
        }
    }

    pub(crate) fn shows_note(&self, id: &[u8; 16]) -> bool {
        self.windows
            .iter()
            .any(|member| member.has_note && &member.note.bytes == id)
    }

    pub fn plan(&mut self, action: Batch, ids: &[Key]) -> (Batch, Vec<Key>) {
        use Batch::*;
        let action = match action {
            Toggle if self.windows.iter().any(|w| !w.hidden) => Hide,
            Toggle => Show,
            other => other,
        };
        let filter: HashSet<_> = ids.iter().copied().collect();
        let targets = self
            .windows
            .iter()
            .filter(|w| match action {
                Checkpoint => true,
                Sources => w.has_source && filter.contains(&w.source),
                Notes => w.has_note && filter.contains(&w.note),
                Hide => !w.hidden,
                Show => w.hidden,
                ClearPass => w.pass,
                Toggle => false,
            })
            .map(|w| w.id)
            .collect();
        (action, targets)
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

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Source {
    id: Key,
    hidden: bool,
    folded: bool,
    pass: bool,
    held: bool,
    editing: bool,
    available: bool,
}

#[repr(u8)]
pub enum Inspect {
    Select,
    Visibility,
    Cancel,
    CancelAll,
}

#[repr(u8)]
pub enum Effect {
    None,
    Attach,
    Refresh,
    Detach,
    Resume,
}

impl Inspector {
    fn cancel(&mut self, id: Option<Key>) -> Effect {
        match *self {
            Self::Attached(active) if id.is_none_or(|id| id == active) => {
                *self = Self::Closed;
                Effect::Detach
            }
            Self::Suspended(last) if id.is_none_or(|id| id == last) => {
                *self = Self::Closed;
                Effect::None
            }
            _ => Effect::None,
        }
    }

    fn apply(&mut self, event: Inspect, src: Source) -> Effect {
        use Inspect::*;
        match event {
            Select if src.available => {
                let next = Self::Attached(src.id);
                if std::mem::replace(self, next) == next {
                    Effect::Refresh
                } else {
                    Effect::Attach
                }
            }
            Visibility if src.hidden || src.folded => {
                if *self == Self::Attached(src.id) {
                    *self = Self::Suspended(src.id);
                    return Effect::Detach;
                }
                Effect::None
            }
            Visibility if *self == Self::Suspended(src.id) => {
                *self = Self::Closed;
                if src.available && (!src.pass || src.held || src.editing) {
                    // The host's resume callback may decline to open. The next
                    // Select, not this notification, acquires ownership.
                    return Effect::Resume;
                }
                Effect::None
            }
            Cancel => self.cancel(Some(src.id)),
            CancelAll => self.cancel(None),
            _ => Effect::None,
        }
    }
}

fn open(registry: &mut Registry, member: Member, image: bool) -> usize {
    registry.images += usize::from(image);
    registry.windows.push(member);
    registry.images
}

#[cfg(test)]
pub fn andthen_pins_update(handle: &RefCell<Registry>, member: Member) {
    let mut registry = handle.borrow_mut();
    if let Some(current) = registry.windows.iter_mut().find(|w| w.id == member.id) {
        *current = member;
    }
}

fn close(registry: &mut Registry, id: Key) {
    registry.inspector.cancel(Some(id));
    registry.views.remove(&id);
    registry.windows.retain(|w| w.id != id);
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Target {
    window: Member,
    image: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
enum Action {
    Mount,
    Present,
    Persist,
    Checkpoint,
    Drain,
    Show,
    Hide,
    ClearPass,
    SyncNote,
    DetachNote,
    EndComposition,
    FlushNote,
    Unmount,
    Remove,
    Notify,
    Composition,
    Markup,
    WriteFailed,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Event {
    id: Key,
    slot: usize,
    number: usize,
    action: Action,
}

impl Event {
    fn for_id(id: Key, action: Action) -> Self {
        Self {
            id,
            action,
            slot: 0,
            number: 0,
        }
    }
}

struct Driver<'a, F> {
    registry: &'a RefCell<Registry>,
    deliver: F,
}

impl<F: FnMut(Event) -> bool> Driver<'_, F> {
    fn mount(&mut self, restoring: bool, inputs: &[Target]) {
        if restoring && std::mem::replace(&mut self.registry.borrow_mut().restored, true) {
            return;
        }
        for (slot, item) in inputs.iter().enumerate() {
            let id = item.window.id;
            let number = {
                let mut r = self.registry.borrow_mut();
                if r.windows.iter().any(|w| w.id == id) {
                    continue;
                }
                open(&mut r, item.window, item.image)
            };
            if !(self.deliver)(Event {
                id,
                slot,
                number,
                action: Action::Mount,
            }) {
                close(&mut self.registry.borrow_mut(), id);
                continue;
            }
            // Only a newly created instance owns the initial write. Restoring
            // a temporarily relocated window must never rewrite its anchor.
            if (self.deliver)(Event::for_id(id, Action::Present))
                && !restoring
                && self.registry.borrow().windows.iter().any(|w| w.id == id)
            {
                (self.deliver)(Event::for_id(id, Action::Persist));
            }
        }
    }

    fn remove(&mut self, id: Key) {
        let owner = {
            let mut r = self.registry.borrow_mut();
            let Some(w) = r.windows.iter().find(|w| w.id == id).copied() else {
                return;
            };
            if !r.closing.insert(id) {
                return;
            }
            w.has_note.then_some(w.note)
        };
        // A native flush may notify all siblings or ask to close again. Do
        // not evict a newly rebound note using a stale acknowledgement.
        let acknowledged = (self.deliver)(Event::for_id(id, Action::EndComposition))
            && owner.is_none_or(|key| (self.deliver)(Event::for_id(key, Action::FlushNote)))
            && self
                .registry
                .borrow()
                .windows
                .iter()
                .any(|w| w.id == id && w.has_note.then_some(w.note) == owner);
        // Unmount also detaches the color inspector through this registry.
        let ready = acknowledged && (self.deliver)(Event::for_id(id, Action::Unmount));
        {
            let mut r = self.registry.borrow_mut();
            r.closing.remove(&id);
            if ready {
                close(&mut r, id);
            }
        }
        if ready {
            (self.deliver)(Event::for_id(id, Action::Remove));
        }
    }

    fn run(&mut self, op: u8, inputs: &[Target]) -> usize {
        use Batch::*;
        let ids: Vec<_> = inputs.iter().map(|item| item.window.id).collect();
        let request = match op {
            0 | 8 => {
                self.mount(op == 0, inputs);
                return 0;
            }
            1 => Checkpoint,
            2 | 11 => Sources,
            3 | 9 => Notes,
            4 => Hide,
            5 => Show,
            6 => Toggle,
            7 => ClearPass,
            10 => {
                if let [id] = ids[..] {
                    self.remove(id);
                }
                return 0;
            }
            _ => return 0,
        };
        let (command, targets) = self.registry.borrow_mut().plan(request, &ids);
        let n = targets.len();
        if op == 11 || command == Sources && n == 0 {
            return n;
        }
        let action = match command {
            Checkpoint | Sources => Action::Checkpoint,
            Notes if op == 9 => Action::DetachNote,
            Notes => Action::SyncNote,
            Show => Action::Show,
            Hide => Action::Hide,
            ClearPass => Action::ClearPass,
            _ => return 0,
        };
        for key in targets {
            // A failing sibling must not prevent the remaining writes or
            // retry drain. The native port retains the first detailed error.
            if action == Action::Checkpoint
                && let Some(problem) = managed::blocked(self.registry, key)
            {
                (self.deliver)(Event::for_id(key, problem));
            } else if !managed::route(self.registry, key, action) {
                (self.deliver)(Event::for_id(key, action));
            }
        }
        let terminal = match command {
            Checkpoint | Sources => Action::Drain,
            Hide | Show => Action::Notify,
            _ => return n,
        };
        if matches!(terminal, Action::Drain) {
            managed::drain(self.registry);
            let journal = self.registry.borrow().managed.journal.clone();
            if let Some(journal) = journal {
                if journal
                    .retry((command == Sources).then_some(ids.as_slice()))
                    .is_err()
                {
                    (self.deliver)(Event::for_id(Key::default(), Action::WriteFailed));
                }
                return n;
            }
        }
        (self.deliver)(Event::for_id(Key::default(), terminal));
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pins::{Command, Editor, Settings, Window, Write};

    #[test]
    fn toggling_multiple_copies_only_writes_changed_windows() {
        let key = |n| Key { bytes: [n; 16] };
        let member = |n, hidden| Member {
            id: key(n),
            source: key(8),
            note: key(0),
            has_source: true,
            has_note: false,
            hidden,
            pass: false,
        };
        let registry = RefCell::new(Registry::default());
        open(&mut registry.borrow_mut(), member(1, false), true);
        open(&mut registry.borrow_mut(), member(2, true), true);
        let (action, targets) = registry.borrow_mut().plan(Batch::Toggle, &[]);
        assert!(action == Batch::Hide && targets == [key(1)]);
        let mut pin = Window::new(Settings {
            opacity: 1.,
            font: 15.,
            hidden: false,
            pass: false,
        });
        let step = pin.apply(Command::Visibility(true), Editor::default());
        assert_eq!(step.write, Write::Schedule);
        andthen_pins_update(&registry, member(1, step.settings.hidden));
        let (action, targets) = registry.borrow_mut().plan(Batch::Toggle, &[]);
        assert!(action == Batch::Show && targets == [key(1), key(2)]);
        assert_eq!(
            pin.apply(Command::Checkpoint, Editor::default()).write,
            Write::State
        );
        assert_eq!(
            pin.apply(Command::Timer(step.generation), Editor::default())
                .write,
            Write::None
        );
        close(&mut registry.borrow_mut(), key(1));
        assert!(registry.borrow_mut().plan(Batch::Sources, &[key(8)]).1 == [key(2)]);
    }

    #[test]
    fn restoration_and_reentrant_close_write_exactly_once() {
        let registry = RefCell::new(Registry::default());
        let key = |n| Key { bytes: [n; 16] };
        let item = Target {
            window: Member {
                id: key(1),
                source: key(2),
                note: key(2),
                has_source: true,
                has_note: true,
                hidden: false,
                pass: false,
            },
            image: false,
        };
        let mut actions = vec![];
        let send = |event: Event| {
            actions.push(event.action);
            if event.action == Action::Unmount {
                registry.borrow_mut().inspector.cancel(Some(event.id));
            }
            if event.action == Action::FlushNote {
                let mut nested = Driver {
                    registry: &registry,
                    deliver: |_: Event| panic!("duplicate close"),
                };
                nested.remove(key(1));
            }
            true
        };
        let mut driver = Driver {
            registry: &registry,
            deliver: send,
        };
        driver.run(0, &[item, item]);
        driver.run(0, &[item]);
        driver.run(10, &[item]);
        driver.run(10, &[item]);
        driver.run(1, &[]);
        assert_eq!(
            actions,
            [
                Action::Mount,
                Action::Present,
                Action::EndComposition,
                Action::FlushNote,
                Action::Unmount,
                Action::Remove,
                Action::Drain
            ]
        );
        assert!(registry.borrow().windows.is_empty());
    }
}
