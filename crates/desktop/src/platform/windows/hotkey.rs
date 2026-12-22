//! A thread-owned RegisterHotKey binding avoids replacing GPUI's window proc
//! or installing an input hook. The message queue blocks while idle.
use super::System;
use crate::platform::input::{HotKey, HotKeySource, RegistrationError};
use std::{ptr::null_mut, sync::mpsc, thread};
use windows_sys::Win32::{
    System::Threading::GetCurrentThreadId,
    UI::{
        Input::KeyboardAndMouse::{
            MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
            UnregisterHotKey,
        },
        WindowsAndMessaging::{
            GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_HOTKEY, WM_QUIT,
        },
    },
};

pub(crate) struct Registration {
    id: u32,
    worker: Option<thread::JoinHandle<()>>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: only our message thread owns this queue. Avoid joining if
        // the thread already exited or the quit message could not be sent.
        if let Some(worker) = self.worker.take()
            && !worker.is_finished()
            && unsafe { PostThreadMessageW(self.id, WM_QUIT, 0, 0) } != 0
        {
            let _ = worker.join();
        }
    }
}

impl HotKeySource for System {
    type Registration = Registration;
    fn register(
        &self,
        shortcut: HotKey,
        press: impl Fn() + Send + 'static,
    ) -> Result<Self::Registration, RegistrationError> {
        let mut modifiers = MOD_NOREPEAT;
        for (enabled, flag) in [
            (shortcut.control, MOD_CONTROL),
            (shortcut.alt, MOD_ALT),
            (shortcut.shift, MOD_SHIFT),
            (shortcut.meta, MOD_WIN),
        ] {
            if enabled {
                modifiers |= flag;
            }
        }
        if !shortcut.key.is_ascii_alphanumeric() || modifiers == MOD_NOREPEAT {
            return Err(RegistrationError::Invalid);
        }
        let key = shortcut.key.to_ascii_uppercase() as u32;
        let (tx, rx) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("AndThen shortcut".into())
            .spawn(move || {
                const ID: i32 = 1;
                let mut msg = MSG::default();
                // SAFETY: create this thread's message queue before publishing
                // its ID. Null HWND binds the hotkey to this thread alone.
                unsafe {
                    PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
                    if RegisterHotKey(null_mut(), ID, modifiers, key) == 0 {
                        return;
                    }
                    if tx.send(GetCurrentThreadId()).is_ok() {
                        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                            if msg.message == WM_HOTKEY && msg.wParam == ID as usize {
                                press();
                            }
                        }
                    }
                    UnregisterHotKey(null_mut(), ID);
                }
            })
            .map_err(|_| RegistrationError::Unavailable)?;
        let id = rx.recv().map_err(|_| RegistrationError::Unavailable)?;
        Ok(Registration {
            id,
            worker: Some(worker),
        })
    }
}

use andthen_application::{
    preferences::{
        Profile,
        hotkeys::windows::{ALT, CTRL, SHIFT},
        tools::Shortcut,
    },
    workspace::DesktopWorkspace,
};
use gpui::{App, Window, WindowId};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

thread_local! {
    static LEASES:RefCell<BTreeMap<u32,Registration>>=const {RefCell::new(BTreeMap::new())};
    static RECORDER:Cell<Option<WindowId>>=const {Cell::new(None)};
}

fn profile() -> Option<Rc<Profile>> {
    DesktopWorkspace::application()?.preferences.get().cloned()
}
fn lease(token: u32, key: Shortcut, take: bool) -> bool {
    if !take {
        return LEASES
            .with_borrow_mut(|leases| leases.remove(&token))
            .is_some();
    }
    let Some(ch) = char::from_u32(key.code) else {
        return false;
    };
    let hotkey = HotKey {
        key: ch,
        control: key.modifiers & CTRL != 0,
        alt: key.modifiers & ALT != 0,
        shift: key.modifiers & SHIFT != 0,
        meta: false,
    };
    let Some(generation) = DesktopWorkspace::generation() else {
        return false;
    };
    let Ok(reg) = System.register(hotkey, move || {
        super::workspace::shortcut(token, generation)
    }) else {
        return false;
    };
    LEASES.with_borrow_mut(|leases| leases.insert(token, reg));
    true
}

pub(crate) fn listen_shortcut(id: &str, w: &Window) {
    if let Some(p) = profile()
        && w.is_window_active()
        && p.listen_shortcut(id)
    {
        RECORDER.set(Some(w.window_handle().window_id()));
    }
}

pub(super) fn pressed(token: u32) -> Option<(String, Shortcut)> {
    let p = profile()?;
    let action = p.registered_key(token, true, None);
    // RegisterHotKey uses MOD_NOREPEAT and delivers one WM_HOTKEY per
    // physical press. Unlike Carbon, Windows emits no separate release.
    p.registered_key(token, false, None);
    if !p.listening() {
        RECORDER.take();
    }
    action
}

pub(super) fn bind() {
    if let Some(p) = profile() {
        p.start_hotkeys(crate::english(), lease, 0);
    }
}
pub(super) fn release() {
    RECORDER.take();
    LEASES.take();
}
pub(super) fn install(cx: &mut App) {
    // Intercept before GPUI resolves app key bindings. Normal editing in
    // every other window is unaffected while the recorder owns one stroke.
    cx.intercept_keystrokes(|event, w, cx| {
        let Some(owner) = RECORDER.take() else {
            return;
        };
        let Some(p) = profile() else {
            return;
        };
        if !w.is_window_active() || w.window_handle().window_id() != owner {
            p.cancel_shortcut();
            return;
        }
        let stroke = &event.keystroke;
        let code = match stroke.key.as_str() {
            "escape" => 27,
            "backspace" => 8,
            "delete" => 46,
            "tab" => 9,
            key if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() => {
                u32::from(key.as_bytes()[0].to_ascii_uppercase())
            }
            _ => 0,
        };
        let m = stroke.modifiers;
        let modifiers = if m.platform || m.function {
            u32::MAX
        } else {
            (u32::from(m.control) * CTRL) | (u32::from(m.alt) * ALT) | (u32::from(m.shift) * SHIFT)
        };
        if p.record_shortcut(Shortcut { code, modifiers }) {
            cx.stop_propagation();
        }
    })
    .detach();
}

pub(super) fn failure() -> Option<String> {
    let keys = profile()?.hotkeys(crate::english());
    keys.rows
        .into_values()
        .find_map(|row| (!row.issue.is_empty()).then_some(row.issue))
}
