//! Resolve the focused record from the immutable page. Never decode a full
//! catalog row for a gallery toolbar or to refresh an unrelated panel.
use super::{Card, Frame, Id, Library, Title};
use crate::workspace::DesktopWorkspace;
use andthen_core::browse::drafts::DraftBook;
use serde::Deserialize;
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};
use uuid::Uuid;

#[derive(Default, Clone)]
pub struct Detail {
    pub hits: Vec<andthen_storage::content::Hit>,
    pub version: i64,
    pub id: String,
    pub text: Arc<str>,
    pub ocr: Arc<str>,
    pub tags: Arc<str>,
    pub comment: Arc<str>,
    pub issue: Arc<str>,
    edit_tags: Arc<str>,
    url: Option<Arc<str>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Body {
    id: Uuid,
    version: i64,
    #[serde(default)]
    text: String,
    ocr: Option<String>,
    url: Option<String>,
    comment: String,
    tags: Vec<String>,
    #[serde(default)]
    file_paths: Vec<String>,
}

impl Body {
    fn detail(self, text: Arc<str>) -> Detail {
        Detail {
            version: self.version,
            id: self.id.hyphenated().to_string().to_ascii_uppercase(),
            text,
            ocr: self.ocr.unwrap_or_default().into(),
            tags: self.tags.join(" · ").into(),
            edit_tags: self.tags.join("，").into(),
            url: self.url.map(Into::into),
            comment: self.comment.into(),
            ..Default::default()
        }
    }

    fn read(card: &Card) -> Option<Detail> {
        let mut body: Self = serde_json::from_slice(&card.payload.body).ok()?;
        if body.id.as_bytes() != &card.key || body.version != card.version {
            return None;
        }
        // A file clipboard's text fallback can include full paths. Show all
        // basenames in the detail pane, even when the list title was cut off.
        let text = if body.file_paths.is_empty() {
            std::mem::take(&mut body.text)
        } else {
            body.file_paths
                .iter()
                .map(|path| {
                    let trimmed = path.trim_end_matches('/');
                    if trimmed.is_empty() {
                        "/"
                    } else {
                        trimmed.rsplit('/').next().unwrap_or(trimmed)
                    }
                })
                .collect::<Vec<_>>()
                .join("、")
        };
        Some(body.detail(text.into()))
    }
}

pub struct SavedNote {
    pub version: i64,
    pub title: Title,
    detail: Detail,
}

#[derive(Default)]
pub(super) struct Details {
    // Keep just the current decoded text. Saved replacements span incremental
    // pages and are discarded on a reset together with the old frame.
    active: Option<(Weak<Card>, Detail)>,
    saved: HashMap<Id, SavedNote>,
}

impl Details {
    fn saved(&self, card: &Card) -> Option<&SavedNote> {
        self.saved
            .get(&card.key)
            .filter(|n| card.kind == "note" && n.version >= card.version)
    }

    fn commit(&mut self, card: &Arc<Card>, version: i64, text: Arc<str>) -> bool {
        if card.kind != "note" || version < self.saved(card).map_or(card.version, |n| n.version) {
            return false;
        }
        let Some(mut detail) = self.resolve(card, None) else {
            return false;
        };
        let title = Title::note(&text, "");
        detail.text = text;
        detail.version = version;
        self.saved.insert(
            card.key,
            SavedNote {
                version,
                title,
                detail,
            },
        );
        self.active = None;
        true
    }

