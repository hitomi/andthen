//! Editable document ownership is independent of its host window. Immutable
//! layer values may use native codecs. No image bytes are serialized here.
use std::rc::Rc;

#[derive(Default, Debug, Clone, Copy)]
struct History {
    pub cursor: usize,
    pub count: usize,
    revision: u64,
    edit_key: u64,
    time: f64,
}

const NONE: u8 = 0;
const INSERT: u8 = 1;
const REMOVE: u8 = 2;
const WHEEL_KEY: u64 = 1 << 63;

#[derive(Default, Clone, Copy)]
struct Change {
    pub history: History,
    pub index: usize,
    pub command: u8,
}

impl History {
    fn group(&self, key: u64, revision: u64, time: f64) -> bool {
        if key == 0
            || key != self.edit_key
            || self.revision != revision
            || self.cursor == 0
            || self.cursor != self.count
        {
            return false;
        }
        let delta = time - self.time;
        if key & WHEEL_KEY != 0 {
            (0.0..=0.4).contains(&delta)
        } else {
            (0.0..0.5).contains(&delta)
        }
    }
    fn record(mut self, key: u64, revision: u64, time: f64, restored: bool) -> Change {
        let index = self.cursor;
        let continuous = self.group(key, revision, time);
        let command = if !continuous {
            self.cursor += 1;
            INSERT
        } else if restored {
            self.cursor -= 1;
            REMOVE
        } else {
            NONE
        };
        self.count = self.cursor;
        self.edit_key = if command == REMOVE { 0 } else { key };
        self.time = time;
        self.revision = revision.wrapping_add(1);
        Change {
            history: self,
            index,
            command,
        }
    }
    fn step(mut self, redo: bool) -> Change {
        if (redo && self.cursor >= self.count) || (!redo && self.cursor == 0) {
            return Change {
                history: self,
                ..Change::default()
            };
        }
        if !redo {
            self.cursor -= 1;
        }
        let index = self.cursor;
        if redo {
            self.cursor += 1;
        }
        self.edit_key = 0;
        Change {
            history: self,
            index,
            command: INSERT,
        }
    }
}

fn end_wheel(mut state: History) -> History {
    if state.edit_key & WHEEL_KEY != 0 {
        state.edit_key = 0;
    }
    state
}

pub struct Document<T> {
    current: Rc<T>,
    snapshots: Vec<Rc<T>>,
    style: Option<Rc<T>>,
    revision: u64,
    history: History,
}

impl<T: PartialEq> Document<T> {
    pub fn new(initial: T) -> Self {
        Self {
            current: Rc::new(initial),
            snapshots: Vec::new(),
            style: None,
            revision: 0,
            history: History::default(),
        }
    }
    pub fn layers(&self) -> &T {
        &self.current
    }
    /// Only the archive loader can populate the initial revision.
    pub fn initial(&mut self) -> Option<&mut T> {
        if self.revision != 0 || self.style.is_some() {
            return None;
        }
        Rc::get_mut(&mut self.current)
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn editing(&self) -> bool {
        self.style.is_some()
    }
    pub fn end_wheel(&mut self) {
        self.history = end_wheel(self.history);
    }
    fn record(&mut self, previous: Rc<T>, key: u64, time: f64) {
        let h = self.history;
        let restored = h.group(key, self.revision, time)
            && self.snapshots.get(h.cursor - 1) == Some(&self.current);
        let change = h.record(key, self.revision, time, restored);
        match change.command {
            INSERT => {
                self.snapshots.truncate(change.index);
                self.snapshots.push(previous);
            }
            REMOVE => {
                self.snapshots.pop();
            }
            _ => (),
        }
        self.history = change.history;
    }
    pub fn replace(&mut self, next: T, key: u64, time: f64) {
        let old = std::mem::replace(&mut self.current, Rc::new(next));
        if self.style.is_none() {
            self.record(old, key, time);
        }
        self.revision = self.revision.wrapping_add(1);
    }
    pub fn begin_style(&mut self) {
        self.style.get_or_insert_with(|| self.current.clone());
    }
    pub fn end_style(&mut self) {
        if let Some(origin) = self.style.take()
            && origin != self.current
        {
            self.record(origin, 0, 0.);
        }
    }
    /// A preview does not advance either stack. A platform decoder can reject
    /// an incompatible crop without losing the current or redo state.
    pub fn candidate(&self, redo: bool) -> Option<&T> {
        let step = self.history.step(redo);
        if step.command == NONE {
            return None;
        }
        self.snapshots.get(step.index).map(Rc::as_ref)
    }
    pub fn restore(&mut self, redo: bool, accept: impl FnOnce(&T) -> bool) -> bool {
        if self.style.is_some() || !self.candidate(redo).is_some_and(accept) {
            return false;
        }
        let step = self.history.step(redo);
        std::mem::swap(&mut self.current, &mut self.snapshots[step.index]);
        self.history = step.history;
        self.revision = self.revision.wrapping_add(1);
        true
    }
    pub fn reframe(&mut self, mut transform: impl FnMut(&T) -> T) {
        self.end_style();
        for item in self
            .snapshots
            .iter_mut()
            .chain(std::iter::once(&mut self.current))
        {
            *item = Rc::new(transform(item));
        }
        self.revision = self.revision.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_crop_decode_and_style_previews_keep_their_history() {
        let mut edit = Document::new(1);
        edit.replace(2, 0, 0.);
        edit.begin_style();
        edit.replace(3, 0, 0.);
        edit.replace(4, 0, 0.);
        edit.end_style();
        assert_eq!(edit.candidate(false), Some(&2));
        assert!(!edit.restore(false, |_| false));
        assert_eq!(*edit.layers(), 4);
        assert!(edit.restore(false, |_| true));
        edit.reframe(|n| n * 10);
        assert_eq!(*edit.layers(), 20);
        assert_eq!(edit.candidate(true), Some(&40));
        assert_eq!(edit.candidate(false), Some(&10));
        edit.replace(7, 0, 0.);
        assert_eq!(edit.candidate(true), None);
        assert_eq!(edit.candidate(false), Some(&20));
    }

    #[test]
    fn wheel_ticks_coalesce_until_restore_or_explicit_end() {
        let key = WHEEL_KEY | 1;
        let entry = History::default().record(key, 0, 1., false);
        let second = entry.history.record(key, 1, 1.2, false);
        assert_eq!(second.command, NONE);
        let restored = second.history.record(key, 2, 1.3, true);
        assert_eq!(restored.command, REMOVE);
        assert_eq!(restored.history.count, 0);
        let end = end_wheel(second.history);
        assert_eq!(end.record(key, 2, 1.3, false).history.count, 2);
    }

    #[test]
    fn branching_after_undo_discards_redo_even_with_same_control() {
        let history = History::default()
            .record(1, 0, 2., false)
            .history
            .record(2, 1, 2.1, false)
            .history;
        let undo = history.step(false);
        assert_eq!(undo.index, 1);
        assert_eq!(undo.history.step(true).index, 1);
        let edit = undo.history.record(2, 3, 2.2, false);
        assert_eq!(edit.command, INSERT);
        assert_eq!(edit.index, 1);
        assert_eq!(edit.history.step(true).command, NONE);
    }
}
