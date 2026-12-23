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
    content::{ContentRef, Results, Selection},
    workspace::tasks::{Error, State, Subscription, Tasks},
};
use andthen_core::browse::drafts::{DraftBook, Effect, NoteResult};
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
    pub(crate) fn subscription(&self) -> &Subscription {
        &self.0
    }

    pub(crate) fn same_observer(&self, other: &Self) -> bool {
        std::rc::Rc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn submit(
        tasks: &std::rc::Rc<Tasks>,
        previous: Option<&Self>,
        input: impl FnOnce() -> Result<Selection, Error>,
    ) -> Result<Self, Error> {
        if let Some(old) = previous {
            match old.0.snapshot()?.state {
                State::PendingSave(_) => {
                    let pending = tasks
                        .pending()
                        .into_iter()
                        .find(|p| p.execution() == Some(old.0.id()))
                        .ok_or(Error::Stale)?;
                    let retry = tasks.retry(pending)?.ok_or(Error::Invalid)?;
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
        tasks.save_note(input()?).map(|s| Self(std::rc::Rc::new(s)))
    }

    pub async fn receipt(&self) -> Result<ContentRef, Error> {
        if matches!(self.0.snapshot()?.state, State::CommittedUnavailable(_)) {
            self.0.read_again()?.await;
        }
        Self::reference(&self.0.results().await?)
    }

    pub(crate) fn reference(results: &Results) -> Result<ContentRef, Error> {
        match results.single() {
            Some(note) if note.deleted() => Err(Error::Deleted),
            Some(note) if note.valid() && note.writable_note() => Ok(note.reference()),
            _ => Err(Error::Stale),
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