    fn resolve(&mut self, card: &Arc<Card>, book: Option<&DraftBook>) -> Option<Detail> {
        let mut detail = if let Some(note) = self.saved(card) {
            note.detail.clone()
        } else if let Some((key, detail)) = &self.active
            && key.as_ptr() == Arc::as_ptr(card)
        {
            detail.clone()
        } else {
            let detail = Body::read(card)?;
            self.active = Some((Arc::downgrade(card), detail.clone()));
            detail
        };
        if card.kind == "note"
            && let Some(draft) = book.and_then(|book| book.note(Uuid::from_bytes(card.key)))
        {
            detail.version = draft.version;
            detail.text = draft.text;
            detail.issue = draft.failure.unwrap_or_default();
        }
        Some(detail)
    }
}

impl Frame {
    pub(crate) fn lookup(&self, id: Uuid) -> Option<&Arc<Card>> {
        self.cards.get(*self.positions.get(id.as_bytes())?)
    }
}

/// Text shown in the inspector comes from the very same immutable card as
/// the selection. A missing app/URL on a selected copy stays missing.
pub struct Inspection {
    pub id: String,
    pub source: String,
    pub url: String,
    pub title: Option<Title>,
    pub recognition: Option<(&'static str, Option<String>)>,
    pub selected: String,
    pub manual: bool,
    pub filtered: bool,
    pub dirty: bool,
    pub tags: String,
    pub comment: String,
    pub ocr: Arc<str>,
}

impl Library {
    fn selected<'a>(&self, frame: &'a Frame) -> Option<&'a Arc<Card>> {
        let navigation = self.state.borrow();
        let selection = navigation.selection();
        let focus = selection.focus?;
        if selection.chosen != [focus] {
            return None;
        }
        frame.lookup(focus)
    }

    pub fn active_card(&self) -> Option<Arc<Card>> {
        self.selected(self.frame()?.as_ref()).cloned()
    }

    pub(super) fn note_version(&self, card: &Card) -> Option<i64> {
        (card.kind == "note").then(|| {
            self.details
                .borrow()
                .saved(card)
                .map_or(card.version, |saved| saved.version)
        })
    }

    pub(super) fn saved_text(&self, card: &Card) -> Option<Arc<str>> {
        self.details
            .borrow()
            .saved(card)
            .map(|saved| saved.detail.text.clone())
    }

    pub(crate) fn choose_event(
        &self,
        id: Uuid,
        copy: Option<andthen_core::browse::navigation::CopyRef>,
    ) {
        self.state.borrow_mut().set_copy(id, copy);
    }

    pub fn inspection(&self, book: Option<&DraftBook>) -> Option<Inspection> {
        let card = self.active_card()?;
        let detail = self.details.borrow_mut().resolve(&card, None)?;
        let key = Uuid::from_bytes(card.key);
        let nav = self.state.borrow();
        let copy = nav.copy_for(&key);
        let (source, url, selected) = if let Some(event) = copy {
            (
                event.app.clone().unwrap_or_default(),
                event.url.clone().unwrap_or_default(),
                event.event.to_string().to_ascii_uppercase(),
            )
        } else if let Some(bytes) = &card.payload.copy {
            #[derive(Deserialize)]
            struct Choice {
                id: Uuid,
                app: Option<String>,
                url: Option<String>,
            }
            let event: Choice = serde_json::from_slice(bytes).ok()?;
            (
                event.app.unwrap_or_default(),
                event.url.unwrap_or_default(),
                event.id.to_string().to_ascii_uppercase(),
            )
        } else {
            (
                card.subtitle.clone(),
                detail.url.as_deref().unwrap_or_default().to_owned(),
                String::new(),
            )
        };
        let draft = book.and_then(|book| book.inspector(key));
        let dirty = draft.is_some();
        let (tags, comment) = draft.unwrap_or_default();
        let title = (card.kind != "clipboard").then(|| {
            let state = self.details.borrow();
            state.saved(&card).map_or(&card.title, |n| &n.title).clone()
        });
        // The native adapter installs the availability of Vision before
        // publishing the first inspector snapshot.
        let recognition = if card.picture {
            DesktopWorkspace::application().and_then(|app| {
                if !std::ptr::eq(self, app.library.as_ref()) {
                    return None;
                }
                app.images(false)
                    .try_borrow()
                    .ok()?
                    .inspection(&card, self.copy_id(&card))
            })
        } else {
            None
        };
        Some(Inspection {
            title,
            recognition,
            id: card.id.clone(),
            source,
            url,
            selected,
            manual: copy.is_some(),
            filtered: self.event_filter(),
            dirty,
            tags: tags.unwrap_or_else(|| detail.edit_tags.to_string()),
            comment: comment.unwrap_or_else(|| detail.comment.to_string()),
            ocr: detail.ocr,
        })
    }

