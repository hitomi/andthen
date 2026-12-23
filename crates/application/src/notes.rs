//! Each open library has one draft book. The application owns decisions
//! about edits, retries, autosave and recovery. Store writes and callbacks
//! run with no draft lock held, including when navigation triggers a flush.
mod live;
pub(crate) use live::Hub;
#[cfg(test)]
pub(crate) use live::create;
pub use live::{DesktopNoteEvent, DesktopNotes};
mod store;
use crate::{
    content::ContentRef, content::Selection, workspace::Application, workspace::tasks::Error,
    workspace::tasks::State, workspace::tasks::Subscription,
};
use andthen_core::browse::drafts::{DraftBook, Effect, NoteResult};
use serde::Deserialize;
use std::{borrow::Cow, sync::Arc};
pub(crate) use store::create_note;
use uuid::Uuid;

#[cfg(test)]
pub(crate) fn save_note(store: &andthen_storage::live::Live, text: &str) -> Result<(), i32> {
    create(store, text).map(|_| ())
}

/// An explicit note save belongs to one immutable preview revision. Keep its
/// subscription so a retry here or in Pending cannot create a second note.
#[derive(Clone)]
pub struct Save(std::rc::Rc<Subscription>);

impl Save {
    pub(crate) fn same_observer(&self, other: &Self) -> bool {
        std::rc::Rc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn submit(
        app: &Application,
        previous: Option<&Self>,
        input: impl FnOnce() -> Result<Selection, Error>,
    ) -> Result<Self, Error> {
        if let Some(old) = previous {
            match old.0.snapshot()?.state {
                State::PendingSave(_) => {
                    let pending = app
                        .tasks
                        .pending()
                        .into_iter()
                        .find(|p| p.execution() == Some(old.0.id()))
                        .ok_or(Error::Stale)?;
                    let retry = app.tasks.retry(pending)?.ok_or(Error::Invalid)?;
                    return Ok(Self(std::rc::Rc::new(retry)));
                }
                State::Running => return Err(Error::Duplicate),
                State::CommittedUnavailable(_) => return Ok(old.clone()),
                State::Complete(items) if items.single().is_some_and(|n| n.writable_note()) => {
                    return Ok(old.clone());
                }
                // Failure before freeze, cancellation, or explicit abandonment.
                _ => (),
            }
        }
        app.save_selection(input()?)
            .map(|s| Self(std::rc::Rc::new(s)))
    }

    pub async fn receipt(&self) -> Result<ContentRef, Error> {
        if matches!(self.0.snapshot()?.state, State::CommittedUnavailable(_)) {
            self.0.read_again()?.await;
        }
        let results = self.0.results().await?;
        match results.single() {
            Some(note) if note.deleted() => Err(Error::Deleted),
            Some(note) if note.valid() && note.writable_note() => Ok(note.reference()),
            _ => Err(Error::Stale),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Validate,
    Load,
    Write,
    SaveCopy,
    Schedule,
    Revert,
    Saved,
    Keep,
    Alert,
    Relink,
    Detach,
    Changed,
    OpenCopy,
}

pub enum Reply {
    Skip,
    Loaded(i64, String),
    Ok,
    Missing,
    Failed(String),
}

pub trait Port {
    fn perform(
        &mut self,
        id: Uuid,
        revision: u64,
        action: Action,
        text: &str,
        delay_ms: u32,
    ) -> Reply;
}

pub struct Notes<'a, P> {
    pub book: &'a DraftBook,
    pub focus: Option<Uuid>,
    pub port: P,
}

impl<P: Port> Notes<'_, P> {
    fn emit(&mut self, id: Uuid, revision: u64, action: Action, text: &str) {
        self.port.perform(id, revision, action, text, 0);
    }

    pub fn edit(&mut self, id: Uuid, base: Option<&str>, text: &str, exact: bool) {
        self.edit_shared(id, None, base.map(Arc::from), text.into(), exact)
    }

    fn edit_shared(
        &mut self,
        id: Uuid,
        displayed: Option<i64>,
        base: Option<Arc<str>>,
        text: Arc<str>,
        exact: bool,
    ) {
        // A delayed editor callback for a deleted or retyped row cannot
        // manufacture a new draft. Once attached, its own baseline wins.
        let (version, base) = if let Some(note) = self.book.note(id) {
            (note.version, base.unwrap_or_default())
        } else {
            let lookup = if base.is_some() {
                Action::Validate
            } else {
                Action::Load
            };
            match self.port.perform(id, 0, lookup, "", 0) {
                Reply::Loaded(version, value) => (
                    displayed.unwrap_or(version),
                    base.unwrap_or_else(|| value.into()),
                ),
                Reply::Failed(reason) => return self.emit(id, 0, Action::Alert, &reason),
                _ => return,
            }
        };

        let mut result = self
            .book
            .edit(id, version, base.clone(), text.clone(), exact);
        if matches!(result, Some((Effect::FlushFirst, ..))) {
            if !self.write(id, false, true) {
                return;
            }
            result = self.book.edit(id, version, base, text.clone(), exact);
        }
        match result {
            Some((Effect::Clean, ..)) => self.emit(id, 0, Action::Revert, &text),
            Some((Effect::Pending, revision, delay)) => {
                self.port
                    .perform(id, revision, Action::Schedule, &text, delay);
            }
            _ => (),
        }
    }

    pub fn flush(&mut self, only: Option<Uuid>) {
        if let Some(id) = only {
            self.write(id, false, false);
        } else {
            for id in self.book.pending() {
                self.write(id, false, false);
            }
        }
    }

    pub fn copy(&mut self, id: Uuid) {
        self.write(id, true, true);
    }

    fn write(&mut self, id: Uuid, copy: bool, alert: bool) -> bool {
        let Some(draft) = self.book.reserve(id) else {
            return false;
        };
        let action = if copy {
            Action::SaveCopy
        } else {
            Action::Write
        };
        let reply = self
            .port
            .perform(id, draft.revision, action, &draft.text, 0);
        let result = match &reply {
            Reply::Ok if copy => NoteResult::Copied { original: true },
            Reply::Missing if copy => NoteResult::Copied { original: false },
            Reply::Ok => NoteResult::Saved,
            Reply::Failed(message) => NoteResult::Failed(message),
            _ => return false,
        };
        self.finish(id, draft.revision, result, alert)
    }

    pub fn finish(&mut self, id: Uuid, revision: u64, result: NoteResult<'_>, alert: bool) -> bool {
        let failure = if let NoteResult::Failed(reason) = &result {
            *reason
        } else {
            ""
        };
        // The finish transition retires the draft. Hold just its shared text
        // until the book confirms this is the winning revision.
        let committed = if matches!(result, NoteResult::Saved) {
            self.book.note(id).filter(|n| n.revision == revision)
        } else {
            None
        };
        let action = match self.book.finish(id, revision, result) {
            Effect::Clean => {
                if let Some(note) = committed
                    && let Some(library) = crate::workspace::DesktopWorkspace::library()
                {
                    if let Some(app) = crate::workspace::DesktopWorkspace::application() {
                        app.pins
                            .borrow()
                            .note_committed(id.as_bytes(), note.version);
                    }
                    library.note_saved(id, note.version, note.text);
                }
                Action::Saved
            }
            Effect::Keep => {
                self.emit(id, revision, Action::Keep, "");
                if alert || self.focus != Some(id) {
                    self.emit(id, revision, Action::Alert, failure);
                }
                return false;
            }
            Effect::Relink => Action::Relink,
            Effect::Detach => Action::Detach,
            _ => return false,
        };
        self.emit(id, revision, action, "");
        true
    }

    fn edit_change(&mut self, id: Uuid, value: &str) {
        #[derive(Deserialize)]
        struct Change<'a> {
            version: i64,
            #[serde(borrow)]
            base: Cow<'a, str>,
            #[serde(borrow)]
            text: Cow<'a, str>,
        }
        if let Ok(change) = serde_json::from_str::<Change>(value) {
            self.edit_shared(
                id,
                Some(change.version),
                Some(Arc::from(change.base.as_ref())),
                Arc::from(change.text.as_ref()),
                true,
            );
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Write {
    Stale,
    Conflict,
    Written,
    RolledBack,
}

/// Storage holds its writer lease for this entire call. A second save
/// for this note cannot enter the transaction until this lease is settled.
pub fn write(
    book: &DraftBook,
    id: Uuid,
    revision: u64,
    version: i64,
    current: &str,
    text: &str,
    commit: impl FnOnce(Option<&str>) -> bool,
) -> Write {
    let expected = match book.begin_write(id, revision, version, current, text) {
        Ok(expected) => expected,
        Err(Effect::Conflict) => return Write::Conflict,
        Err(_) => return Write::Stale,
    };
    let ok = commit(expected.as_deref());
    book.end_write(id, revision, ok);
    if ok {
        Write::Written
    } else {
        Write::RolledBack
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Store<'a> {
        book: &'a DraftBook,
        text: String,
        version: i64,
        copy: String,
        actions: Vec<Action>,
        missing: bool,
    }

    impl Port for Store<'_> {
        fn perform(
            &mut self,
            id: Uuid,
            revision: u64,
            action: Action,
            text: &str,
            delay: u32,
        ) -> Reply {
            self.actions.push(action);
            match action {
                Action::Load | Action::Validate => {
                    return Reply::Loaded(self.version, self.text.clone());
                }
                Action::Schedule => assert_eq!(delay, 550),
                Action::Write => {
                    if self.missing
                        || write(
                            self.book,
                            id,
                            revision,
                            self.version,
                            &self.text,
                            text,
                            |_| true,
                        ) != Write::Written
                    {
                        return Reply::Failed("外部更改".into());
                    }
                    self.version += i64::from(self.text != text);
                    self.text = text.into();
                }
                Action::SaveCopy => {
                    self.copy = text.into();
                    if self.missing {
                        return Reply::Missing;
                    }
                }
                _ => (),
            }
            Reply::Ok
        }
    }

    fn tasks(book: &DraftBook) -> Notes<'_, Store<'_>> {
        Notes {
            book,
            focus: None,
            port: Store {
                book,
                text: "初稿".into(),
                version: 1,
                copy: String::new(),
                actions: Vec::new(),
                missing: false,
            },
        }
    }

    #[test]
    fn delayed_editor_flushes_old_input_before_preserving_conflicting_local_draft() {
        let book = DraftBook::default();
        let id = Uuid::from_u128(1);
        let mut f = tasks(&book);
        f.edit(id, None, "贴窗", false);
        let pending = book.note(id).unwrap().revision;
        f.edit_change(
            id,
            r#"{"version":1,"base":"初稿","text":"资料库\u0000新内容"}"#,
        );
        assert_eq!(f.port.text, "贴窗");
        assert!(!f.finish(id, pending, NoteResult::Failed("obsolete"), false));
        f.flush(None);
        assert_eq!(book.orphan(None), Some(id));
        assert_eq!(book.note(id).unwrap().failure.as_deref(), Some("外部更改"));
        f.copy(id);
        assert_eq!(f.port.copy, "资料库\0新内容");
        assert_eq!(f.port.actions.last(), Some(&Action::Relink));
        assert!(book.pending().is_empty());
    }

    #[test]
    fn reserve_invalidates_old_timers_and_missing_sources_detach_only_after_copy() {
        let book = DraftBook::default();
        let id = Uuid::from_u128(1);
        let mut f = tasks(&book);
        f.edit(id, None, "新稿", false);
        let ticket = book.note(id).unwrap().revision;
        f.port.missing = true;
        f.flush(Some(id));
        assert_eq!(
            write(&book, id, ticket, 1, "初稿", "新稿", |_| panic!()),
            Write::Stale
        );
        assert_eq!(book.pending_deletion().unwrap(), [(id, true)]);
        f.copy(id);
        assert_eq!(f.port.actions.last(), Some(&Action::Detach));
        assert_eq!(f.port.copy, "新稿");
    }

    #[test]
    fn rollback_admits_retry_and_reentrant_edit_inherits_committed_baseline() {
        let book = DraftBook::default();
        let id = Uuid::from_u128(1);
        let mut f = tasks(&book);
        f.edit(id, None, "甲", false);
        let ticket = book.note(id).unwrap().revision;
        assert_eq!(
            write(&book, id, ticket, 1, "初稿", "甲", |_| false),
            Write::RolledBack
        );
        let result = write(&book, id, ticket, 1, "初稿", "甲", |expected| {
            assert_eq!(expected, Some("初稿"));
            assert_eq!(
                write(&book, id, ticket, 1, "初稿", "甲", |_| panic!()),
                Write::Stale
            );
            f.edit(id, None, "乙", false);
            true
        });
        assert_eq!(result, Write::Written);
        assert!(!f.finish(id, ticket, NoteResult::Saved, false));
        f.port.text = "甲".into();
        f.port.version = 2;
        f.flush(Some(id));
        assert_eq!(f.port.text, "乙");
        assert!(book.pending().is_empty());
    }
}
