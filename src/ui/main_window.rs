use super::{
    components::sidebar,
    panels::{self, Panel},
};
use crate::preferences::Layout;

#[cfg(windows)]
use crate::ui::theme::{self, Typography};
use gpui::{prelude::*, *};
#[cfg(windows)]
use gpui_component::ActiveTheme;
use gpui_kit_assets::IconName;
use rust_i18n::t;

pub(super) struct MainWindow {
    panels: Vec<Panel>,
    libraries: panels::LibraryViews,
    active: usize,
}

impl MainWindow {
    pub(super) fn new(libraries: panels::LibraryViews, cx: &mut Context<Self>) -> Self {
        let panels = panels::register(libraries.view.clone(), cx);
        let mut immersive = false;
        cx.observe(&libraries.view, move |_, panel, cx| {
            let next = panel.read(cx).immersive;
            if next != immersive {
                immersive = next;
                cx.notify();
            }
        })
        .detach();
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

    pub(super) fn show_clipboard(&mut self, cx: &mut Context<Self>) {
        if let Some(index) = self
            .panels
            .iter()
            .position(|panel| panel.title == "clipboard.title")
        {
            self.select_panel(index, cx);
        }
    }

    fn select_panel(&mut self, index: usize, cx: &mut Context<Self>) {
        self.libraries.view.update(cx, |panel, cx| {
            panel.close_preview(cx);
            if !self.panels[index].standalone {
                panel.leave_settings(cx);
            }
        });
        self.active = index;
        if !self.panels[index].standalone && self.libraries.tree.read(cx).selected_index().is_some()
        {
            self.libraries
                .tree
                .update(cx, |tree, cx| tree.set_selected_index(None, cx));
        }
        cx.notify();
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
                cx.listener(move |this, _, _, cx| this.select_panel(index, cx)),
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
            .map(super::track_input_copies)
            .flex()
            .size_full()
            .when(view.entity_id() == self.libraries.view.entity_id(), |d| {
                let library = self.libraries.view.clone();
                d.on_key_down(move |e, window, cx| {
                    library.update(cx, |panel, cx| panel.key_down(e, window, cx))
                })
            })
            .when(
                !active.standalone && !self.libraries.view.read(cx).immersive,
                |d| d.child(self.sidebar(cx)),
            )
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
