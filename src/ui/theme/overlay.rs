// Overlays sit on image content and need the same contrast in both themes.
use gpui::{App, Hsla, Rgba, opaque_grey, rgb, white};
use gpui_component::ActiveTheme;

pub(in crate::ui) const FOREGROUND: Hsla = white();
pub(in crate::ui) const SWATCH_BORDER: Hsla = opaque_grey(0., 0.15);

// Keep live and refreshing capture windows hit-testable over the desktop.
pub(in crate::ui) const CAPTURE_SURFACE: Hsla = opaque_grey(0., 1. / 255.);
pub(in crate::ui) const CAPTURE_SHADE: Hsla = opaque_grey(0., 0.38);
pub(in crate::ui) const CAPTURE_LABEL: Hsla = opaque_grey(0., 0.78);
pub(in crate::ui) const LIVE_WINDOW: u32 = 0x5f9fff;
pub(in crate::ui) const LIVE_TINT: f32 = 0.18;

pub(in crate::ui) const SELECTION: u32 = 0x1687ff;
pub(in crate::ui) const CARET: u32 = 0x0867d6;
pub(in crate::ui) const CARET_HALO: Hsla = opaque_grey(1., 2. / 3.);
pub(in crate::ui) const CROP_SHADE: Hsla = opaque_grey(0., 0.46);
pub(in crate::ui) const CHECKER: u32 = 0xdedede;

pub(in crate::ui) const PIN_FEEDBACK: Hsla = opaque_grey(0., 0.72);

pub(in crate::ui) fn video_bar(cx: &App) -> Hsla {
    cx.theme().background.opacity(0.95)
}

pub(in crate::ui) fn floating_surface(cx: &App) -> Hsla {
    cx.theme().popover.opacity(0.9)
}

pub(in crate::ui) fn text_grip(cx: &App) -> Hsla {
    cx.theme().muted_foreground.opacity(0.42)
}

pub(in crate::ui) fn workspace(cx: &App) -> Rgba {
    rgb(if cx.theme().is_dark() {
        0x242527
    } else {
        0xd5d6d8
    })
}
