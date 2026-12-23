//! Native leases for the common Rust picker. Never retain a clipboard
//! handle or fetch window text. Revalidate the window and the exact GPUI
//! selection after focus changes, including between queued pastes.
use super::{hwnd, scan};
use crate::{overlay, panels::PasteOwner, shell};
use andthen_application::{
    content::Selection,
    input::bubbles::surface::{Editor, LocalEditor},
};
use gpui::{App, WindowId};
use std::cell::Cell;
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Field {
    pub(super) top: HWND,
    focus: HWND,
    pub(super) pid: u32,
    thread: u32,
}

impl Field {
    pub(super) fn read() -> Option<Self> {
        // SAFETY: Win32 lends window identifiers and writes the stack fields.
        // GUI thread 0 describes the current foreground queue only.
        unsafe {
            let top = GetForegroundWindow();
            let mut pid = 0;
            let thread = GetWindowThreadProcessId(top, &mut pid);
            let mut info = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            if thread == 0
                || GetGUIThreadInfo(0, &mut info) == 0
                || info.hwndActive != top
                || info.hwndFocus.is_null()
                || (info.hwndFocus != top && IsChild(top, info.hwndFocus) == 0)
                || super::clipboard::password_field()
            {
                return None;
            }
            Some(Self {
                top,
                focus: info.hwndFocus,
                pid,
                thread,
            })
        }
    }
}

impl Field {
    fn present(self) -> bool {
        let mut pid = 0;
        // SAFETY: borrowed HWNDs, no text or pointers are read.
        unsafe {
            GetWindowThreadProcessId(self.top, &mut pid) == self.thread
                && pid == self.pid
                && IsWindowVisible(self.top) != 0
                && IsIconic(self.top) == 0
                && (self.top == self.focus || IsChild(self.top, self.focus) != 0)
        }
    }
    pub(super) fn current(self, picker: i64) -> bool {
        let foreground = super::pin_panel::foreground() as HWND;
        // SAFETY: compare the complete HWND and verify the process before
        // accepting our picker in place of the original input window.
        if picker != 0 && foreground as isize as i64 == picker {
            let mut pid = 0;
            return self.present()
                && unsafe {
                    GetWindowThreadProcessId(foreground, &mut pid) != 0 && pid == std::process::id()
                };
        }
        Self::read() == Some(self)
    }
    pub(super) fn focus(self, picker: i64) -> bool {
        if !self.current(picker) {
            return false;
        }
        let foreground = super::pin_panel::foreground() as HWND;
        if foreground == self.top {
            return Self::read() == Some(self);
        }
        if picker == 0 || foreground as isize as i64 != picker {
            return false;
        }
        // SAFETY: the picker still owns focus and the original HWND was
        // checked above. No application data is sent to the other process.
        unsafe {
            SetForegroundWindow(self.top);
            // Cross-queue activation is asynchronous. Give the target a
            // chance to process activation before checking its child HWND.
            // Never pump incoming messages during this transfer or retry Ctrl+V.
            let active = GetForegroundWindow();
            if self.pid != std::process::id() && (active.is_null() || active == self.top) {
                SendMessageTimeoutW(
                    self.top,
                    WM_NULL,
                    0,
                    0,
                    SMTO_ABORTIFHUNG | SMTO_BLOCK | SMTO_ERRORONEXIT,
                    120,
                    std::ptr::null_mut(),
                );
            }
        }
        // Only the exact original field authorizes delivery, even on timeout.
        Field::read() == Some(self)
    }
}

struct Local {
    window: WindowId,
    field: Field,
    picker: Cell<i64>,
    owner: PasteOwner,
    token: Cell<Option<u64>>,
}
fn with_app<T>(run: impl FnOnce(&mut App) -> Option<T>) -> Option<T> {
    // A native modal loop may temporarily hold the GPUI borrow. Never
    // defer a missed insert as the active document may already differ.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        scan::context()?.update(run)
    }))
    .ok()
    .flatten()
}
pub(super) fn capture(panel: i64) -> Option<Editor> {
    let field = Field::read()?;
    if field.pid != std::process::id() || field.top as isize as i64 == panel {
        return None;
    }
    let lease = with_app(|cx| {
        let handle = cx.active_window()?;
        let window = handle.window_id();
        if handle.update(cx, |_, w, _| hwnd(w)).ok()?? != field.top {
            return None;
        }
        let owner = if shell::library_window() == Some(window) {
            PasteOwner::Library
        } else if shell::settings_tab(cx, "tab.ai") == Some(window) {
            PasteOwner::Settings
        } else if super::COMPOSER.get() == Some(handle) {
            PasteOwner::Qr
        } else {
            PasteOwner::Overlay(overlay::owner(window)?)
        };
        Some(Local {
            field,
            window,
            owner,
            picker: Cell::new(panel),
            token: Cell::new(Some(owner.capture(super::PASTE.get(), cx)?)),
        })
    })?;
    Some(Editor {
        name: "AndThen".to_owned(),
        bundle: super::self_id(),
        lease: Box::new(lease),
    })
}
impl LocalEditor for Local {
    fn bind(&self, window: i64) {
        self.picker.set(window);
    }
    fn current(&self) -> bool {
        let Some(token) = self.token.get() else {
            return false;
        };
        self.field.current(self.picker.get())
            && with_app(|cx| {
                let target = cx
                    .windows()
                    .into_iter()
                    .find(|w| w.window_id() == self.window)?;
                if target.update(cx, |_, w, _| hwnd(w)).ok()?? != self.field.top {
                    return None;
                }
                self.owner.capture(super::PASTE.get(), cx)
            }) == Some(token)
    }
    fn insert(&self, input: &Selection, gate: &dyn Fn() -> bool) -> bool {
        let Some(token) = self.token.get() else {
            return false;
        };
        if !self.current() || !self.field.focus(self.picker.get()) {
            return false;
        }
        with_app(|cx| {
            if self.owner.capture(super::PASTE.get(), cx) != Some(token)
                || !gate()
                || Field::read() != Some(self.field)
                || !self.owner.insert(token, input, cx)
            {
                return None;
            }
            self.token.set(self.owner.capture(super::PASTE.get(), cx));
            Some(())
        })
        .is_some()
    }
}

use andthen_application::input::bubbles::Post;

pub(super) fn chord(key_code: u16, proof: &dyn Fn() -> bool) -> Post {
    let key = |code, up| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: code,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                ..Default::default()
            },
        },
    };
    let events = [
        key(VK_CONTROL, false),
        key(key_code, false),
        key(key_code, true),
        key(VK_CONTROL, true),
    ];
    if !proof() {
        return Post::Changed;
    }
    // SAFETY: one bounded Ctrl+C/V chord delivered to the current field.
    // Never retry a partial send; release only modifiers we pressed.
    unsafe {
        let n = SendInput(4, events.as_ptr(), size_of::<INPUT>() as i32);
        if (1..4).contains(&n) {
            let from = if n == 2 { 2 } else { 3 };
            SendInput(
                (4 - from) as u32,
                events[from..].as_ptr(),
                size_of::<INPUT>() as i32,
            );
        }
        match n {
            4 => Post::Ok,
            0 => Post::Lost,
            _ => Post::Unknown,
        }
    }
}
