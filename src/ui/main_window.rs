use super::panels::{self, Panel};

use gpui::{prelude::*, *};
use gpui_component::{ActiveTheme, Icon, tooltip::Tooltip};
use gpui_kit_assets::IconName;
use rust_i18n::t;

const COLLAPSED_WIDTH: f32 = if cfg!(target_os = "macos") {
    // The three native buttons span 62 pt, including the gaps.
    62. + 2. * super::TRAFFIC_LIGHT_INSET
} else {
    68.
};

pub(super) struct MainWindow {
    panels: Vec<Panel>,
    libraries: panels::LibraryViews,
    active: usize,
    collapsed: bool,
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
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let (panels, libraries) = panels::register(cx);
        cx.observe(&libraries.tree, |_, _, cx| cx.notify()).detach();
        Self {
            panels,
            libraries,
            active: 0,
            collapsed: false,
        }
    }

    pub(super) fn close_preview(&self, cx: &mut App) {
        self.libraries
            .view
            .update(cx, |panel, cx| panel.close_preview(cx));
    }

    fn sidebar(&self, cx: &Context<Self>) -> impl IntoElement {
        let motion = SpringAnimation::new(SpringConfig::new(900., 60., 1.)).to(!self.collapsed);
        let row = |id: ElementId, label: SharedString, active| {
            sidebar_row(id, active, cx)
                .aria_label(label.clone())
                .mx(px(10.))
                .when(self.collapsed, |d| {
                    d.tooltip(move |w, cx| Tooltip::new(label.clone()).build(w, cx))
                })
        };
        let navigation = if self.collapsed {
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
            let button = row(("panel", index).into(), title.clone(), active).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.close_preview(cx);
                    this.active = index;
                    if in_library {
                        this.libraries
                            .tree
                            .update(cx, |tree, cx| tree.set_selected_index(None, cx));
                    }
                    cx.notify();
                },
            ));
            let rows = if panel.footer { &mut footer } else { &mut main };
            let icon = sidebar_icon(panel.icon, active);
            rows.push((button, icon, title));
        }

        let label = if self.collapsed {
            t!("sidebar.expand")
        } else {
            t!("sidebar.collapse")
        };
        let toggle = row("sidebar-toggle".into(), label.into_owned().into(), false).on_click(
            cx.listener(|this, _, _, cx| {
                this.collapsed = !this.collapsed;
                cx.notify();
            }),
        );

        footer.push((
            toggle,
            Icon::new(IconName::PanelLeft),
            t!("sidebar.collapse").into_owned().into(),
        ));

        sidebar_style(cx)
            .flex()
            .flex_col()
            .flex_shrink_0()
            .h_full()
            .pt(px(if cfg!(windows) { 7.5 } else { 49. }))
            .pb(px(10.))
            .gap(px(3.))
            .border_r_1()
            .with_spring("sidebar", motion, move |sidebar, phase| {
                let render_row = |(button, icon, title): (Stateful<Div>, Icon, SharedString)| {
                    button
                        .child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .w(phase.interpolate(px(COLLAPSED_WIDTH - 20.), px(36.)))
                                .justify_center()
                                .child(icon.size(px(17.))),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .opacity(phase.interpolate_between_clamped(0.55..=1., 0., 1.))
                                .child(title),
                        )
                };
                sidebar
                    .w(phase.interpolate(px(COLLAPSED_WIDTH), px(220.)))
                    .children(main.into_iter().map(render_row))
                    .child(div().flex_1().min_h_0().overflow_hidden().child(navigation))
                    .children(footer.into_iter().map(render_row))
            })
    }
}

impl Render for MainWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = &self.panels[self.active];
        let view = if self.libraries.tree.read(cx).selected_index().is_some() {
            self.libraries.view.clone().into()
        } else {
            active.view.clone()
        };
        #[cfg(windows)]
        let dark = cx.theme().is_dark();
        #[cfg(windows)]
        let sidebar = rgb(if dark { 0x25262a } else { 0xeff0f3 });
        let columns = div().flex().size_full().child(self.sidebar(cx)).child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .min_w_0()
                .h_full()
                .when(view.entity_id() != self.libraries.view.entity_id(), |d| {
                    d.bg(panel_background(cx)).child(
                        div()
                            .flex()
                            .items_center()
                            .h(px(49.))
                            .px(px(16.))
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(t!(active.title).into_owned()),
                    )
                })
                .child(div().flex_1().min_h_0().child(view)),
        );
        #[cfg(windows)]
        let columns = div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                gpui_component::TitleBar::new().bg(sidebar).child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("AndThen Next"),
                ),
            )
            .child(columns.flex_1().min_h_0());
        columns
    }
}
