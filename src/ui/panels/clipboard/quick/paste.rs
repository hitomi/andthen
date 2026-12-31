use super::Pending;
use crate::{
    clipboard::{self, Published},
    platform::{self, PasteAttempt, clipboard as native},
};
use futures_util::future::{Either, select};
use gpui::{prelude::*, *};
use gpui_component::{WindowExt, input::AnyInputState};
use std::time::{Duration, Instant};

pub(super) enum Target {
    Local(AnyWindowHandle),
    External(native::Destination),
}

fn local_caret(window: &mut Window, cx: &mut App) -> Option<Bounds<Pixels>> {
    let (rect, _) = match window.focused_input(cx)? {
        AnyInputState::Input(input) => input.read(cx).cursor_layout(),
        AnyInputState::Textarea(input) => input.read(cx).cursor_layout(),
        AnyInputState::Editor(input) => input.read(cx).cursor_layout(),
        AnyInputState::Otp(_) => None,
    }?;
    let display = window.display(cx)?;
    let logical = display.bounds();
    let desktop = platform::capture::desktop(display.id());
    let scale = desktop.size.width / logical.size.width;
    let origin = window.bounds().origin - logical.origin + rect.origin;
    Some(Bounds::new(
        desktop.origin + origin * scale,
        rect.size.map(|v| v * scale),
    ))
}

impl Target {
    pub(super) fn capture(cx: &mut App) -> Option<Self> {
        if let Some(handle) = super::local_window(cx) {
            return Some(Self::Local(handle));
        }
        #[cfg(windows)]
        if cx.global::<crate::hotkeys::Hotkeys>().intercepts_paste() {
            // Sending Ctrl+V would invoke our own global hotkey.
            return None;
        }
        native::destination().map(Self::External)
    }

    // Caret geometry is just a placement hint. Never wait on it for a queued paste.
    pub(super) fn anchor(&self, cx: &mut App) -> Task<Option<Bounds<Pixels>>> {
        if let Self::Local(handle) = self {
            return Task::ready(
                handle
                    .update(cx, |_, window, cx| local_caret(window, cx))
                    .ok()
                    .flatten(),
            );
        }
        let caret = cx.background_spawn(async { native::caret() });
        let timeout = cx.background_executor().timer(Duration::from_millis(50));
        cx.spawn(async move |_| match select(caret, timeout).await {
            Either::Left((rect, _)) => rect,
            Either::Right(_) => None,
        })
    }

    pub(super) fn needs_access(&self) -> bool {
        #[cfg(target_os = "macos")]
        if let Self::External(destination) = self {
            return destination.needs_access();
        }
        false
    }

    pub(super) fn deliver(self, write: Published, picker: &Window, cx: &mut App) {
        if !native::is_key(picker) {
            return;
        }
        let pending = self.paste(write, Some(picker), cx);
        cx.global_mut::<Pending>().paste = Some(clipboard::report(pending, cx));
    }

    // Only the picker takes focus. Delivery ends when the shortcut is dispatched.
    pub(super) fn paste(
        self,
        write: Published,
        picker: Option<&Window>,
        cx: &mut App,
    ) -> Task<Result<(), &'static str>> {
        const LOST: &str = "clipboard.paste_unavailable";
        if !write.current(cx) {
            return Task::ready(Err(""));
        }
        let destination = match self {
            Self::Local(handle) => {
                let sent = handle.update(cx, |_, window, cx| {
                    if picker.is_some() {
                        window.activate_window();
                    } else if !native::is_key(window) {
                        return Err(LOST);
                    }
                    // Both Kit inputs and custom canvases receive their normal paste shortcut.
                    let paste = Keystroke {
                        modifiers: Modifiers::secondary_key(cx),
                        key: "v".into(),
                        key_char: None,
                    };
                    window.dispatch_keystroke(paste, cx);
                    Ok(())
                });
                return Task::ready(sent.unwrap_or(Err(LOST)));
            }
            Self::External(destination) => destination,
        };
        if picker.is_some_and(|picker| !destination.restore(picker)) {
            return Task::ready(Err(LOST));
        }
        // Return the keyboard to the target. Windows also waits for SendInput modifiers.
        let deadline = Instant::now() + Duration::from_millis(500);
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(15))
                    .await;
                if Instant::now() >= deadline {
                    return Err(LOST);
                }
                if !cx.update(|cx| write.current(cx)) {
                    return Err("");
                }
                match destination.paste() {
                    PasteAttempt::Wait => continue,
                    PasteAttempt::Sent => return Ok(()),
                    PasteAttempt::Unavailable => return Err(LOST),
                    #[cfg(target_os = "macos")]
                    PasteAttempt::Permission => {
                        destination.request_access();
                        return Err("");
                    }
                }
            }
        })
    }
}
