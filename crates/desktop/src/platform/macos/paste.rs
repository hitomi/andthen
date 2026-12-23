//! One GPUI paste route for all windows. Capture may happen while the
//! history panel is key. Insertion requires the original native window
//! and an unchanged GPUI editor.
mod field;
use super::{PASTE_APP, composer, popup::native};
use crate::panels::PasteOwner as Owner;
use andthen_application::{
    content::Selection,
    input::bubbles::surface::{Editor, LocalEditor},
};
use gpui::{App, Window, WindowId};
use objc2::{MainThreadMarker, rc::Weak};
use objc2_app_kit::{NSApplication, NSRunningApplication, NSWindow};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

struct Entry {
    window: Weak<NSWindow>,
    owner: Owner,
}

thread_local! {
    static TARGETS:RefCell<HashMap<WindowId, Entry>>=RefCell::new(HashMap::new());
}

pub(super) fn install(cx: &mut App) {
    cx.on_window_closed(|_, id| {
        TARGETS.with_borrow_mut(|all| all.remove(&id));
    })
    .detach();
}
fn register(w: &Window, owner: Owner) {
    if let Some(native) = native(w) {
        TARGETS.with_borrow_mut(|all| {
            all.insert(
                w.window_handle().window_id(),
                Entry {
                    window: Weak::new(&native),
                    owner,
                },
            )
        });
    }
}
pub(super) fn shell_window(surface: u8, w: &Window) {
    match surface {
        0 => register(w, Owner::Library),
        1 => register(w, Owner::Settings),
        _ => {}
    }
}
pub(super) fn qr_window(w: &Window) {
    register(w, Owner::Qr);
}
pub(crate) fn overlay_window(token: u64, w: &Window) {
    register(w, Owner::Overlay(token));
}
/// The picker may temporarily become key. Never resolve a reused window
/// number or silently fall through to an editor in a different document.
struct Lease {
    id: WindowId,
    token: Cell<Option<u64>>,
    picker: RefCell<Weak<NSWindow>>,
    main: MainThreadMarker,
}

fn entry(id: WindowId) -> Option<(objc2::rc::Retained<NSWindow>, Owner)> {
    TARGETS.with_borrow(|all| {
        let entry = all.get(&id)?;
        Some((entry.window.load()?, entry.owner))
    })
}

fn with_app<T>(body: impl FnOnce(&mut App) -> Option<T>) -> Option<T> {
    // Key/AX hooks may re-enter during a native modal sheet while GPUI is
    // already borrowed. Don't defer the edit: the selection could change.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        PASTE_APP.with(|slot| slot.get()?.update(body))
    }))
    .ok()
    .flatten()
}

pub(super) fn capture(panel: i64) -> Option<Editor> {
    let main = MainThreadMarker::new()?;
    let app = NSApplication::sharedApplication(main);
    let key = app.keyWindow()?;
    if !app.isActive()
        || !key.isVisible()
        || key.isMiniaturized()
        || key.windowNumber() as i64 == panel
    {
        return None;
    }
    let target = TARGETS.with_borrow(|all| {
        all.iter().find_map(|(id, e)| {
            let window = e.window.load()?;
            std::ptr::eq(&*window, &*key).then_some((*id, e.owner))
        })
    });
    let Some((id, owner)) = target else {
        return field::capture(main, &key, panel);
    };
    let token = with_app(|cx| owner.capture(composer::target(key.windowNumber()), cx))?;
    let process = NSRunningApplication::currentApplication();
    let lease = Lease {
        id,
        token: Cell::new(Some(token)),
        picker: RefCell::default(),
        main,
    };
    lease.bind(panel);
    Some(Editor {
        name: process
            .localizedName()
            .map_or_else(|| "AndThen".into(), |s| s.to_string()),
        bundle: process.bundleIdentifier().map(|s| s.to_string()),
        lease: Box::new(lease),
    })
}

impl LocalEditor for Lease {
    fn bind(&self, number: i64) {
        let app = NSApplication::sharedApplication(self.main);
        let picker = (number > 0)
            .then(|| app.windowWithWindowNumber(number as isize))
            .flatten();
        self.picker
            .replace(picker.as_deref().map(Weak::new).unwrap_or_default());
    }
    fn current(&self) -> bool {
        let Some((window, owner)) = entry(self.id) else {
            return false;
        };
        let Some(token) = self.token.get() else {
            return false;
        };
        NSApplication::sharedApplication(self.main).isActive()
            && window.isVisible()
            && !window.isMiniaturized()
            && (window.isKeyWindow()
                || self.picker.borrow().load().is_some_and(|w| w.isKeyWindow()))
            && with_app(|cx| owner.capture(composer::target(window.windowNumber()), cx))
                == Some(token)
    }
    fn insert(&self, input: &Selection, gate: &dyn Fn() -> bool) -> bool {
        if !self.current() {
            return false;
        }
        let Some((window, owner)) = entry(self.id) else {
            return false;
        };
        let Some(token) = self.token.get() else {
            return false;
        };
        if !window.isKeyWindow() {
            window.makeKeyWindow();
        }
        let active = || {
            NSApplication::sharedApplication(self.main).isActive()
                && window.isKeyWindow()
                && window.isVisible()
                && !window.isMiniaturized()
        };
        // Borrow the exact frozen body. The gate checks its source revision
        // and publication generation after focus transfer, just before insert.
        with_app(|cx| {
            let capture = |cx: &mut App| owner.capture(composer::target(window.windowNumber()), cx);
            if !active()
                || capture(cx) != Some(token)
                || !gate()
                || !active()
                || !owner.insert(token, input, cx)
            {
                return None;
            }
            // Advance only after this edit, for the next item in a sequence.
            self.token.set(capture(cx));
            Some(())
        })
        .is_some()
    }
}
