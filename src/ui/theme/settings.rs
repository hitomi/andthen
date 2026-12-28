use gpui::*;
use gpui_component::ActiveTheme;

pub(in crate::ui) fn background(cx: &App) -> Rgba {
    rgb(if cx.theme().is_dark() {
        0x1d1d1f
    } else {
        0xffffff
    })
}

pub(in crate::ui) fn divider(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        cx.theme().foreground.opacity(0.09)
    } else {
        rgb(0xebebeb).into()
    }
}

pub(in crate::ui) fn preview_background(cx: &App) -> Background {
    let (start, end) = if cx.theme().is_dark() {
        (0x38395b, 0x775064)
    } else {
        (0xb2beff, 0xffd4c4)
    };
    linear_gradient(
        135.,
        linear_color_stop(rgb(start), 0.),
        linear_color_stop(rgb(end), 1.),
    )
}

pub(in crate::ui) fn playback_gradient() -> Background {
    linear_gradient(
        180.,
        linear_color_stop(transparent_black(), 0.),
        linear_color_stop(black().opacity(0.8), 1.),
    )
}

pub(in crate::ui) fn segmented_background(cx: &App) -> Hsla {
    cx.theme().foreground.opacity(0.08)
}

pub(in crate::ui) fn shortcut_highlight(cx: &App) -> Hsla {
    cx.theme().blue.opacity(0.09)
}
