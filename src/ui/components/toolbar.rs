use crate::ui::theme::{self, Typography};
use gpui::{prelude::*, *};
use gpui_component::{ActiveTheme, Placement, Sizable, button::Button};

const TOOL_ICON: Pixels = px(22.);
pub(in crate::ui) const TOOL_GAP: Pixels = px(2.);
const PADDING: f32 = 6.;
const BORDER: f32 = 1.;
pub(in crate::ui) const FRAME: Pixels = px(2. * (PADDING + BORDER));

pub(in crate::ui) fn panel(extent: Size<Pixels>, cx: &App) -> Div {
    div()
        .w(extent.width)
        .h(extent.height)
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

pub(in crate::ui) fn button(id: &'static str, title: String) -> Button {
    Button::new(id)
        .with_size(TOOL_ICON)
        .size(theme::CONTROL_COMPACT)
        .accessibility_label(title.clone())
        .tooltip(title)
        .tooltip_placement(Placement::Top)
}
