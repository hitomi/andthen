mod dropdown;
mod shortcuts;

pub(super) use dropdown::dropdown;
pub(super) use shortcuts::ShortcutEditor;

use gpui::{App, ClickEvent, ElementId, IntoElement, Rems, Styled, Window, rems};
use gpui_component::{
    Disableable, Placement, Selectable, Sizable,
    button::{Button, ButtonVariants},
};
use gpui_kit_assets::IconName;

pub(super) const ICON_BUTTON_SIZE: Rems = rems(1.5);

fn icon(id: impl Into<ElementId>, symbol: IconName, hint: String) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .size(ICON_BUTTON_SIZE)
        .icon(symbol)
        .accessibility_label(hint.clone())
        .tooltip(hint)
}

pub(super) fn toolbar_icon(
    id: impl Into<ElementId>,
    symbol: IconName,
    hint: String,
    placement: Placement,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement + Selectable + Disableable {
    icon(id, symbol, hint)
        .tooltip_placement(placement)
        .on_click(click)
}

pub(super) fn compact_icon(
    id: impl Into<ElementId>,
    symbol: IconName,
    hint: String,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement + Selectable + Disableable {
    icon(id, symbol, hint)
        .xsmall()
        .size_5()
        .tooltip_placement(Placement::Bottom)
        .on_click(click)
}

pub(super) fn shortcut_hint(mut title: String, binding: Option<&String>, cx: &gpui::App) -> String {
    if let Some(binding) = binding
        && let Ok(key) = gpui::Keystroke::parse_with_os(binding, cx.platform_info().os)
    {
        title.push_str("   ");
        title.push_str(&gpui_component::kbd::Kbd::format(&key));
    }
    title
}
