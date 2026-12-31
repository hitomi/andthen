use super::toolbar_icon;
use crate::ui::theme::{self, Typography};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Placement, Sizable,
    button::{Button, ButtonVariants},
    h_flex,
    separator::Separator,
};
use gpui_kit_assets::IconName;
use rust_i18n::t;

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

/// Requests an absolute zoom factor, or `None` to fit the viewport.
pub(in crate::ui) fn zoom_buttons<V: 'static>(
    zoom: f32,
    cx: &Context<V>,
    on_zoom: impl Fn(&mut V, Option<f32>, &mut Context<V>) + Copy + 'static,
) -> [AnyElement; 4] {
    const STEP: f32 = 1.25;
    let click = |value| cx.listener(move |this, _: &ClickEvent, _, cx| on_zoom(this, value, cx));
    let icon = |id, symbol, label: &'static str, value| {
        toolbar_icon(
            id,
            symbol,
            t!(label).into_owned(),
            Placement::Top,
            click(value),
        )
        .into_any_element()
    };
    [
        icon(
            "zoom-out",
            IconName::ZoomOut,
            "editor.zoom_out",
            Some(zoom / STEP),
        ),
        Button::new("actual-size")
            .ghost()
            .small()
            .label(format!("{}%", (zoom * 1000.).round() / 10.))
            .tooltip_placement(Placement::Top)
            .tooltip(t!("editor.actual_size").into_owned())
            .on_click(click(Some(1.)))
            .into_any_element(),
        icon(
            "zoom-in",
            IconName::ZoomIn,
            "editor.zoom_in",
            Some(zoom * STEP),
        ),
        icon("fit", IconName::Maximize, "editor.fit", None),
    ]
}