    /// The GPUI snapshot takes immutable text handles, never a native model
    /// pointer. Only the active document can hide its own conflict notice.
    pub fn detail(
        &self,
        section: &str,
        book: Option<&DraftBook>,
        loading: bool,
    ) -> (Option<Detail>, Option<String>) {
        let frame = self.frame();
        let active = frame.as_ref().and_then(|f| self.selected(f));
        let orphan = if section == "notes" && !loading {
            let visible = active
                .filter(|c| c.kind == "note")
                .map(|c| Uuid::from_bytes(c.key));
            book.and_then(|b| b.orphan(visible))
                .map(|id| id.to_string().to_ascii_uppercase())
        } else {
            None
        };
        let mut state = self.details.borrow_mut();
        let result = match active {
            None => {
                state.active = None;
                None
            }
            Some(card)
                if card.kind == "conversation"
                    || matches!(section, "library" | "favorites" | "images") =>
            {
                if state
                    .active
                    .as_ref()
                    .is_some_and(|(old, _)| old.as_ptr() != Arc::as_ptr(card))
                {
                    state.active = None;
                }
                Some(Detail {
                    id: card.id.clone(),
                    ..Default::default()
                })
            }
            Some(card) => state.resolve(card, book),
        };
        let mut result = result;
        if let (Some(detail), Some(frame), Some(card)) = (&mut result, frame.as_ref(), active) {
            detail.hits = frame.hits(&card.key).to_vec();
        }
        (result, orphan)
    }

    /// Resolve a just-committed draft from the shared book on the library
    /// thread before refreshing any visible card.
    pub(crate) fn note_saved(&self, id: Uuid, version: i64, text: Arc<str>) {
        let Some(frame) = self.frame() else { return };
        let Some(card) = frame.lookup(id) else { return };
        if self.details.borrow_mut().commit(card, version, text) {
            self.rows.borrow_mut().dirty = true;
        }
    }

    /// Produce replacement rows only when the frame, a saved note or one
    /// of the native transient sources changed. No stored body is decoded.
    pub fn rows<T>(
        &self,
        draft_row: impl FnMut(DraftRow) -> T,
        mut card_row: impl FnMut(&Card, Option<&SavedNote>, Option<&str>) -> T,
    ) -> (Option<Vec<T>>, bool) {
        let frame = self.frame();
        let mut view = self.rows.borrow_mut();
        let navigation = self.state.borrow();
        let revision = if self.section() == "conversations" {
            DesktopWorkspace::conversations().map(|dir| dir.revision())
        } else {
            None
        };
        let changed_directory = view.draft_revision != revision;
        let drafts = (changed_directory || view.dirty).then(|| self.listed_drafts());
        // A new, sent or discarded draft can move the focused ID between
        // volatile and stored rows. A title-only change must not launch SQL.
        let reconcile = changed_directory
            && view.draft_revision.is_some()
            && revision.is_some()
            && !view.dirty
            && !navigation.running()
            && drafts.as_ref().is_some_and(|ids| *ids != view.drafts);
        view.draft_revision = revision;
        if !view.update(frame.as_ref(), drafts, navigation.source_version()) {
            return (None, false);
        }
        let mut rows =
            Vec::with_capacity(view.drafts.len() + frame.as_ref().map_or(0, |f| f.cards.len()));
        if let Some(directory) = DesktopWorkspace::conversations() {
            rows.extend(
                view.drafts
                    .iter()
                    .filter_map(|&id| directory.draft_row(id))
                    .map(draft_row),
            );
        }
        if let Some(frame) = frame {
            let state = self.details.borrow();
            rows.extend(frame.cards.iter().map(|card| {
                let source = navigation
                    .copy_for(Uuid::from_bytes_ref(&card.key))
                    .filter(|_| card.kind == "clipboard")
                    .map(|c| c.app.as_deref().unwrap_or_default());
                card_row(card, state.saved(card), source)
            }));
        }
        (Some(rows), reconcile)
    }
}

pub struct DraftRow {
    pub id: String,
    pub title: String,
    pub text: String,
    pub day: String,
}

