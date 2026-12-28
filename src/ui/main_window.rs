use super::{
    components::sidebar,
    panels::{self, Panel},
};
use crate::preferences::Layout;

#[cfg(windows)]
use crate::ui::theme::{self, Typography};
use gpui::{prelude::*, *};
use gpui_component::{ActiveTheme, Icon};
use gpui_kit_assets::IconName;
use rust_i18n::t;

pub(super) struct MainWindow {
    panels: Vec<Panel>,
    libraries: panels::LibraryViews,
    active: usize,
}

pub(super) fn panel_background(cx: &App) -> Rgba {
    rgb(if cx.theme().is_dark() {
        0x1d1e21
    } else {
        0xf7f8fa
    })
}

pub(super) fn sidebar_style(cx: &App) -> Div {
    let dark = cx.theme().is_dark();
    let opacity = if cfg!(target_os = "macos") { 0.7 } else { 1. };
    div()
        .bg(rgb(if dark { 0x25262a } else { 0xeff0f3 }).opacity(opacity))
        .border_color(rgb(if dark { 0x35363a } else { 0xdfe1e5 }))
}

pub(super) fn sidebar_row(id: ElementId, active: bool, cx: &App) -> Stateful<Div> {
    let dark = cx.theme().is_dark();
    let hover = cx.theme().primary.opacity(if dark { 0.14 } else { 0.07 });
    div()
        .id(id)
        .flex()
        .items_center()
        .h(px(34.))
        .flex_shrink_0()
        .rounded(px(8.))
        .overflow_hidden()
        .text_size(px(13.))
        .text_color(rgb(if dark { 0xc7c9ce } else { 0x45474d }))
        .when(!active, |d| d.hover(move |d| d.bg(hover)))
        .when(active, |d| {
            d.bg(rgb(if dark { 0xa9cffa } else { 0xd4e7ff }))
                .text_color(black())
        })
}

pub(super) fn sidebar_icon(icon: IconName, active: bool) -> Icon {
    Icon::new(icon)
        .size(px(17.))
        .when(active, |icon| icon.text_color(rgb(0x0066cc)))
}

impl MainWindow {
    pub(super) fn new(libraries: panels::LibraryViews, cx: &mut Context<Self>) -> Self {
        let panels = panels::register(libraries.view.clone(), cx);
        cx.observe(&libraries.tree, |_, _, cx| cx.notify()).detach();
        Self {
            panels,
            libraries,
            active: 0,
        }
    }

    pub(super) fn back_to_library(&mut self, cx: &mut Context<Self>) {
        self.active = 0;
        cx.notify();
    }

    pub(super) fn close_preview(&self, cx: &mut App) {
        self.libraries
            .view
            .update(cx, |panel, cx| panel.close_preview(cx));
    }

    fn sidebar(&self, cx: &Context<Self>) -> impl IntoElement {
        let collapsed = cx.global::<Layout>().sidebar_collapsed;
        let navigation = if collapsed {
            self.libraries.collapsed.clone()
        } else {
            self.libraries.expanded.clone()
        };
        let in_library = self.libraries.tree.read(cx).selected_index().is_some();
        let mut main = Vec::new();
        let mut footer = Vec::new();
        for (index, panel) in self.panels.iter().enumerate() {
            let title: SharedString = t!(panel.title).into_owned().into();
            let active = index == self.active && !in_library;
            let standalone = panel.standalone;
            let button = sidebar::panel(
                ("panel", index).into(),
                panel.icon,
                title,
                active,
                collapsed,
                cx,
                cx.listener(move |this, _, _, cx| {
                    this.close_preview(cx);
                    this.active = index;
                    if in_library && !standalone {
                        this.libraries
                            .tree
                            .update(cx, |tree, cx| tree.set_selected_index(None, cx));
                    }
                    cx.notify();
                }),
            );
            let rows = if standalone { &mut footer } else { &mut main };
            rows.push(button);
        }

        let label = if collapsed {
            t!("sidebar.expand")
        } else {
            t!("sidebar.collapse")
        };
        footer.push(sidebar::panel(
            "sidebar-toggle".into(),
            IconName::PanelLeft,
            label.into_owned().into(),
            false,
            collapsed,
            cx,
            cx.listener(|_, _, _, cx| {
                Layout::update(cx, |s| s.sidebar_collapsed = !s.sidebar_collapsed);
                cx.notify();
            }),
        ));
        sidebar::navigation(main, navigation, footer, collapsed, cx)
    }
}

impl Render for MainWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = &self.panels[self.active];
        let view = if !active.standalone && self.libraries.tree.read(cx).selected_index().is_some()
        {
            self.libraries.view.clone().into()
        } else {
            active.view.clone()
        };
        let columns = div()
            .flex()
            .size_full()
            .when(!active.standalone, |d| d.child(self.sidebar(cx)))
            .child(div().flex_1().min_w_0().h_full().child(view));
        #[cfg(windows)]
        let columns = div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                gpui_component::TitleBar::new()
                    .bg(cx.theme().sidebar)
                    .child(div().type_style(theme::EMPHASIS).child("AndThen Next")),
            )
            .child(columns.flex_1().min_h_0());
        columns
    }
}
