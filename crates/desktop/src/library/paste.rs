//! The native history picker temporarily becomes key. A paste must still
//! target the same editor, document, selection and IME state when it closes.
use super::*;
use std::{
    ops::Range,
    sync::atomic::{AtomicU64, Ordering},
};

pub(crate) enum Editor {
    Input(Entity<InputState>),
    Area(Entity<TextareaState>),
}

#[derive(PartialEq)]
pub(super) struct Target {
    id: EntityId,
    document: String,
    value: SharedString,
    selection: (Range<usize>, bool),
}

impl Library {
    fn editor(&self, w: &Window, cx: &App) -> Option<Editor> {
        if let Some(panel) = &self.processing {
            return panel.read(cx).focused_input(w, cx).map(Editor::Input);
        }
        if !self.data.sheet.id.is_empty() {
            return self.sheet.read(cx).editor(w, cx).map(Editor::Input);
        }
        if self.data.filters.visible {
            return self
                .filters
                .read(cx)
                .focused_input(w, cx)
                .map(Editor::Input);
        }
        if self.data.inspector.visible {
            return self.inspector.read(cx).focused_editor(w, cx);
        }
        if self.data.preview.visible || self.data.player.visible && self.gallery() {
            return None;
        }
        if self.search.focus_handle(cx).is_focused(w) {
            return Some(Editor::Input(self.search.clone()));
        }
        match self.data.section.as_str() {
            "notes" if self.note_preview.is_none() && self.note.focus_handle(cx).is_focused(w) => {
                Some(Editor::Area(self.note.clone()))
            }
            "followUps" => self.actions.read(cx).focused_editor(w, cx),
            "conversations" => self.chat.read(cx).focused_editor(w, cx).map(Editor::Area),
            _ => None,
        }
    }

    pub(crate) fn paste_target(&mut self, w: &Window, cx: &App) -> Option<u64> {
        let editor = self.editor(w, cx)?;
        let (id, value, mut selections, composing) = match editor {
            Editor::Input(e) => (
                e.entity_id(),
                e.read(cx).value(),
                e.read(cx).selections(),
                e.read(cx).is_composing(),
            ),
            Editor::Area(e) => (
                e.entity_id(),
                e.read(cx).value(),
                e.read(cx).selections(),
                e.read(cx).is_composing(),
            ),
        };
        if composing || selections.len() != 1 {
            self.target = None;
            return None;
        }
        let target = Target {
            id,
            document: format!(
                "{}:{}:{}",
                self.data.section,
                self.data.focus,
                if self.data.sheet.id.is_empty() {
                    self.actions.read(cx).current_id()
                } else {
                    &self.data.sheet.id
                }
            ),
            value,
            selection: selections.remove(0),
        };
        if let Some((saved, key)) = &self.target
            && *saved == target
        {
            return Some(*key);
        }
        static NEXT: AtomicU64 = AtomicU64::new(1 << 63);
        let token = NEXT.fetch_add(1, Ordering::Relaxed);
        self.target = Some((target, token));
        Some(token)
    }

    pub(crate) fn paste(&mut self, token: u64, text: &str, w: &mut Window, cx: &mut App) -> bool {
        if text.is_empty() || self.paste_target(w, cx) != Some(token) {
            return false;
        }
        match self.editor(w, cx) {
            Some(Editor::Input(e)) => e.update(cx, |f, cx| f.replace(text.to_owned(), w, cx)),
            Some(Editor::Area(e)) => e.update(cx, |f, cx| f.replace(text.to_owned(), w, cx)),
            None => return false,
        }
        self.target = None;
        true
    }
}
