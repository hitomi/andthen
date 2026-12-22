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

const FLUSH: i32 = 4;
const COMMIT: i32 = 6;
const ROLLBACK: i32 = 7;
const COMPLETE: i32 = 8;
const FAILED: i32 = 9;
const RESCUE: i32 = 10;
const RESCUED: i32 = 11;
const ORPHAN: i32 = 12;
const DELETE: i32 = 13;
const DISCARD: i32 = 14;
const TAGS: i32 = 15;
const COMMENT: i32 = 16;
const DETAILS: i32 = 17;
const DETAILS_DONE: i32 = 18;
const DETAILS_DISCARD: i32 = 19;

#[repr(i32)]
#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    Stale,
    Unchanged,
    Clean,
    Pending,
    FlushFirst,
    Conflict,
    Saved,
    Keep,
    Copy,
    Relink,
    Detach,
    Found,
    AllowDelete,
    Merged,
}

#[derive(Debug)]
struct Result {
    effect: Effect,
    revision: u64,
    delay: u32,
    data: Option<Vec<u8>>,
}

impl Effect {
    fn at(self, revision: u64) -> Result {
        Result {
            effect: self,
            revision,
            delay: 0,
            data: None,
        }
    }
}

impl Result {
    fn with(mut self, bytes: Vec<u8>) -> Self {
        self.data = Some(bytes);
        self
    }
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

    fn edit<T: AsRef<str> + Into<Arc<str>>>(
        &mut self,
        id: Uuid,
        version: i64,
        base: T,
        text: T,
        exact: bool,
    ) -> Result {
        use Effect::*;
        if let Some(note) = self.notes.get(&id) {
            if note.text.as_ref() == text.as_ref() {
                return Unchanged.at(note.revision);
            }
            if exact && note.text.as_ref() != base.as_ref() {
                return FlushFirst.at(note.revision);
            }
            if note.writing.is_none() && note.expected.as_ref() == text.as_ref() {
                self.notes.remove(&id);
                return Clean.at(0);
            }
        } else if base.as_ref() == text.as_ref() {
            return Clean.at(0);
        }
        let revision = self.ticket();
        let text: Arc<str> = text.into();
        self.notes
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
        Result {
            delay: 550,
            ..Pending.at(revision)
        }
    }

    fn reserve(&mut self, id: Uuid) -> Option<NoteSnapshot> {
        let revision = self.ticket();
        let note = self.notes.get_mut(&id)?;
        // Supersede pending UI deliveries even for an unchanged body. A
        // writer already in the store may still advance the comparison base.
        note.revision = revision;
        Some(note.snapshot())
    }

    fn orphan(&self, visible: Option<Uuid>) -> Option<Uuid> {
        self.notes
            .iter()
            .filter(|(key, note)| note.failure.is_some() && Some(**key) != visible)
            .min_by_key(|(_, note)| note.revision)
            .map(|(key, _)| *key)
    }

    fn field(
        &mut self,
        id: Uuid,
        op: i32,
        revision: u64,
        base: &str,
        text: &str,
        exact: bool,
    ) -> Result {
        use Effect::*;
        match op {
            TAGS | COMMENT => {
                #[derive(serde::Deserialize)]
                struct Change {
                    base: String,
                    text: String,
                }
                let change: Change;
                let (initial, text) = if exact {
                    let Ok(c) = serde_json::from_str(text) else {
                        return Stale.at(0);
                    };
                    change = c;
                    (change.base.as_str(), change.text.as_str())
                } else {
                    (base, text)
                };
                let ticket = self.ticket();
                let fields = self.fields.entry(id).or_default();
                let slot = if op == TAGS {
                    &mut fields.tags
                } else {
                    &mut fields.comment
                };
                fields.revision = ticket;
                if base == text {
                    *slot = None;
                    if fields.comment.is_none() && fields.tags.is_none() {
                        self.fields.remove(&id);
                    }
                    return Clean.at(ticket);
                }
                if let Some(edit) = slot {
                    edit.text = text.into();
                } else {
                    *slot = Some(Edit {
                        base: initial.into(),
                        text: text.into(),
                    });
                }
                if exact {
                    Pending.at(ticket).with(text.as_bytes().to_vec())
                } else {
                    Pending.at(ticket)
                }
            }
            DETAILS => {
                let Some(f) = self.fields.get(&id) else {
                    return Stale.at(0);
                };
                let Ok(tags) = serde_json::from_str(text) else {
                    return Stale.at(0);
                };
                let changes = reconcile(f.comment.clone(), f.tags.clone(), base, tags);
                if changes.conflict {
                    return Conflict.at(f.revision);
                }
                match serde_json::to_vec(&changes) {
                    Ok(data) => Merged.at(f.revision).with(data),
                    Err(_) => Stale.at(0),
                }
            }
            DETAILS_DONE | DETAILS_DISCARD => {
                if op == DETAILS_DONE && self.fields.get(&id).is_none_or(|f| f.revision != revision)
                {
                    return Stale.at(0);
                }
                self.fields.remove(&id);
                Clean.at(revision)
            }
            _ => Stale.at(0),
        }
    }