#[derive(Default)]
pub(super) struct Rows {
    frame: Option<Weak<Frame>>,
    drafts: Vec<Uuid>,
    draft_revision: Option<u64>,
    source_version: u64,
    pub(super) dirty: bool,
}
impl Rows {
    fn update(
        &mut self,
        frame: Option<&Arc<Frame>>,
        drafts: Option<Vec<Uuid>>,
        source_version: u64,
    ) -> bool {
        let changed = self.dirty
            || drafts.is_some()
            || self.source_version != source_version
            || self.frame.as_ref().map(Weak::as_ptr) != frame.map(Arc::as_ptr);
        if changed {
            self.dirty = false;
            self.frame = frame.map(Arc::downgrade);
            if let Some(drafts) = drafts {
                self.drafts = drafts;
            }
            self.source_version = source_version;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use andthen_core::browse::drafts::NoteResult;

    fn card(kind: &str, text: &str, paths: &[&str]) -> Arc<Card> {
        let id = Uuid::from_u128(12);
        let mut data = super::super::catalog::Payload::default();
        data.body = serde_json::to_vec(&serde_json::json!({
            "id": id, "text": text, "title":"Title", "version": 2,
            "tags": ["今", "明"], "comment": "memo", "filePaths":paths
        }))
        .unwrap();
        Arc::new(Card {
            key: id.into_bytes(),
            id: id.to_string().to_ascii_uppercase(),
            kind: kind.into(),
            title: Title::Untitled,
            subtitle: String::new(),
            favorite: false,
            version: 2,
            picture: false,
            files: !paths.is_empty(),
            offline: false,
            video: false,
            day: String::new(),
            time: String::new(),
            thumbnail: None,
            payload: data,
        })
    }

    #[test]
    fn selected_body_is_shared_and_file_caption_omits_parent_paths() {
        let item = card(
            "clipboard",
            "/folder/secret",
            &["/folder/a", "/b", "/c", "/d"],
        );
        let mut details = Details::default();
        let first = details.resolve(&item, None).unwrap();
        let second = details.resolve(&item, None).unwrap();
        assert_eq!(first.text.as_ref(), "a、b、c、d");
        assert_eq!(first.tags.as_ref(), "今 · 明");
        assert!(Arc::ptr_eq(&first.text, &second.text));
        // A replacement with the same ID and version still invalidates the cache.
        let replacement = card("clipboard", "updated", &[]);
        assert_eq!(
            details.resolve(&replacement, None).unwrap().text.as_ref(),
            "updated"
        );
    }

    #[test]
    fn frame_refresh_keeps_only_the_last_transient_updates() {
        let frame = Arc::new(Frame::default());
        let mut rows = Rows::default();
        let draft = Uuid::from_u128(5);
        let drafts = vec![draft];
        assert!(rows.update(Some(&frame), Some(drafts), 4));
        assert!(!rows.update(Some(&frame), None, 4));
        let next = Arc::new(Frame::default());
        assert!(rows.update(Some(&next), None, 4));
        assert_eq!(rows.drafts, [draft]);
        assert!(rows.update(Some(&next), None, 5));
        rows.dirty = true;
        assert!(rows.update(Some(&next), None, 5));
        assert!(!rows.update(Some(&next), None, 5));
        assert!(rows.update(None, Some(vec![]), 6));
        assert!(rows.drafts.is_empty() && rows.source_version == 6);
    }

    #[test]
    fn draft_wins_over_saved_and_stale_commit_cannot_replace_text() {
        let item = card("note", "base", &[]);
        let key = Uuid::from_bytes(item.key);
        let mut state = Details::default();
        let text: Arc<str> = "committed".into();
        assert!(state.commit(&item, 3, text.clone()));
        assert!(Arc::ptr_eq(
            &state.resolve(&item, None).unwrap().text,
            &text
        ));
        assert!(!state.commit(&item, 2, "stale".into()));
        let book = DraftBook::default();
        let (_, revision, _) = book.edit(key, 1, "committed", "草稿", true).unwrap();
        book.finish(key, revision, NoteResult::Failed("conflict"));
        let current = state.resolve(&item, Some(&book)).unwrap();
        assert_eq!(current.text.as_ref(), "草稿");
        assert_eq!(current.issue.as_ref(), "conflict");
        assert_eq!(
            state.saved(&item).unwrap().title,
            Title::Text("committed".into())
        );
        assert_eq!(
            state.resolve(&item, None).unwrap().text.as_ref(),
            "committed"
        );
    }
}
