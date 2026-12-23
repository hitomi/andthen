//! One book per open library. A revision names one immutable edit, not a row.
//! The store adapter serializes WRITE → COMMIT/ROLLBACK under its own lock.
//! It never holds a borrow into this book while touching the database. New
//! keystrokes may arrive during a write and inherit its committed baseline.
use super::workflow::{Edit, reconcile};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    Stale,
    Unchanged,
    Clean,
    Pending,
    FlushFirst,
    Conflict,
    Keep,
    Relink,
    Detach,
}

pub enum InspectorField {
    Tags,
    Comment,
}

struct Note {
    version: i64,
    revision: u64,
    expected: Arc<str>,
    text: Arc<str>,
    writing: Option<(u64, i64, Arc<str>)>,
    failure: Option<Arc<str>>,
}

#[derive(Default)]
struct Fields {
    revision: u64,
    tags: Option<Edit>,
    comment: Option<Edit>,
}

#[derive(Default)]
struct Book {
    revision: u64,
    notes: HashMap<Uuid, Note>,
    fields: HashMap<Uuid, Fields>,
}

impl Book {
    fn ticket(&mut self) -> u64 {
        self.revision = self.revision.wrapping_add(1).max(1);
        self.revision
    }
}

#[derive(Default, Clone)]
pub struct DraftBook(Arc<Mutex<Book>>);

/// Shares the immutable value while the adapter is outside the lock.
pub struct NoteSnapshot {
    /// Persisted content version. Independent from the local edit ticket.
    pub version: i64,
    pub revision: u64,
    pub text: Arc<str>,
    pub failure: Option<Arc<str>>,
}

impl Note {
    fn begin_write(
        &mut self,
        revision: u64,
        version: i64,
        base: &str,
        text: &str,
    ) -> std::result::Result<Option<Arc<str>>, Effect> {
        if self.revision != revision
            || self.writing.is_some()
            || revision != 0 && self.text.as_ref() != text
        {
            return Err(Effect::Stale);
        }
        if version != self.version || base != self.expected.as_ref() {
            return Err(Effect::Conflict);
        }
        let proposed = if revision == 0 {
            Arc::from(text)
        } else {
            self.text.clone()
        };
        let next = if base == text {
            version
        } else {
            version.checked_add(1).ok_or(Effect::Conflict)?
        };
        self.writing = Some((revision, next, proposed));
        Ok((base != text).then(|| self.expected.clone()))
    }

    fn snapshot(&self) -> NoteSnapshot {
        NoteSnapshot {
            version: self.version,
            revision: self.revision,
            text: self.text.clone(),
            failure: self.failure.clone(),
        }
    }
}

pub enum NoteResult<'a> {
    Saved,
    Failed(&'a str),
    Copied { original: bool },
}

impl DraftBook {
    pub fn discard_inspectors(&self, deleted: &std::collections::HashSet<[u8; 16]>) {
        if let Ok(mut book) = self.0.lock() {
            book.fields.retain(|id, _| !deleted.contains(id.as_bytes()))
        }
    }

    /// A single revision supplies both fields, including explicit empty edits.
    pub fn inspector(&self, id: Uuid) -> Option<(Option<String>, Option<String>)> {
        let book = self.0.lock().ok()?;
        let fields = book.fields.get(&id)?;
        Some((
            fields.tags.as_ref().map(|edit| edit.text.clone()),
            fields.comment.as_ref().map(|edit| edit.text.clone()),
        ))
    }

    /// Each edit follows the text shown in the editor. Keep the first base
    /// for the comparison against the stored value at save time.
    pub fn edit_inspector(
        &self,
        id: Uuid,
        field: InspectorField,
        saved: &str,
        base: &str,
        text: &str,
    ) -> bool {
        let Ok(mut book) = self.0.lock() else {
            return false;
        };
        let revision = book.ticket();
        let fields = book.fields.entry(id).or_default();
        let slot = match field {
            InspectorField::Tags => &mut fields.tags,
            InspectorField::Comment => &mut fields.comment,
        };
        if slot.as_ref().is_some_and(|edit| edit.text != base) {
            return false;
        }
        fields.revision = revision;
        if text == saved {
            *slot = None;
            if fields.tags.is_none() && fields.comment.is_none() {
                book.fields.remove(&id);
            }
        } else if let Some(edit) = slot {
            text.clone_into(&mut edit.text);
        } else {
            *slot = Some(Edit {
                base: base.into(),
                text: text.into(),
            });
        }
        true
    }

    pub fn reconcile_inspector(
        &self,
        id: Uuid,
        comment: &str,
        tags: Vec<String>,
    ) -> Option<(u64, super::workflow::Changes)> {
        let book = self.0.lock().ok()?;
        let fields = book.fields.get(&id)?;
        Some((
            fields.revision,
            reconcile(fields.comment.clone(), fields.tags.clone(), comment, tags),
        ))
    }

