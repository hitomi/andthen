//! GPUI creates, updates and releases script windows. Stable document tokens
//! survive expansion while owner identities reject events from the old tip.
use crate::overlay;
use andthen_application::editor::pad::{self, Effect};

pub(crate) fn install(_cx: &mut gpui::App) {
    pad::attach(pad::Host {
        reserve: overlay::reserve,
        english: crate::english,
        #[cfg(windows)]
        invalidate: Some(crate::platform::services_changed),
        #[cfg(not(windows))]
        invalidate: None,
        present: overlay::script,
        refresh,
        close: overlay::close,
    });
}

fn refresh(panel: pad::Window) {
    if !panel.expanded {
        overlay::resize(panel.owner, 336., panel.height as f32);
    }
    overlay::update(panel.owner, overlay::Frame::Script(panel));
}

pub(crate) fn anchor(token: u64) -> Option<[f64; 4]> {
    pad::anchor(token)
}
pub(crate) fn closed(token: u64) {
    pad::closed(token);
}
pub(crate) fn allow_close(token: u64) -> bool {
    pad::confirm_close(token)
}

pub(crate) fn command(owner: u64, op: &str, id: &str, value: &str) {
    let Some((token, effect)) = pad::dispatch(owner, id, op, value) else {
        return;
    };
    if matches!(effect, Effect::Persisted | Effect::SavedClose) {
        crate::platform::services_changed();
    }
    match effect {
        Effect::Update | Effect::Confirm | Effect::Persisted => pad::refresh(token),
        Effect::Expand => pad::expand(token, owner),
        Effect::Close | Effect::SavedClose => pad::close(token),
        Effect::AI(selection) => {
            if let Some(app) = andthen_application::workspace::DesktopWorkspace::application() {
                app.open_ai(selection, "脚本", None, None, true);
            }
        }
        // Both gestures use their originating GPUI window in the action handler.
        Effect::Qr(_) | Effect::Copy(_) => {}
        Effect::Pin(input) => {
            if let Some(app) = andthen_application::workspace::DesktopWorkspace::application()
                && let Err(e) = app.pin_from_view(input, crate::english())
            {
                andthen_application::workspace::jobs::task(async move {
                    Err(e.message(crate::english()))
                });
            }
        }
    }
}
