use crate::ui::theme::{self, Typography};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Placement, Sizable, button::Button, h_flex, separator::Separator,
};

const TOOL_ICON: Pixels = px(22.);
pub(in crate::ui) const TOOL_GAP: Pixels = px(2.);
const PADDING: f32 = 6.;
const BORDER: f32 = 1.;
pub(in crate::ui) const FRAME: Pixels = px(2. * (PADDING + BORDER));

const DIVIDER_WIDTH: f32 = 1.;
const DIVIDER_HEIGHT: Pixels = px(18.);
const DIVIDER_MARGIN: f32 = 4.;
pub(in crate::ui) const DIVIDER_SPACE: Pixels = px(DIVIDER_WIDTH + 2. * DIVIDER_MARGIN);

pub(in crate::ui) fn compact_size(buttons: usize) -> Size<Pixels> {
    let width = theme::CONTROL_COMPACT * buttons as f32 + TOOL_GAP * (buttons - 1) as f32;
    gpui::size(width + FRAME, theme::CONTROL_HEIGHT + FRAME)
}

pub(in crate::ui) fn panel(extent: Size<Pixels>, cx: &App) -> Div {
    surface(cx).w(extent.width).h(extent.height)
}

pub(in crate::ui) fn surface(cx: &App) -> Div {
    div()
        .flex()
        .p(px(PADDING))
        .rounded(cx.theme().radius_tokens().xl)
        .border(px(BORDER))
        .border_color(cx.theme().border)
        .type_style(theme::CAPTION)
        .text_color(cx.theme().foreground)
        .bg(cx.theme().popover)
        .shadow_md()
        .occlude()
        .cursor_default()
}

pub(in crate::ui) fn row() -> Div {
    h_flex()
        .gap(TOOL_GAP)
        .h(theme::CONTROL_HEIGHT)
        .flex_shrink_0()
}

pub(in crate::ui) fn divider() -> Separator {
    Separator::vertical()
        .w(px(DIVIDER_WIDTH))
        .h(DIVIDER_HEIGHT)
        .mx(px(DIVIDER_MARGIN))
}

pub(in crate::ui) fn button(id: &'static str, title: String) -> Button {
    Button::new(id)
        .with_size(TOOL_ICON)
        .size(theme::CONTROL_COMPACT)
        .accessibility_label(title.clone())
        .tooltip(title)
        .tooltip_placement(Placement::Top)
}
