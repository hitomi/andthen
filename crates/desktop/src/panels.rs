//! Auxiliary windows share GPUI's event loop, without hosting a second view
//! hierarchy. A queued command is delivered to the originating panel only.
use crate::{library::Editor, overlay, qr, shell};
use andthen_application::content::Selection;
use gpui::*;
use gpui_component::input::InputEvent;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) fn send(panel: u8, op: &str, id: &str, value: &str) {
    andthen_application::dispatch(
        &crate::platform::System,
        andthen_application::Surface::Panel(panel),
        op,
        id,
        value,
    );
}

// While the history picker is key, the document or selection can change.
// Subscribe to edits rather than retaining a copy of the field (e.g. a key).
pub(super) const OVERLAY_TOKEN: u64 = 1 << 61;
pub(super) const SETTINGS_TOKEN: u64 = 1 << 62;
pub(super) struct PasteTarget {
    field: EntityId,
    document: String,
    selection: (std::ops::Range<usize>, bool),
    token: u64,
    edited: std::rc::Rc<std::cell::Cell<bool>>,
    _subscription: Subscription,
}

impl PasteTarget {
    pub(crate) fn matches(&self, token: u64) -> bool {
        token == self.token
    }
    pub(super) fn capture<T: 'static>(
        slot: &mut Option<Self>,
        field: &Editor,
        namespace: u64,
        document: String,
        cx: &mut Context<T>,
    ) -> Option<u64> {
        let (field_id, mut ranges, composing) = match field {
            Editor::Input(f) => (
                f.entity_id(),
                f.read(cx).selections(),
                f.read(cx).is_composing(),
            ),
            Editor::Area(f) => (
                f.entity_id(),
                f.read(cx).selections(),
                f.read(cx).is_composing(),
            ),
        };
        if composing || ranges.len() != 1 {
            *slot = None;
            return None;
        }
        let selection = ranges.remove(0);
        if let Some(old) = slot
            && old.field == field_id
            && old.document == document
            && old.selection == selection
            && !old.edited.get()
        {
            return Some(old.token);
        }
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let token = namespace | NEXT.fetch_add(1, Ordering::Relaxed);
        let edited = std::rc::Rc::new(std::cell::Cell::new(false));
        let dirty = edited.clone();
        let changed = move |event: &InputEvent| {
            if matches!(event, InputEvent::Change) {
                dirty.set(true);
            }
        };
        let subscription = match field {
            Editor::Input(f) => cx.subscribe(f, move |_, _, e, _| changed(e)),
            Editor::Area(f) => cx.subscribe(f, move |_, _, e, _| changed(e)),
        };
        *slot = Some(Self {
            field: field_id,
            document,
            selection,
            token,
            edited,
            _subscription: subscription,
        });
        Some(token)
    }
}

// Native focus is insufficient in a GPUI window. Both platforms also pin the
// field, selection and document identity before a history picker takes focus.
#[derive(Clone, Copy)]
pub(crate) enum PasteOwner {
    Library,
    Settings,
    Overlay(u64),
    Qr,
}

impl PasteOwner {
    pub(crate) fn capture(self, qr_token: Option<u64>, cx: &mut App) -> Option<u64> {
        match self {
            Self::Library => {
                shell::with_library(cx, |view, w, cx| view.paste_target(w, cx)).flatten()
            }
            Self::Settings => shell::settings_paste(None, cx),
            Self::Overlay(id) => overlay::target(id, cx),
            Self::Qr => qr_token,
        }
    }
    pub(crate) fn insert(self, token: u64, input: &Selection, cx: &mut App) -> bool {
        let Some(text) = input.single().and_then(|item| item.text()) else {
            return false;
        };
        match self {
            Self::Library => shell::with_library(cx, |view, w, cx| view.paste(token, text, w, cx))
                .unwrap_or(false),
            Self::Settings => shell::settings_paste(Some((token, text)), cx) == Some(token),
            Self::Overlay(_) => token & OVERLAY_TOKEN != 0 && overlay::paste(token, text, cx),
            Self::Qr => qr::paste_selection(token, input, cx),
        }
    }
}