    /// A failed or superseded transaction must never remove a newer edit.
    pub fn inspector_committed(&self, id: Uuid, revision: u64) {
        if let Ok(mut book) = self.0.lock()
            && book.fields.get(&id).is_some_and(|f| f.revision == revision)
        {
            book.fields.remove(&id);
        }
    }

    pub fn pending_deletion(&self) -> Option<Vec<(Uuid, bool)>> {
        Some(
            self.0
                .lock()
                .ok()?
                .notes
                .iter()
                .map(|(&id, n)| (id, n.failure.is_some()))
                .collect(),
        )
    }

    pub fn begin_write(
        &self,
        id: Uuid,
        revision: u64,
        version: i64,
        base: &str,
        text: &str,
    ) -> std::result::Result<Option<Arc<str>>, Effect> {
        self.0
            .lock()
            .map_err(|_| Effect::Stale)?
            .notes
            .get_mut(&id)
            .ok_or(Effect::Stale)?
            .begin_write(revision, version, base, text)
    }

    pub fn end_write(&self, id: Uuid, revision: u64, committed: bool) {
        let Ok(mut book) = self.0.lock() else { return };
        let Some(note) = book.notes.get_mut(&id) else {
            return;
        };
        // A newer edit may already exist. A completed write still advances
        // its baseline, but only the matching writer may release the slot.
        let Some((_, version, value)) = note.writing.take_if(|w| w.0 == revision) else {
            return;
        };
        if committed {
            note.expected = value;
            note.version = version;
        }
    }

    pub fn note(&self, id: Uuid) -> Option<NoteSnapshot> {
        self.0.lock().ok()?.notes.get(&id).map(Note::snapshot)
    }

    pub fn pending(&self) -> Vec<Uuid> {
        self.0
            .lock()
            .map(|book| book.notes.keys().copied().collect())
            .unwrap_or_default()
    }

    pub fn orphan(&self, visible: Option<Uuid>) -> Option<Uuid> {
        self.0
            .lock()
            .ok()?
            .notes
            .iter()
            .filter(|(key, note)| note.failure.is_some() && Some(**key) != visible)
            .min_by_key(|(_, note)| note.revision)
            .map(|(key, _)| *key)
    }

    pub fn reserve(&self, id: Uuid) -> Option<NoteSnapshot> {
        let mut book = self.0.lock().ok()?;
        let revision = book.ticket();
        let note = book.notes.get_mut(&id)?;
        // Supersede pending UI deliveries even for an unchanged body. A
        // writer already in the store may still advance the comparison base.
        note.revision = revision;
        Some(note.snapshot())
    }

    pub fn edit<T: AsRef<str> + Into<Arc<str>>>(
        &self,
        id: Uuid,
        version: i64,
        base: T,
        text: T,
        exact: bool,
    ) -> Option<(Effect, u64, u32)> {
        use Effect::*;
        let mut book = self.0.lock().ok()?;
        if let Some(note) = book.notes.get(&id) {
            if note.text.as_ref() == text.as_ref() {
                return Some((Unchanged, note.revision, 0));
            }
            if exact && note.text.as_ref() != base.as_ref() {
                return Some((FlushFirst, note.revision, 0));
            }
            if note.writing.is_none() && note.expected.as_ref() == text.as_ref() {
                book.notes.remove(&id);
                return Some((Clean, 0, 0));
            }
        } else if base.as_ref() == text.as_ref() {
            return Some((Clean, 0, 0));
        }
        let revision = book.ticket();
        let text: Arc<str> = text.into();
        book.notes
            .entry(id)
            .and_modify(|n| {
                n.text = text.clone();
                n.revision = revision;
            })
            .or_insert_with(|| Note {
                version,
                revision,
                expected: base.into(),
                text,
                writing: None,
                failure: None,
            });
        Some((Pending, revision, 550))
    }