    fn apply(
        &mut self,
        id: Uuid,
        op: i32,
        revision: u64,
        base: &str,
        text: &str,
        present: bool,
    ) -> Result {
        use Effect::*;
        match op {
            TAGS..=DETAILS_DISCARD => return self.field(id, op, revision, base, text, present),
            ORPHAN => {
                return self
                    .orphan(present.then_some(id))
                    .map(|key| {
                        Found
                            .at(self.notes[&key].revision)
                            .with(key.to_string().into_bytes())
                    })
                    .unwrap_or_else(|| Unchanged.at(0));
            }
            DELETE => {
                return match self.notes.get(&id) {
                    Some(n) if n.failure.is_some() => Conflict.at(n.revision),
                    Some(n) => FlushFirst.at(n.revision),
                    None => AllowDelete.at(0),
                };
            }
            DISCARD => {
                self.notes.remove(&id);
                return Clean.at(0);
            }
            FLUSH | RESCUE => {
                let Some(note) = self.reserve(id) else {
                    return Stale.at(0);
                };
                return if op == RESCUE {
                    Copy.at(note.revision).with(note.text.as_bytes().to_vec())
                } else {
                    Pending.at(note.revision)
                };
            }
            _ => (),
        }
        let Some(note) = self.notes.get_mut(&id) else {
            return Stale.at(0);
        };
        if matches!(op, COMMIT | ROLLBACK) {
            if note.writing.as_ref().is_none_or(|w| w.0 != revision) {
                return Stale.at(0);
            }
            let Some((_, version, value)) = note.writing.take() else {
                return Stale.at(0);
            };
            if op == COMMIT {
                note.expected = value;
                note.version = version;
            }
            return if revision != note.revision {
                Stale.at(0)
            } else {
                Saved.at(revision)
            };
        }
        if note.revision != revision {
            return Stale.at(0);
        }
        match op {
            COMPLETE if note.writing.is_none() && note.expected == note.text => {
                self.notes.remove(&id);
                Clean.at(revision)
            }
            FAILED => {
                note.failure = Some(Arc::from(text));
                Keep.at(revision)
            }
            RESCUED if note.writing.is_none() => {
                self.notes.remove(&id);
                if present {
                    Relink.at(revision)
                } else {
                    Detach.at(revision)
                }
            }
            _ => Stale.at(0),
        }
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

    pub fn edit_inspector(&self, id: Uuid, tags: bool, saved: &str, change: &str) -> Effect {
        let Ok(mut book) = self.0.lock() else {
            return Effect::Stale;
        };
        book.field(
            id,
            if tags { TAGS } else { COMMENT },
            0,
            saved,
            change,
            true,
        )
        .effect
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
        if let Ok(mut book) = self.0.lock() {
            book.field(id, DETAILS_DONE, revision, "", "", false);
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
        if let Ok(mut book) = self.0.lock() {
            book.apply(
                id,
                if committed { COMMIT } else { ROLLBACK },
                revision,
                "",
                "",
                false,
            );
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
        self.0.lock().ok()?.orphan(visible)
    }

    pub fn reserve(&self, id: Uuid) -> Option<NoteSnapshot> {
        self.0.lock().ok()?.reserve(id)
    }

    pub fn edit<T: AsRef<str> + Into<Arc<str>>>(
        &self,
        id: Uuid,
        version: i64,
        base: T,
        text: T,
        exact: bool,
    ) -> Option<(Effect, u64, u32)> {
        let result = self.0.lock().ok()?.edit(id, version, base, text, exact);
        Some((result.effect, result.revision, result.delay))
    }

    pub fn finish(&self, id: Uuid, revision: u64, result: NoteResult<'_>) -> Effect {
        let (op, text, present) = match result {
            NoteResult::Saved => (COMPLETE, "", false),
            NoteResult::Failed(message) => (FAILED, message, false),
            NoteResult::Copied { original } => (RESCUED, "", original),
        };
        self.0
            .lock()
            .map(|mut book| book.apply(id, op, revision, "", text, present).effect)
            .unwrap_or(Effect::Stale)
    }
}

#[cfg(test)]
mod tests {
    use super::{Book, Effect::*, *};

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
        let mut book = Book::default();
        let id = Uuid::from_u128(1);
        let a = book.edit(id, 1, "初稿", "甲", true);
        assert_eq!(a.delay, 550);
        let write = book
            .notes
            .get_mut(&id)
            .unwrap()
            .begin_write(a.revision, 1, "初稿", "甲")
            .unwrap();
        assert_eq!(write.as_deref(), Some("初稿"));
        let b = book.edit(id, 1, "甲", "乙", true);
        assert_eq!(
            book.apply(id, COMMIT, a.revision, "", "", false).effect,
            Stale
        );
        assert_eq!(
            book.apply(id, COMPLETE, a.revision, "", "", false).effect,
            Stale
        );
        let next = book
            .notes
            .get_mut(&id)
            .unwrap()
            .begin_write(b.revision, 2, "甲", "乙")
            .unwrap();
        assert_eq!(next.as_deref(), Some("甲"));
        book.apply(id, COMMIT, b.revision, "", "", false);
        assert_eq!(
            book.apply(id, COMPLETE, b.revision, "", "", false).effect,
            Clean
        );
        assert!(book.notes.is_empty());
    }

    #[test]
    fn stale_window_or_failed_write_never_overwrites_a_newer_source() {
        let mut book = Book::default();
        let id = Uuid::from_u128(2);
        let scheduled = book.edit(id, 1, "é", "甲", true);
        assert_eq!(book.edit(id, 1, "é", "乙", true).effect, FlushFirst);
        let flush = book.apply(id, FLUSH, 0, "", "", false);
        let note = book.notes.get_mut(&id).unwrap();
        assert_eq!(
            note.begin_write(scheduled.revision, 1, "é", "甲"),
            Err(Stale)
        );
        assert!(
            note.begin_write(flush.revision, 1, "é", "甲")
                .unwrap()
                .is_some()
        );
        book.apply(id, ROLLBACK, flush.revision, "", "", false);
        let note = book.notes.get_mut(&id).unwrap();
        assert_eq!(
            note.begin_write(flush.revision, 1, "e\u{301}", "甲"),
            Err(Conflict)
        );
        assert_eq!(
            note.begin_write(flush.revision, 3, "é", "甲"),
            Err(Conflict)
        );
        book.apply(id, FAILED, flush.revision, "", "", false);
        assert_eq!(book.apply(id, DELETE, 0, "", "", false).effect, Conflict);
        assert_eq!(book.apply(id, ORPHAN, 0, "", "", true).effect, Unchanged);
        assert_eq!(book.apply(id, ORPHAN, 0, "", "", false).effect, Found);
        let recovery = book.apply(id, RESCUE, 0, "", "", false);
        assert_eq!(recovery.data.unwrap(), "甲".as_bytes());
        book.edit(id, 1, "甲", "甲\0修订", true);
        assert_eq!(
            book.apply(id, RESCUED, recovery.revision, "", "", false)
                .effect,
            Stale
        );
        let copy = book.apply(id, RESCUE, 0, "", "", false);
        assert_eq!(copy.data.unwrap(), "甲\0修订".as_bytes());
        assert_eq!(
            book.apply(id, RESCUED, copy.revision, "", "", false).effect,
            Detach
        );
        assert_eq!(book.apply(id, DELETE, 0, "", "", false).effect, AllowDelete);
    }

    #[test]
    fn inspector_uses_the_displayed_base_and_clears_only_the_committed_fields() {
        let mut book = Book::default();
        let id = Uuid::from_u128(3);
        book.apply(
            id,
            COMMENT,
            0,
            "other edit",
            r#"{"base":"original","text":"mine"}"#,
            true,
        );
        book.apply(id, TAGS, 0, "A", "B", false);
        assert_eq!(
            book.apply(id, DETAILS, 0, "other edit", r#"["A","C"]"#, false)
                .effect,
            Conflict
        );
        let save = book.apply(id, DETAILS, 0, "original", r#"["A","C"]"#, false);
        let fields: serde_json::Value = serde_json::from_slice(&save.data.unwrap()).unwrap();
        assert_eq!(fields["tags"], serde_json::json!(["B", "C"]));
        assert_eq!(fields["comment"], "mine");
        book.apply(id, COMMENT, 0, "mine", "newer", false);
        assert_eq!(
            book.apply(id, DETAILS_DONE, save.revision, "", "", false)
                .effect,
            Stale
        );
        assert!(book.fields.contains_key(&id));
    }
}
