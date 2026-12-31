pub(super) mod dropdown;
pub(super) mod floating_window;
pub(super) mod form;
pub(super) mod keycap;
pub(super) mod loupe;
pub(super) mod sidebar;
pub(super) mod toolbar;

use gpui::{
    App, Bounds, ClickEvent, Context, ElementId, Hsla, IntoElement, Pixels, Rems, Styled, Window,
    fill, point, rems,
};
use gpui_component::{
    Disableable, Placement, Selectable, Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenu},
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

pub(super) fn icon_button(
    id: impl Into<ElementId>,
    symbol: IconName,
    hint: String,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement + Selectable + Disableable {
    icon(id, symbol, hint).on_click(click)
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

pub(super) fn inactive_icon(
    id: impl Into<ElementId>,
    symbol: IconName,
    hint: String,
    loading: bool,
) -> impl IntoElement {
    icon(id, symbol, hint).disabled(!loading).loading(loading)
}

pub(super) fn icon_menu(
    id: impl Into<ElementId>,
    symbol: IconName,
    hint: String,
    menu: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
) -> impl IntoElement {
    icon(id, symbol, hint).dropdown_menu(menu)
}

pub(super) fn shortcut_hint(mut title: String, scope: &str, id: &str, cx: &App) -> String {
    if let Some(key) = crate::keymap::Keymap::keys(scope, id, cx).first() {
        title.push_str("   ");
        title.push_str(&gpui_component::kbd::Kbd::format(key.inner()));
    }
    title
}

pub(super) fn shade_outside(
    area: Bounds<Pixels>,
    rect: Bounds<Pixels>,
    color: Hsla,
    window: &mut Window,
) {
    let mut paint = |from, to| window.paint_quad(fill(Bounds::from_corners(from, to), color));
    paint(area.origin, point(area.right(), rect.top()));
    paint(point(area.left(), rect.bottom()), area.bottom_right());
    paint(point(area.left(), rect.top()), rect.bottom_left());
    paint(rect.top_right(), point(area.right(), rect.bottom()));
}
