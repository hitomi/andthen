mod asset;
mod browser;
mod catalog;
mod details;
mod grid;
mod import;
mod inspector;
mod preferences;
mod settings;
mod sidebar;
mod thumbnails;
mod toolbar;

use super::PanelId;
use crate::{
    media_file::Saved,
    preferences::{Layout, Preferences},
    ui::{
        components::{icon_button, icon_menu, shortcut_hint},
        theme::{self, Typography},
        viewer::Viewer,
    },
};
use andthen::library::{Destination, Item, Libraries, Options};
use browser::{Browser, Folder};
use catalog::{Add, DestinationState, LibraryRoot};
use details::Preview;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Icon, Sizable, VirtualListScrollHandle,
    button::{Button, ButtonVariants},
    h_flex,
    menu::PopupMenuItem,
    slider::SliderState,
    spinner::Spinner,
    tree::{TreeItem, TreeState},
    v_flex,
};
use gpui_kit_assets::IconName;
use rust_i18n::t;
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
};
use thumbnails::Thumbnails;

pub(in crate::ui) fn register(cx: &mut App) -> Entity<LibraryPanel> {
    let view = cx.new(LibraryPanel::new);
    let panel = view.downgrade();
    crate::ui::media_output::on_saved(cx, move |saved, cx| {
        let _ = panel.update(cx, |this, cx| match saved {
            Saved::Indexed(item) => this.insert_items([*item], cx),
            Saved::Local(path) => {
                this.pending_folder = path.parent().map(PathBuf::from);
                cx.notify();
            }
            Saved::Unindexed(_) => {}
        });
    });
    view
}

pub(in crate::ui) enum LibraryChange {
    Show,
    Settings,
}

impl EventEmitter<LibraryChange> for LibraryPanel {}

pub(in crate::ui) struct LibraryPanel {
    roots: BTreeMap<i64, LibraryRoot>,
    libraries_loaded: bool,
    loading_catalog: bool,
    destinations: HashMap<Destination, DestinationState>,
    pending_folder: Option<PathBuf>,
    tree: Entity<TreeState>,
    editing: Option<i64>,

    navigation: u64,
    browser: Browser,

    thumbnails: Thumbnails,
    preload_count: usize,
    slider: Entity<SliderState>,
    scroll: UniformListScrollHandle,
    reveal_selection: bool,

    preview: Option<Preview>,
    pub(in crate::ui) immersive: bool,
    strip: VirtualListScrollHandle,
    focus: FocusHandle,
    error: Option<String>,
}

impl LibraryPanel {
    fn new(cx: &mut Context<Self>) -> Self {
        let mut panel = Self {
            roots: BTreeMap::new(),
            libraries_loaded: false,
            loading_catalog: false,
            destinations: HashMap::new(),
            pending_folder: None,
            tree: Self::new_tree(cx),
            editing: None,
            navigation: 0,
            browser: Browser::default(),
            thumbnails: Thumbnails::new(cx),
            preload_count: 0,
            slider: Self::zoom_slider(cx),
            scroll: UniformListScrollHandle::new(),
            reveal_selection: false,
            preview: None,
            immersive: false,
            strip: VirtualListScrollHandle::new(),
            focus: cx.focus_handle(),
            error: None,
        };
        panel.load_libraries(cx.global::<Preferences>().library.scan_on_startup, cx);
        panel
    }

    pub(in crate::ui) fn panel_changed(&mut self, panel: PanelId, cx: &mut Context<Self>) {
        self.navigation += 1;
        let active = panel == PanelId::Library;
        if !active {
            if panel != PanelId::Settings {
                self.leave_settings(cx);
            }
            self.close_preview(cx);
            self.preload_count = 0;
            self.thumbnails.cancel();
            self.thumbnails.trim(0, cx);
        }
        self.highlight_folder(active, cx);
    }

    pub(in crate::ui) fn show_all(&mut self, cx: &mut Context<Self>) {
        self.navigate(None, cx);
    }

    fn navigate(&mut self, folder: Option<Folder>, cx: &mut Context<Self>) {
        self.navigation += 1;
        self.leave_settings(cx);
        self.close_preview(cx);
        self.browse(folder, cx);
        self.highlight_folder(true, cx);
        cx.emit(LibraryChange::Show);
    }

    pub(in crate::ui) fn key_down(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing.is_some() {
            return;
        }
        let Some(action) = crate::keymap::Keymap::action("library", &e.keystroke, cx) else {
            return;
        };
        if e.is_held && !matches!(action, "previous" | "next") {
            return;
        }
        match action {
            "focus" if self.preview.is_some() => self.toggle_focus(cx),
            "back" if self.immersive => self.toggle_focus(cx),
            "preview" if matches!(self.preview, Some(Preview::Ready(Viewer::Video(_)))) => return,
            "back" | "preview" if self.preview.is_some() => self.close_preview(cx),
            "preview" if let Some(ix) = self.selected() => self.open_preview(ix, window, cx),
            "previous" | "next" if self.preview.is_some() => {
                self.step_preview(action == "next", window, cx);
            }
            "refresh" => self.refresh(cx),
            "details" if self.immersive => self.toggle_focus(cx),
            "details" => self.toggle_details(cx),
            _ => {
                let handled = match action {
                    "import" => self.prompt_import(window, cx),
                    _ => self.selected_action(action, window, cx),
                };
                if !handled {
                    return;
                }
            }
        }
        cx.stop_propagation();
    }
}

impl Render for LibraryPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = cx.weak_entity();
        let focus = self.focus.clone();
        window.use_keyed_state("pending-screenshots", cx, move |window, cx| {
            window.focus(&focus, cx);
            Self::check_pending(panel.clone(), cx);
            cx.observe_window_activation(window, move |_, window, cx| {
                if window.is_window_active() {
                    Self::check_pending(panel.clone(), cx);
                }
            })
        });
        if let Some(id) = self.editing
            && let Some(root) = self.roots.get(&id)
            && let Some(page) = &root.draft
        {
            return page.render(id, root, window, cx);
        }
        let (actions, actions_inset) = self.toolbar_actions(window, cx);
        let body = v_flex()
            .size_full()
            .bg(theme::library_background(cx))
            .type_style(theme::LABEL)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::run_asset))
            .child(self.toolbar(actions_inset, cx))
            .when_some(self.error.clone(), |d, error| {
                d.child(
                    h_flex()
                        .px_4()
                        .gap_2()
                        .text_color(cx.theme().danger)
                        .child(div().flex_1().child(error))
                        .child(icon_button(
                            "dismiss",
                            IconName::X,
                            t!("global.dismiss").into_owned(),
                            cx.listener(|this, _, _, cx| {
                                this.error = None;
                                cx.notify()
                            }),
                        )),
                )
            })
            .child(
                div().flex_1().min_h_0().overflow_hidden().child(
                    match (&self.preview, self.selected()) {
                        (Some(preview), Some(ix)) => {
                            self.detail_page(preview, ix, cx).into_any_element()
                        }
                        _ => container_query(cx.processor(|this, size, _, cx| this.grid(size, cx)))
                            .into_any_element(),
                    },
                ),
            );
        self.with_inspector(body, actions_inset, window, cx)
            .child(actions)
    }
}
