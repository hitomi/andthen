//! A submitted queue is immutable. The UI retains its native destination
//! and localized error only. Reentrant callbacks cannot advance the cursor
//! or submit a different copy while the active delivery is speculative.
use super::*;
use std::{cell::Cell, rc::Rc};

pub struct Session {
    entries: Box<[Entry]>,
    position: Cell<Cursor>,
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

impl Session {
    fn new(entries: &[Entry]) -> Self {
        Self {
            entries: entries.into(),
            position: Cell::default(),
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

    /// Only the active queue may consume a delivery result. A skip advances
    /// only for a confirmed deletion, never for an unreadable original.
    pub(in crate::input) fn submit(
        &self,
        expected: Entry,
        skip: bool,
        owned: impl Fn() -> bool,
        send: impl FnOnce() -> Result<bool, i32>,
    ) -> Option<Result<bool, i32>> {
        let original = self.position.get();
        let mut cursor = original;
        if !owned() || !cursor.begin(&self.entries, expected, skip) {
            return None;
        }
        self.position.set(cursor);
        let result = send();
        if !owned() {
            self.position.set(original);
            return None;
        }
        let mut cursor = self.position.get();
        cursor.finish(result);
        self.position.set(cursor);
        Some(result)
    }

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
    #[test]
    fn validate_exact_plan_then_send_once_and_resume_at_second_item() {
        let queue = Session::new(&[entry(1), entry(2)]);
        let stale = Entry {
            event: [8; 16],
            ..entry(1)
        };
        assert!(
            queue
                .submit(stale, false, || true, || panic!("stale"))
                .is_none()
        );
        assert!(
            queue
                .submit(entry(1), true, || true, || panic!("first skip"))
                .is_none()
        );
        assert_eq!(
            queue.submit(entry(1), false, || true, || Ok(true)),
            Some(Ok(true))
        );
        assert_eq!(queue.current(), Some(entry(2)));
    }

    #[test]
    fn loss_of_ownership_cannot_write_or_reopen_ui() {
        let queue = Session::new(&[entry(1), entry(2)]);
        assert_eq!(
            queue.submit(entry(1), false, || false, || panic!("late write")),
            None
        );
        assert_eq!(queue.current(), Some(entry(1)));
        queue.submit(entry(1), false, || true, || Ok(true));
        let owned = Cell::new(true);
        assert_eq!(
            queue.submit(
                entry(2),
                false,
                || owned.get(),
                || {
                    owned.set(false);
                    Err(-1)
                }
            ),
            None
        );
        assert_eq!(queue.current(), Some(entry(2)));
        assert!(!queue.position.get().paused);
    }

    #[test]
    fn failed_or_ambiguous_step_never_advances_the_live_queue() {
        for (skip, result, advanced) in [
            (false, Err(-1), false),
            (true, Err(-1), false),
            (true, Ok(false), false),
            (true, Ok(true), true),
        ] {
            let queue = Session::new(&[entry(1), entry(2)]);
            queue.submit(entry(1), false, || true, || Ok(true));
            assert_eq!(
                queue.submit(entry(2), skip, || true, || result),
                Some(result)
            );
            let cursor = queue.position.get();
            assert_eq!(cursor.index, 1 + usize::from(advanced));
            assert_eq!(cursor.paused, result.is_err());
            assert!(!cursor.active);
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
        queue.submit(entry(1), false, || true, || Ok(true));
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
        let sends = Cell::new(0);
        let attempt = |entry, result| {
            session.submit(
                entry,
                false,
                || true,
                || {
                    sends.set(sends.get() + 1);
                    assert_eq!(
                        session.submit(entry, false, || true, || panic!("reentry")),
                        None
                    );
                    result
                },
            )
        };
        attempt(entry(1), Ok(true));
        assert_eq!(session.position.get().index, 1);
        assert_eq!(sends.get(), 1);
        attempt(
            Entry {
                event: [99; 16],
                ..entry(2)
            },
            Ok(true),
        );
        assert_eq!(sends.get(), 1);
        attempt(entry(2), Err(-1));
        assert_eq!(session.position.get().index, 1);
        assert!(session.position.get().paused);
        attempt(entry(2), Ok(true));
        assert_eq!(session.position.get().index, 2);
        assert!(!session.position.get().paused);
        session.submit(entry(3), true, || true, || Ok(true));
        assert_eq!(session.position.get().index, 3);
        assert_eq!(sends.get(), 3);
    }
}
