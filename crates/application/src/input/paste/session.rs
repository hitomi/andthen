//! A submitted queue is immutable. The UI retains its native destination
//! and localized error only. Reentrant callbacks cannot advance the cursor
//! or submit a different copy while the active delivery is speculative.
use super::*;
use std::{cell::Cell, rc::Rc};

pub struct Session {
    entries: Box<[Entry]>,
    position: Cell<Cursor>,
    busy: Cell<bool>,
}

/// The queue projection owns only the current caption. An outstanding click
/// can never advance a replacement queue, even if it starts with the same row.
pub struct Progress {
    owner: std::rc::Weak<Session>,
    index: usize,
    count: usize,
    caption: Caption,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caption {
    Frame(u64),
    Removed,
    Unavailable,
}
impl Progress {
    pub fn current() -> Option<Self> {
        let workspace = crate::workspace::DesktopWorkspace::application()?;
        let queue = workspace.paste.borrow().upgrade()?;
        let session = crate::workspace::DesktopWorkspace::worker_token()?;
        let index = queue.position.get().index;
        let entry = *queue.entries.get(index)?;
        let caption = match crate::input::archive::load::caption(session, entry) {
            Ok(frame) => Caption::Frame(frame.retain()),
            Err(-14) => Caption::Removed,
            Err(_) => Caption::Unavailable,
        };
        Some(Self {
            owner: Rc::downgrade(&queue),
            index,
            count: queue.entries.len(),
            caption,
        })
    }
    pub fn live(&self) -> bool {
        let Some(queue) = self.owner.upgrade() else {
            return false;
        };
        self.index == queue.position.get().index
            && crate::workspace::DesktopWorkspace::application()
                .is_some_and(|workspace| workspace.paste.borrow().ptr_eq(&self.owner))
    }
    pub fn caption(&self) -> Caption {
        self.caption
    }
    pub fn position(&self) -> (usize, usize) {
        (self.index + 1, self.count)
    }
}
impl Drop for Progress {
    fn drop(&mut self) {
        if let Caption::Frame(id) = self.caption {
            crate::input::ClipboardFrame::retire(id);
        }
    }
}

struct Transaction<'a, H> {
    session: &'a Session,
    host: &'a H,
}
impl<H: Host> Host for Transaction<'_, H> {
    fn call(&self, op: Operation, mut cursor: Cursor) -> i32 {
        match op {
            Operation::Pause => {
                cursor.paused = true;
                self.session.position.set(cursor);
            }
            Operation::Commit => self.session.position.set(cursor),
            _ => {}
        }
        self.host.call(op, cursor)
    }
}

impl Session {
    fn new(entries: &[Entry]) -> Self {
        Self {
            entries: entries.into(),
            position: Cell::default(),
            busy: Cell::default(),
        }
    }
    /// Only pending entries can be affected. A review is advisory until
    /// the write commits, when the current cursor is checked once more.
    pub(crate) fn affected(
        &self,
        removed: &std::collections::HashSet<[u8; 16]>,
        commit: bool,
    ) -> bool {
        let mut cursor = self.position.get();
        let affected = self.entries[cursor.index..]
            .iter()
            .any(|row| removed.contains(&row.id));
        if affected && commit {
            cursor.paused = true;
            self.position.set(cursor);
        }
        affected
    }

    fn run(&self, expected: Entry, skip: bool, local: bool, host: &impl Host) {
        let cursor = self.position.get();
        let Some(&current) = self.entries.get(cursor.index) else {
            return;
        };
        if current != expected || self.busy.replace(true) {
            return;
        }
        struct Guard<'a>(&'a Cell<bool>);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.set(false)
            }
        }
        let _guard = Guard(&self.busy);
        Job {
            cursor,
            count: self.entries.len(),
            current,
            expected,
            first: cursor.index == 0,
            skip,
            local,
        }
        .run(&Transaction {
            session: self,
            host,
        });
    }
}

