use crate::ui::{
    TRAFFIC_LIGHT_INSET,
    theme::{self, Typography},
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Icon, h_flex, list::ListItem, tooltip::Tooltip, tree::TreeEntry,
};
use gpui_kit_assets::IconName;

const WIDTH: Pixels = px(220.);
const INSET: Pixels = px(10.);
const ICON_COLUMN: Pixels = px(36.);
const ROW_HEIGHT: Pixels = px(34.);
const GROUP_HEIGHT: Pixels = px(26.);
pub(in crate::ui) const COLLAPSED: Pixels = if cfg!(target_os = "macos") {
    // Keep the three native buttons (62 pt including gaps) centered.
    px(62. + 2. * TRAFFIC_LIGHT_INSET)
} else {
    px(68.)
};
pub(in crate::ui) const GAP: Pixels = px(3.);

fn surface(cx: &App) -> Div {
    let opacity = if cfg!(target_os = "macos") { 0.7 } else { 1. };
    div()
        .bg(cx.theme().sidebar.opacity(opacity))
        .border_color(cx.theme().sidebar_border)
        .h_full()
}

pub(in crate::ui) fn inspector(cx: &App) -> impl IntoElement + ParentElement + use<> {
    surface(cx).w_full().border_l_1().overflow_hidden()
}

fn left(cx: &App) -> Div {
    surface(cx)
        .flex()
        .flex_col()
        .flex_none()
        .w(WIDTH)
        .pt(if cfg!(windows) {
            px(7.5)
        } else {
            theme::LIBRARY_HEADER_HEIGHT
        })
        .px(INSET)
        .pb(INSET)
        .gap(GAP)
        .border_r_1()
}

pub(in crate::ui) fn column(cx: &App) -> impl IntoElement + ParentElement + use<> {
    left(cx)
}

pub(in crate::ui) fn group(
    title: String,
    action: Option<AnyElement>,
    cx: &App,
) -> impl IntoElement + use<> {
    h_flex()
        .flex_none()
        .mt_2()
        .min_h(GROUP_HEIGHT)
        .pl_3()
        .justify_between()
        .type_style(theme::MUTED)
        .text_color(cx.theme().muted_foreground)
        .child(div().flex_1().truncate().child(title))
        .children(action)
}

fn icon(symbol: IconName, active: bool, cx: &App) -> Icon {
    Icon::new(symbol)
        .size(theme::ICON)
        .when(active, |i| i.text_color(cx.theme().sidebar_primary))
}

fn row(id: ElementId, active: bool, cx: &App) -> Stateful<Div> {
    let hover = theme::sidebar_hover(cx);
    h_flex()
        .id(id)
        .w_full()
        .h(ROW_HEIGHT)
        .flex_shrink_0()
        .rounded(cx.theme().radius_tokens().lg)
        .overflow_hidden()
        .cursor_pointer()
        .type_style(theme::LABEL)
        .text_color(cx.theme().sidebar_foreground)
        .when(!active, |d| d.hover(move |d| d.bg(hover)))
        .when(active, |d| {
            d.bg(cx.theme().sidebar_accent)
                .text_color(cx.theme().sidebar_accent_foreground)
        })
}

fn content(symbol: Icon, title: SharedString, width: Pixels, opacity: f32) -> Div {
    h_flex()
        .w_full()
        .child(h_flex().flex_none().w(width).justify_center().child(symbol))
        .child(div().flex_1().truncate().opacity(opacity).child(title))
}

pub(in crate::ui) fn item(
    id: &'static str,
    symbol: IconName,
    title: String,
    active: bool,
    cx: &App,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement + 'static {
    row(id.into(), active, cx)
        .child(content(
            icon(symbol, active, cx),
            title.into(),
            ICON_COLUMN,
            1.,
        ))
        .on_click(click)
}

pub(in crate::ui) struct PanelItem {
    button: Stateful<Div>,
    icon: Icon,
    title: SharedString,
}

pub(in crate::ui) fn panel(
    id: ElementId,
    symbol: IconName,
    title: SharedString,
    active: bool,
    collapsed: bool,
    cx: &App,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> PanelItem {
    let button = row(id, active, cx)
        .aria_label(title.clone())
        .on_click(click)
        .when(collapsed, |d| {
            let label = title.clone();
            d.tooltip(move |w, cx| Tooltip::new(label.clone()).build(w, cx))
        });
    PanelItem {
        button,
        icon: icon(symbol, active, cx),
        title,
    }
}

pub(in crate::ui) fn navigation(
    main: Vec<PanelItem>,
    libraries: AnyView,
    footer: Vec<PanelItem>,
    collapsed: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let motion = SpringAnimation::new(theme::SIDEBAR_SPRING).to(!collapsed);
    left(cx).with_spring("sidebar", motion, move |sidebar, phase| {
        let width = phase.interpolate(COLLAPSED - INSET * 2., ICON_COLUMN);
        let opacity = phase.interpolate_between_clamped(0.55..=1., 0., 1.);
        let render = |item: PanelItem| {
            item.button
                .child(content(item.icon, item.title, width, opacity))
        };
        sidebar
            .w(phase.interpolate(COLLAPSED, WIDTH))
            .children(main.into_iter().map(render))
            .child(div().flex_1().min_h_0().overflow_hidden().child(libraries))
            .children(footer.into_iter().map(render))
    })
}

pub(in crate::ui) fn directory(
    index: usize,
    entry: &TreeEntry,
    symbol: IconName,
    active: bool,
    cx: &App,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> ListItem {
    let arrow = if entry.is_expanded() {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    };
    let label = content(
        icon(symbol, active, cx),
        entry.item().label.clone(),
        ICON_COLUMN,
        1.,
    )
    .flex_1()
    .min_w_0();
    let button = row(("directory", index).into(), active, cx)
        .pl(cx.theme().spacing_tokens().md * entry.depth() as f32)
        .pr_2()
        .child(label)
        .when(entry.is_folder(), |d| {
            d.child(Icon::new(arrow).size(theme::ICON_SM))
        })
        .when(active, |d| d.on_click(click));
    ListItem::new(index)
        .p_0()
        .mb(GAP)
        .rounded(cx.theme().radius_tokens().lg)
        .child(button)
}

pub(in crate::ui) fn collapsed(
    id: ElementId,
    symbol: IconName,
    title: SharedString,
    active: bool,
    cx: &App,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement + 'static {
    row(id, active, cx)
        .aria_label(title.clone())
        .justify_center()
        .child(icon(symbol, active, cx))
        .tooltip(move |w, cx| Tooltip::new(title.clone()).build(w, cx))
        .on_click(click)
}
