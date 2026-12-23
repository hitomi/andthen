//! GPUI creates, updates and releases script windows. Stable document tokens
//! survive expansion while owner identities reject events from the old tip.
use crate::overlay;
use andthen_application::editor::pad::{self, Effect};
use gpui_component::input::TextareaState;
use std::ops::Range;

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
    apply(owner, token, effect)
}

/// Never widen multiple selections into the entire output.
pub(crate) fn selected_range(field: &TextareaState) -> Result<Option<Range<usize>>, ()> {
    match field.selections().as_slice() {
        [] => Ok(None),
        [(range, _)] => Ok((!range.is_empty()).then(|| range.clone())),
        _ => Err(()),
    }
}

pub(crate) fn output(
    owner: u64,
    op: &str,
    id: &str,
    value: &str,
    fragment: Option<(&str, Range<usize>)>,
    cx: &mut gpui::App,
) {
    let action = if op == "process" { "copy" } else { op };
    let Some((token, effect)) = pad::dispatch_output(owner, id, action, value, fragment) else {
        return;
    };
    match effect {
        Effect::Qr(selection) => {
            crate::qr::open_selection(selection, cx);
        }
        Effect::Copy(selection) => {
            let id = id.to_owned();
            let revision = value.to_owned();
            cx.defer(move |cx| {
                crate::operations::open_selection(
                    selection,
                    move || pad::dispatch(owner, &id, "copy", &revision).is_some(),
                    || {},
                    cx,
                )
            })
        }
        other => apply(owner, token, other),
    }
}

fn apply(owner: u64, token: u64, effect: Effect) {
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
        Effect::Pin(input) => crate::assistant::pin(input),
    }
}
