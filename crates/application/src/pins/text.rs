//! A detached pin retains its last visible content even if its note is
//! deleted. Each mounted editor reads the same immutable draft allocation.
//! The writer only holds this lock while cloning an Arc, never during IO.
use super::registry::Key;
use crate::workspace::DesktopWorkspace;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use unicode_segmentation::UnicodeSegmentation;
use uuid::Uuid;

#[derive(Clone)]
pub struct Body {
    pub(super) version: Option<i64>,
    pub text: Arc<str>,
    pub revision: u64,
}

impl Body {
    pub fn title(&self) -> String {
        self.text.graphemes(true).take(48).collect()
    }
}

#[derive(Default, Clone)]
pub(crate) struct Texts(Arc<Mutex<HashMap<Key, Body>>>);

impl Texts {
    pub(super) fn get(&self, pin: Key) -> Option<Body> {
        self.0.lock().ok()?.get(&pin).cloned()
    }

    pub(super) fn set_version(&self, pin: Key, version: i64) {
        if let Ok(mut entries) = self.0.lock()
            && let Some(body) = entries.get_mut(&pin)
        {
            body.version = Some(version);
        }
    }

    pub(super) fn put(&self, pin: Key, text: Arc<str>, version: Option<i64>) -> Option<bool> {
        let mut entries = self.0.lock().ok()?;
        let old = entries.get(&pin);
        let changed = old.is_none_or(|b| !Arc::ptr_eq(&text, &b.text) && text != b.text);
        let revision = old.map_or(1, |b| b.revision.wrapping_add(u64::from(changed)));
        let version = version.or_else(|| old.and_then(|b| b.version));
        entries.insert(
            pin,
            Body {
                text,
                revision,
                version,
            },
        );
        Some(changed)
    }

    pub(super) fn forget(&self, pin: Key) {
        if let Ok(mut entries) = self.0.lock() {
            entries.remove(&pin);
        }
    }
}

pub(super) fn viewport(text: &str) -> (f64, f64) {
    if text.len() > 4096 {
        return (350., 420.);
    }
    let mut rows = 1;
    let mut width = 0;
    let mut line = 0;
    for g in text.graphemes(true) {
        let column = match g {
            "\n" | "\r" | "\r\n" => {
                rows += 1;
                line = 0;
                continue;
            }
            "\t" => 32,
            _ if g.is_ascii() => 8,
            _ => 16,
        };
        if line + column > 308 {
            rows += 1;
            line = 0;
        }
        line += column;
        width = width.max(line);
    }
    (
        f64::from((width + 42).clamp(200, 350)),
        f64::from((rows * 19 + 42).clamp(84, 420)),
    )
}

pub fn body(id: &str) -> Option<Body> {
    let app = DesktopWorkspace::application()?;
    app.pins.borrow().content(id)
}

pub fn edit(owner: &str, note: &str, base: Arc<str>, text: Arc<str>, checkbox: bool) {
    let (Some(app), Some(pin), Some(source)) = (
        DesktopWorkspace::application(),
        Key::parse(owner),
        Key::parse(note),
    ) else {
        return;
    };
    if base == text
        || !app
            .pins
            .borrow()
            .accepts_edit(pin, source, checkbox.then_some(&base))
    {
        return;
    }
    // Publishing can synchronously redraw other windows or flush a draft.
    // Do not hold a registry borrow or a text lock across this boundary.
    let Some(version) = app
        .pins
        .borrow()
        .texts
        .get(pin)
        .and_then(|body| body.version)
    else {
        return;
    };
    app.library
        .edit_pinned_note(Uuid::from_bytes(source.bytes), version, base, text);
}