    pub fn finish(&self, id: Uuid, revision: u64, result: NoteResult<'_>) -> Effect {
        use Effect::*;
        let Ok(mut book) = self.0.lock() else {
            return Stale;
        };
        let Some(note) = book.notes.get_mut(&id).filter(|n| n.revision == revision) else {
            return Stale;
        };
        match result {
            NoteResult::Saved if note.writing.is_none() && note.expected == note.text => {
                book.notes.remove(&id);
                Clean
            }
            NoteResult::Failed(message) => {
                note.failure = Some(Arc::from(message));
                Keep
            }
            NoteResult::Copied { original } if note.writing.is_none() => {
                book.notes.remove(&id);
                if original { Relink } else { Detach }
            }
            _ => Stale,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Effect::*, *};

    #[test]
    fn editor_and_book_share_the_exact_buffers_across_keystrokes() {
        let book = DraftBook::default();
        let id = Uuid::from_u128(23);
        let original: Arc<str> = "笔记".repeat(400).into();
        let first: Arc<str> = "甲".repeat(400).into();
        let second: Arc<str> = "乙".repeat(400).into();
        book.edit(id, 1, original.clone(), first.clone(), true)
            .unwrap();
        assert!(Arc::ptr_eq(&book.note(id).unwrap().text, &first));
        book.edit(id, 1, first, second.clone(), true).unwrap();
        let data = book.0.lock().unwrap();
        assert!(Arc::ptr_eq(&data.notes[&id].expected, &original));
        assert!(Arc::ptr_eq(&data.notes[&id].text, &second));
    }

    #[test]
    fn writer_advances_the_base_under_the_store_lock_but_cannot_clear_a_newer_edit() {
        let book = DraftBook::default();
        let id = Uuid::from_u128(1);
        let (_, a, delay) = book.edit(id, 1, "初稿", "甲", true).unwrap();
        assert_eq!(delay, 550);
        let write = book.begin_write(id, a, 1, "初稿", "甲").unwrap();
        assert_eq!(write.as_deref(), Some("初稿"));
        let (_, b, _) = book.edit(id, 1, "甲", "乙", true).unwrap();
        book.end_write(id, b, true);
        assert_eq!(book.begin_write(id, b, 1, "初稿", "乙"), Err(Stale));
        book.end_write(id, a, true);
        assert_eq!(book.note(id).unwrap().revision, b);
        assert_eq!(book.finish(id, a, NoteResult::Saved), Stale);
        let next = book.begin_write(id, b, 2, "甲", "乙").unwrap();
        assert_eq!(next.as_deref(), Some("甲"));
        book.end_write(id, b, true);
        assert_eq!(book.finish(id, b, NoteResult::Saved), Clean);
        assert!(book.pending().is_empty());
    }

    #[test]
    fn stale_window_or_failed_write_never_overwrites_a_newer_source() {
        let book = DraftBook::default();
        let id = Uuid::from_u128(2);
        let (_, scheduled, _) = book.edit(id, 1, "é", "甲", true).unwrap();
        assert_eq!(book.edit(id, 1, "é", "乙", true).unwrap().0, FlushFirst);
        let flush = book.reserve(id).unwrap().revision;
        assert_eq!(book.begin_write(id, scheduled, 1, "é", "甲"), Err(Stale));
        assert!(book.begin_write(id, flush, 1, "é", "甲").unwrap().is_some());
        book.end_write(id, flush, false);
        assert_eq!(
            book.begin_write(id, flush, 1, "e\u{301}", "甲"),
            Err(Conflict)
        );
        assert_eq!(book.begin_write(id, flush, 3, "é", "甲"), Err(Conflict));
        assert_eq!(book.finish(id, flush, NoteResult::Failed("失败")), Keep);
        assert_eq!(book.pending_deletion().unwrap(), [(id, true)]);
        assert_eq!(book.orphan(Some(id)), None);
        assert_eq!(book.orphan(None), Some(id));
        let recovery = book.reserve(id).unwrap();
        assert_eq!(&*recovery.text, "甲");
        book.edit(id, 1, "甲", "甲\0修订", true).unwrap();
        let copied = NoteResult::Copied { original: false };
        assert_eq!(book.finish(id, recovery.revision, copied), Stale);
        let copy = book.reserve(id).unwrap();
        assert_eq!(&*copy.text, "甲\0修订");
        assert_eq!(
            book.finish(id, copy.revision, NoteResult::Copied { original: false }),
            Detach
        );
        assert!(book.pending_deletion().unwrap().is_empty());
    }

    #[test]
    fn inspector_uses_the_displayed_base_and_clears_only_the_committed_fields() {
        use InspectorField::*;
        let book = DraftBook::default();
        let id = Uuid::from_u128(3);
        assert!(book.edit_inspector(id, Comment, "other edit", "original", "mine"));
        assert!(book.edit_inspector(id, Tags, "A", "A", "B"));
        let reconcile = |saved| {
            book.reconcile_inspector(id, saved, vec!["A".into(), "C".into()])
                .unwrap()
        };
        assert!(reconcile("other edit").1.conflict);
        let (revision, fields) = reconcile("original");
        assert_eq!(fields.tags.unwrap(), ["B", "C"]);
        assert_eq!(fields.comment.as_deref(), Some("mine"));
        assert!(book.edit_inspector(id, Comment, "original", "mine", "newer"));
        assert!(!book.edit_inspector(id, Comment, "original", "mine", "original"));
        book.inspector_committed(id, revision);
        assert_eq!(
            book.inspector(id),
            Some((Some("B".into()), Some("newer".into())))
        );
        let (next, changes) = reconcile("original");
        assert_eq!(changes.comment.as_deref(), Some("newer"));
        book.inspector_committed(id, next);
        assert!(book.inspector(id).is_none());
    }
}