impl Session {
    /// The selection is frozen straight from the same browser revision
    /// that authorized it. Only the current step is needed by the AX target.
    pub(in crate::input) fn freeze(entries: &[Entry]) -> Option<Rc<Self>> {
        let app = crate::workspace::DesktopWorkspace::application()?;
        if entries.is_empty() || app.paste.borrow().upgrade().is_some() {
            return None;
        }
        let session = Rc::new(Self::new(entries));
        app.paste.replace(Rc::downgrade(&session));
        Some(session)
    }
    pub(in crate::input) fn current(&self) -> Option<Entry> {
        self.entries.get(self.position.get().index).copied()
    }
    pub(in crate::input) fn execute(
        &self,
        prepared: native::Prepared,
        skip: bool,
        local: bool,
        target: &dyn native::Destination,
    ) {
        self.run(
            prepared.entry,
            skip,
            local,
            &native::Attempt::new(prepared, target),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entry(n: u8) -> Entry {
        Entry {
            id: [n; 16],
            event: [n + 10; 16],
            version: 1,
            has_event: true,
            plain: false,
            original: false,
        }
    }
    struct Target<'a> {
        owner: &'a Session,
        sends: Cell<usize>,
        fail: Cell<bool>,
    }
    impl Host for Target<'_> {
        fn call(&self, op: Operation, _: Cursor) -> i32 {
            if op == Operation::Write {
                self.sends.set(self.sends.get() + 1);
                if self.sends.get() == 1 {
                    self.owner.run(entry(1), false, false, self);
                }
                if self.fail.get() {
                    return -1;
                }
            }
            1
        }
    }

    #[test]
    fn progress_follows_the_actual_cursor_and_disallows_replaced_sessions() {
        use crate::{
            input::{ClipboardFrame, archive::Content},
            workspace::DesktopWorkspace,
        };
        let root = std::env::temp_dir().join(format!("andthen-progress-{}", uuid::Uuid::new_v4()));
        {
            let db = andthen_storage::live::Live::open(&root, false, 4096).unwrap();
            let _desktop = DesktopWorkspace::isolated(db.clone());
            let app = DesktopWorkspace::application().unwrap();
            let id = Content {
                text: "字词",
                ..Default::default()
            }
            .publish(&db)
            .unwrap();
            let selected = Entry {
                id: uuid::Uuid::parse_str(&id).unwrap().into_bytes(),
                version: 1,
                ..Default::default()
            };
            let session = Rc::new(Session::new(&[selected, entry(2)]));
            app.paste.replace(Rc::downgrade(&session));
            let view = Progress::current().unwrap();
            assert!(view.live());
            assert_eq!(view.position(), (1, 2));
            let Caption::Frame(token) = view.caption() else {
                panic!("valid caption expected");
            };
            assert_eq!(ClipboardFrame::get(token).unwrap().text, "字词");
            session.position.set(Cursor {
                index: 1,
                ..Default::default()
            });
            assert!(!view.live());
            drop(view);
            assert!(ClipboardFrame::get(token).is_none());
            let stale = Progress::current().unwrap();
            assert_eq!(stale.caption(), Caption::Removed);
            assert!(stale.live());
            let replacement = Rc::new(Session::new(&[selected, entry(2)]));
            app.paste.replace(Rc::downgrade(&replacement));
            assert!(!stale.live());
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn removal_only_pauses_undelivered_entries_after_commit() {
        let queue = Session::new(&[entry(1), entry(2), entry(3)]);
        let host = Target {
            owner: &queue,
            sends: Cell::new(0),
            fail: Cell::new(false),
        };
        queue.run(entry(1), false, false, &host);
        assert!(!queue.affected(&[entry(1).id].into(), true));
        let later = [entry(3).id].into();
        assert!(queue.affected(&later, false));
        assert!(!queue.position.get().paused);
        assert!(queue.affected(&later, true));
        assert!(queue.position.get().paused);
        assert_eq!(queue.position.get().index, 1);
    }

    #[test]
    fn reentry_stale_event_and_retry_never_advance_the_wrong_copy() {
        let session = Session::new(&[entry(1), entry(2), entry(3)]);
        let host = Target {
            owner: &session,
            sends: Cell::new(0),
            fail: Cell::new(false),
        };
        session.run(entry(1), false, false, &host);
        assert_eq!(session.position.get().index, 1);
        assert_eq!(host.sends.get(), 1);
        session.run(
            Entry {
                event: [99; 16],
                ..entry(2)
            },
            false,
            false,
            &host,
        );
        assert_eq!(host.sends.get(), 1);
        host.fail.set(true);
        session.run(entry(2), false, false, &host);
        assert_eq!(session.position.get().index, 1);
        assert!(session.position.get().paused);
        host.fail.set(false);
        session.run(entry(2), false, false, &host);
        assert_eq!(session.position.get().index, 2);
        assert!(!session.position.get().paused);
        session.run(entry(3), true, false, &host);
        assert_eq!(session.position.get().index, 3);
        assert_eq!(host.sends.get(), 3);
    }
}
