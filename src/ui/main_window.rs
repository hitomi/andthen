use super::{
    components::sidebar,
    panels::{self, LibraryPanel, Panel, PanelId, library::LibraryChange},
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
    library: Entity<LibraryPanel>,
    active: PanelId,
}

impl MainWindow {
    pub(super) fn new(library: Entity<LibraryPanel>, cx: &mut Context<Self>) -> Self {
        let panels = panels::register(library.clone(), cx);
        let mut immersive = false;
        cx.observe(&library, move |_, panel, cx| {
            let next = panel.read(cx).immersive;
            if next != immersive {
                immersive = next;
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&library, |this, _, event, cx| match event {
            LibraryChange::Show => this.back_to_library(cx),
            LibraryChange::Settings => cx.notify(),
        })
        .detach();
        Self {
            panels,
            library,
            active: PanelId::Library,
        }
    }

    pub(super) fn back_to_library(&mut self, cx: &mut Context<Self>) {
        self.select_panel(PanelId::Library, cx);
    }

    pub(super) fn close_preview(&self, cx: &mut App) {
        self.library.update(cx, |panel, cx| panel.close_preview(cx));
    }

    pub(super) fn show_clipboard(&mut self, cx: &mut Context<Self>) {
        self.select_panel(PanelId::Clipboard, cx);
    }

    fn select_panel(&mut self, id: PanelId, cx: &mut Context<Self>) {
        if id != self.active {
            self.library
                .update(cx, |panel, cx| panel.panel_changed(id, cx));
        }
        self.active = id;
        cx.notify();
    }

    fn sidebar(&self, cx: &Context<Self>) -> impl IntoElement {
        let collapsed = cx.global::<Layout>().sidebar_collapsed;
        let navigation = LibraryPanel::sidebar(&self.library, collapsed, cx);
        let in_folder = self.library.read(cx).in_folder();
        let mut main = Vec::new();
        let mut footer = Vec::new();
        for (index, panel) in self.panels.iter().enumerate() {
            let title: SharedString = t!(panel.title).into_owned().into();
            let id = panel.id;
            let active = id == self.active && !(id == PanelId::Library && in_folder);
            let button = sidebar::panel(
                ("panel", index).into(),
                panel.icon,
                title,
                active,
                collapsed,
                cx,
                cx.listener(move |this, _, _, cx| {
                    if id == PanelId::Library {
                        this.library.update(cx, LibraryPanel::show_all);
                    } else {
                        this.select_panel(id, cx);
                    }
                }),
            );
            let rows = if id == PanelId::Settings {
                &mut footer
            } else {
                &mut main
            };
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
        let active = self
            .panels
            .iter()
            .find(|p| p.id == self.active)
            .expect("registered panel");
        let library_visible = self.active == PanelId::Library;
        let columns = div()
            .map(super::track_input_copies)
            .flex()
            .size_full()
            .when(library_visible, |d| {
                let library = self.library.clone();
                d.on_key_down(move |e, window, cx| {
                    library.update(cx, |panel, cx| panel.key_down(e, window, cx))
                })
            })
            .when(
                self.active != PanelId::Settings
                    && !(library_visible && self.library.read(cx).immersive),
                |d| d.child(self.sidebar(cx)),
            )
            .child(div().flex_1().min_w_0().h_full().child(active.view.clone()));
        #[cfg(windows)]
        let columns = div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                gpui_component::TitleBar::new()
                    .bg(cx.theme().sidebar)
                    .child(div().type_style(theme::EMPHASIS).child("AndThen")),
            )
            .child(columns.flex_1().min_h_0());
        columns
    }
}
