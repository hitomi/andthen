mod details;
mod grid;
mod inspector;
mod preferences;
mod settings;
mod sidebar;

use super::LibraryViews;
use crate::ui::{
    actions, pin,
    theme::{self, Typography},
    viewer::{Source, Viewer},
};
use crate::{
    media_file::{self, Saved},
    preferences::{Layout, Preferences},
    ui::components::{ICON_BUTTON_SIZE, icon_button, icon_menu, inactive_icon, shortcut_hint},
};
use andthen_next::{
    Content,
    library::{Destination, Item, Libraries, Options, Query},
};
use anyhow::Result;
use details::Preview;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Icon, Sizable, VirtualListScrollHandle,
    button::{Button, ButtonVariants},
    empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle},
    h_flex,
    menu::PopupMenuItem,
    resizable::{ResizableState, h_resizable, resizable_panel},
    slider::{Slider, SliderEvent, SliderState},
    spinner::Spinner,
    tree::{TreeEvent, TreeItem, TreeState},
    v_flex,
};
use gpui_kit_assets::IconName;
use hashlink::LinkedHashMap;
use rust_i18n::t;
use sidebar::Add;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};

pub(in crate::ui) fn register(cx: &mut App) -> LibraryViews {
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
    LibraryViews {
        expanded: cx.new(|_| sidebar::Sidebar(view.clone())).into(),
        collapsed: cx.new(|_| sidebar::Icons(view.clone())).into(),
        tree: view.read(cx).tree.clone(),
        view,
    }
}

const PAGE: usize = 200;
const ZOOM_WIDTH: Pixels = px(120.);
const FOOTER_HEIGHT: Pixels = px(40.);

#[derive(Clone, Hash, PartialEq, Eq)]
struct ThumbnailKey {
    library: i64,
    path: PathBuf,
    modified_ns: i64,
    bytes: u64,
}

impl From<&Item> for ThumbnailKey {
    fn from(item: &Item) -> Self {
        Self {
            library: item.library,
            path: item.path.clone(),
            modified_ns: item.modified_ns,
            bytes: item.bytes,
        }
    }
}

struct LibraryRoot {
    node: TreeItem,
    path: PathBuf,
    options: Options,
    draft: Option<settings::LibraryPage>,
    offline: bool,
    scanning: bool,
    importing: bool,
}

impl LibraryRoot {
    fn update_label(&mut self) {
        self.node.label = if self.offline {
            format!("{} · {}", self.options.name, t!("library.offline")).into()
        } else {
            self.options.name.clone().into()
        };
    }

    fn new(id: i64, path: PathBuf, options: Options) -> Self {
        Self {
            path,
            node: TreeItem::new(format!("{id}/"), options.name.clone()),
            options,
            draft: None,
            offline: false,
            scanning: false,
            importing: false,
        }
    }
}

pub(in crate::ui) struct LibraryPanel {
    roots: BTreeMap<i64, LibraryRoot>,
    libraries_loaded: bool,
    destinations: HashMap<Destination, i64>,
    pending_folder: Option<PathBuf>,
    tree: Entity<TreeState>,
    scope: Option<SharedString>,
    loaded_scope: Option<SharedString>,
    items: Vec<Item>,
    selected: Option<usize>,
    editing: Option<i64>,
    preview: Option<Preview>,
    pub(in crate::ui) immersive: bool,
    strip: VirtualListScrollHandle,
    reveal_selection: bool,
    focus: FocusHandle,
    slider: Entity<SliderState>,
    preload_count: usize,
    switching: bool,
    scroll: UniformListScrollHandle,
    thumbnails: LinkedHashMap<ThumbnailKey, Option<Arc<RenderImage>>>,
    pending: Vec<ThumbnailKey>,
    loader: Option<Task<()>>,
    page: Option<Task<()>>,
    more: bool,
    error: Option<String>,
}

impl LibraryPanel {
    pub(super) fn thumbnail_bytes(&self) -> usize {
        self.thumbnails
            .values()
            .flatten()
            .filter_map(|image| image.as_bytes(0))
            .map(<[u8]>::len)
            .sum()
    }

    fn new(cx: &mut Context<Self>) -> Self {
        let mut limit = cx.global::<Preferences>().library.thumbnail_cache_mib;
        cx.observe_global::<Preferences>(move |this, cx| {
            let next = cx.global::<Preferences>().library.thumbnail_cache_mib;
            if limit != next {
                limit = next;
                this.trim(0, cx);
                cx.notify();
            }
        })
        .detach();
        let tree = cx.new(|cx| TreeState::new(cx));
        cx.subscribe(&tree, |this, _, event, cx| {
            if let TreeEvent::Expanded(id) = event {
                this.expand(id.clone(), cx);
            }
        })
        .detach();
        cx.observe(&tree, |this, tree, cx| {
            let item = tree.read(cx).selected_item().map(|i| i.id.clone());
            if item != this.scope {
                this.scope = item;
                this.browse(cx);
            }
        })
        .detach();
        let slider = cx.new(|cx| {
            SliderState::new()
                .min(110.)
                .max(300.)
                .step(1.)
                .default_value(cx.global::<Layout>().thumbnail_size.clamp(110., 300.))
        });
        cx.subscribe(&slider, |_, _, event, cx| {
            if let SliderEvent::Release(value) = event {
                Layout::update(cx, |s| s.thumbnail_size = value.start());
            }
            cx.notify();
        })
        .detach();
        let mut panel = Self {
            roots: BTreeMap::new(),
            libraries_loaded: false,
            destinations: HashMap::new(),
            pending_folder: None,
            tree,
            scope: None,
            loaded_scope: None,
            items: vec![],
            selected: None,
            editing: None,
            preview: None,
            immersive: false,
            strip: VirtualListScrollHandle::new(),
            reveal_selection: false,
            focus: cx.focus_handle(),
            slider,
            preload_count: 0,
            switching: false,
            scroll: UniformListScrollHandle::new(),
            thumbnails: LinkedHashMap::new(),
            pending: vec![],
            loader: None,
            page: None,
            more: false,
            error: None,
        };
        panel.load_libraries(cx.global::<Preferences>().library.scan_on_startup, cx);
        panel
    }

    fn load_libraries(&mut self, rescan: bool, cx: &mut Context<Self>) {
        self.switching = true;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async {
                    let libraries = Libraries::local()?;
                    let mut destinations = HashMap::new();
                    for destination in [Destination::Screenshots, Destination::Clipboard] {
                        if let Some(library) = libraries.destination(destination)? {
                            destinations.insert(destination, library.id());
                        }
                    }
                    let roots = libraries
                        .list()?
                        .into_iter()
                        .map(|lib| (lib.id(), lib.root().to_owned(), lib.options().clone()))
                        .collect::<Vec<_>>();
                    Ok::<_, anyhow::Error>((roots, destinations))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((roots, destinations)) => {
                        this.libraries_loaded = true;
                        this.destinations = destinations;
                        for (id, path, options) in roots {
                            this.roots
                                .entry(id)
                                .or_insert_with(|| LibraryRoot::new(id, path, options));
                        }
                        this.sync_tree(cx);
                        this.reload(cx);
                        this.scan_all(rescan, cx);
                    }
                    Err(err) => {
                        this.switching = false;
                        this.error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn check_pending(this: WeakEntity<Self>, cx: &mut App) {
        cx.spawn(async move |cx| {
            let folder = cx
                .background_spawn(async { media_file::pending_folder() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.pending_folder != folder {
                    this.pending_folder = folder;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn scan_all(&mut self, rescan: bool, cx: &mut Context<Self>) {
        self.error = None;
        for id in self.roots.keys().copied().collect::<Vec<_>>() {
            self.scan(id, rescan, cx);
        }
    }

    fn scan(&mut self, id: i64, rescan: bool, cx: &mut Context<Self>) {
        let Some(root) = self.roots.get_mut(&id) else {
            return;
        };
        if root.scanning {
            return;
        }
        root.scanning = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let libraries = Libraries::local()?;
                    let library = libraries.get(id)?;
                    if !library.online() {
                        return Ok(None);
                    }
                    let changed = rescan && library.rescan()?;
                    let folders = library.has_subdirectories(std::path::Path::new(""))?;
                    Ok::<_, anyhow::Error>(Some((changed, folders)))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(root) = this.roots.get_mut(&id) else {
                    return;
                };
                root.scanning = false;
                match result {
                    Ok(status) => {
                        let was_offline = root.offline;
                        root.offline = status.is_none();
                        root.update_label();
                        if let Some((_, folders)) = status {
                            if !folders {
                                root.node.children.clear();
                            }
                            root.node.clone().folder(folders);
                        }
                        this.sync_tree(cx);
                        if let Some((changed, _)) = status {
                            this.refresh_expanded(id, cx);
                            if (changed || was_offline)
                                && this
                                    .scope
                                    .as_deref()
                                    .is_none_or(|key| sidebar::location(key).0 == id)
                            {
                                this.reload(cx);
                            }
                        }
                    }
                    Err(err) => this.error = Some(format!("{} · {err}", root.options.name)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::ui) fn close_preview(&mut self, cx: &mut Context<Self>) {
        self.immersive = false;
        if self.preview.take().is_some() {
            self.reveal_selection = true;
        }
        cx.notify();
    }

    fn asset_path(&self, id: i64, path: PathBuf, cx: &App) -> Task<Result<PathBuf>> {
        let Some(root) = self.roots.get(&id) else {
            return Task::ready(Err(anyhow::anyhow!("Library not mounted")));
        };
        let root = root.path.clone();
        cx.background_spawn(async move { andthen_next::library::resolve(&root, &path) })
    }

    fn browse(&mut self, cx: &mut Context<Self>) {
        self.leave_settings(cx);
        self.close_preview(cx);
        self.selected = None;
        self.reveal_selection = false;
        self.scroll = UniformListScrollHandle::new();
        self.reload(cx);
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        // Keep the current frame until the new page and its cached previews are ready.
        self.switching = true;
        self.loader = None;
        self.page = None;
        self.more = true;
        self.next_page(cx);
        cx.notify();
    }

    fn next_page(&mut self, cx: &mut Context<Self>) {
        if !self.more || self.page.is_some() {
            return;
        }
        let after = if self.switching {
            None
        } else {
            self.items.last().map(Item::sort_key)
        };
        let preload = if self.switching {
            self.preload_count
        } else {
            0
        };
        let cached: HashSet<_> = if self.switching {
            self.thumbnails.retain(|_, image| image.is_some());
            self.thumbnails.keys().cloned().collect()
        } else {
            HashSet::new()
        };
        let limit = if self.switching && self.selected.is_some() {
            self.items.len().max(PAGE)
        } else {
            PAGE.max(preload)
        };
        let renderer = cx.svg_renderer();
        let scope = self.scope.as_deref().map(sidebar::location);
        self.page = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let libraries = Libraries::local()?;
                    let query = Query {
                        after,
                        limit: Some(limit),
                        recursive: true,
                        ..Default::default()
                    };
                    let items = match scope {
                        Some((id, path)) => libraries.get(id)?.query(&Query {
                            directory: Some(&path),
                            ..query
                        }),
                        None => libraries.query(&query),
                    }?;
                    let mut previews = Vec::new();
                    for item in items.iter().take(preload).filter(|i| i.kind == "image") {
                        let key = ThumbnailKey::from(item);
                        if !cached.contains(&key)
                            && let Some(bytes) = libraries.cached_thumbnail(item)
                            && let Some(image) = grid::decode(bytes, &renderer)
                        {
                            previews.push((key, Some(image)));
                        }
                    }
                    Ok::<_, anyhow::Error>((items, previews))
                })
                .await;
            this.update(cx, |this, cx| {
                this.page = None;
                let replacing = std::mem::take(&mut this.switching);
                match result {
                    Ok((items, previews)) => {
                        this.thumbnails.extend(previews);
                        this.more = items.len() == limit;
                        if replacing {
                            this.loaded_scope = this.scope.clone();
                            this.pending.clear();
                            let previous =
                                this.selected.map(|ix| ThumbnailKey::from(&this.items[ix]));
                            this.items = items;
                            this.reselect(previous, cx);
                            if this.items.is_empty() {
                                this.trim(0, cx);
                            }
                        } else {
                            this.items.extend(items);
                        }
                    }
                    Err(e) => {
                        // A failed refresh must not hide the assets the user is viewing.
                        if this.loaded_scope != this.scope {
                            this.items.clear();
                            this.pending.clear();
                        }
                        this.more = false;
                        this.error = Some(e.to_string());
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn toolbar(
        &self,
        preview: bool,
        actions_inset: Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let title: SharedString = if preview {
            self.selected
                .and_then(|ix| self.items.get(ix))
                .map(grid::title)
                .unwrap_or_default()
                .into()
        } else {
            self.tree
                .read(cx)
                .selected_item()
                .map(|i| i.label.clone())
                .unwrap_or_else(|| t!("library.all").into_owned().into())
        };
        let scanning = match self.scope.as_deref() {
            Some(key) => self
                .roots
                .get(&sidebar::location(key).0)
                .is_some_and(|root| root.scanning),
            None => self.roots.values().any(|root| root.scanning),
        };
        h_flex()
            .h(theme::LIBRARY_HEADER_HEIGHT)
            .flex_shrink_0()
            .px_4()
            .gap_2()
            .when(self.immersive && cfg!(target_os = "macos"), |d| {
                d.pl(crate::ui::components::sidebar::COLLAPSED)
            })
            .when(preview, |d| {
                d.child(icon_button(
                    "back",
                    IconName::ArrowLeft,
                    shortcut_hint(t!("library.back").into_owned(), "library", "back", cx),
                    cx.listener(|this, _, _, cx| this.close_preview(cx)),
                ))
            })
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .type_style(theme::EMPHASIS)
                    .child(title),
            )
            .when(preview, |d| {
                let pos = self.selected.unwrap_or_default() + 1;
                d.child(
                    div()
                        .type_style(theme::CAPTION)
                        .text_color(cx.theme().muted_foreground)
                        .child(format!(
                            "{pos} / {}{}",
                            self.items.len(),
                            if self.more { "+" } else { "" }
                        )),
                )
            })
            .when_some(
                self.pending_folder.clone().filter(|_| !preview),
                |d, path| {
                    d.child(
                        Button::new("pending-screenshots")
                            .small()
                            .ghost()
                            .icon(IconName::Folder)
                            .label(t!("library.pending").into_owned())
                            .on_click(move |_, _, cx| cx.open_with_system(&path)),
                    )
                },
            )
            .when(scanning && !preview, |d| {
                d.child(Spinner::new().small())
                    .child(t!("library.scanning").into_owned())
            })
            .when(
                self.immersive || (!cx.global::<Layout>().details && !self.roots.is_empty()),
                |d| d.pr(actions_inset),
            )
    }

    fn import_targets(&self) -> Vec<(i64, String, bool)> {
        let scope = self.scope.as_deref().map(sidebar::location);
        self.roots
            .iter()
            .filter(|(id, root)| {
                !root.offline
                    && !root.options.read_only
                    && scope.as_ref().is_none_or(|(lib, _)| lib == *id)
            })
            .map(|(&id, root)| (id, root.options.name.clone(), root.importing))
            .collect()
    }

    fn import_button(&self, cx: &Context<Self>) -> AnyElement {
        let targets = self.import_targets();
        let hint = shortcut_hint(t!("library.import").into_owned(), "library", "import", cx);
        let id = "import-assets";
        match targets.as_slice() {
            [] => inactive_icon(
                id,
                IconName::Plus,
                t!("library.unavailable").into_owned(),
                false,
            )
            .into_any_element(),
            [(_, _, true)] => inactive_icon(id, IconName::Plus, hint, true).into_any_element(),
            [(target, _, false)] => {
                let target = *target;
                icon_button(
                    id,
                    IconName::Plus,
                    hint,
                    cx.listener(move |this, _, _, cx| this.import(target, cx)),
                )
                .into_any_element()
            }
            _ => {
                let view = cx.weak_entity();
                icon_menu(id, IconName::Plus, hint, move |mut menu, _, _| {
                    for (id, name, importing) in &targets {
                        let view = view.clone();
                        let id = *id;
                        menu = menu.item(
                            PopupMenuItem::new(name.clone())
                                .disabled(*importing)
                                .on_click(move |_, _, cx| {
                                    let _ = view.update(cx, |this, cx| this.import(id, cx));
                                }),
                        );
                    }
                    menu
                })
                .into_any_element()
            }
        }
    }

    fn import(&mut self, id: i64, cx: &mut Context<Self>) {
        if self
            .roots
            .get(&id)
            .is_none_or(|root| root.importing || root.options.read_only || root.offline)
        {
            return;
        }
        let dir = self
            .scope
            .as_deref()
            .map(sidebar::location)
            .filter(|(lib, path)| *lib == id && !path.as_os_str().is_empty())
            .map(|(_, path)| path);
        let files = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(t!("library.import").into_owned().into()),
        });
        if let Some(root) = self.roots.get_mut(&id) {
            root.importing = true;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result: Result<(Vec<Item>, Vec<String>)> = async {
                let Some(paths) = files.await?? else {
                    return Ok((Vec::new(), Vec::new()));
                };
                cx.background_spawn(async move {
                    let libraries = Libraries::local()?;
                    let library = libraries.get(id)?;
                    let mut added = Vec::new();
                    let mut failures = Vec::new();
                    for path in paths {
                        match library.import(&path, dir.as_deref()) {
                            Ok(dest) => match library.get(&dest) {
                                Ok(Some(item)) => added.push(item),
                                _ => failures.push(
                                    t!("library.unindexed", path = dest.display()).into_owned(),
                                ),
                            },
                            Err(error) => failures.push(format!("{} · {error}", path.display())),
                        }
                    }
                    Ok((added, failures))
                })
                .await
            }
            .await;
            this.update(cx, |this, cx| {
                if let Some(root) = this.roots.get_mut(&id) {
                    root.importing = false;
                }
                match result {
                    Err(e) => this.error = Some(e.to_string()),
                    Ok((added, failures)) => {
                        this.error = (!failures.is_empty()).then(|| failures.join("\n"));
                        this.insert_items(added, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn insert_items(&mut self, added: impl IntoIterator<Item = Item>, cx: &mut Context<Self>) {
        let scope = self.scope.as_deref().map(sidebar::location);
        let mut folders = HashSet::new();
        let mut updates = HashMap::new();
        for item in added {
            if let Some(parent) = item.path.parent().filter(|p| !p.as_os_str().is_empty())
                && folders.insert((item.library, parent.to_owned()))
            {
                self.refresh_folders(item.library, parent, cx);
            }
            if let Some((library, folder)) = &scope
                && (*library != item.library || !item.path.starts_with(folder))
            {
                continue;
            }
            updates
                .entry(item.library)
                .or_insert_with(HashMap::new)
                .insert(item.path.clone(), item);
        }
        if updates.is_empty() {
            return;
        }
        // A pending page may contain an older version of the same recording.
        let paging = self.page.take().is_some();
        if !self.switching {
            let selected = self.selected.map(|ix| ThumbnailKey::from(&self.items[ix]));
            let end = self.items.last().filter(|_| self.more).map(Item::sort_key);
            self.items.retain(|item| {
                !updates
                    .get(&item.library)
                    .is_some_and(|paths| paths.contains_key(&item.path))
            });
            self.items.extend(
                updates
                    .into_values()
                    .flat_map(HashMap::into_values)
                    .filter(|item| end.is_none_or(|key| item.sort_key() <= key)),
            );
            self.items.sort_by_key(Item::sort_key);
            self.reselect(selected, cx);
        }
        if self.switching || paging || self.items.is_empty() {
            self.next_page(cx);
        }
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        Self::check_pending(cx.weak_entity(), cx);
        if self.libraries_loaded {
            self.reload(cx);
            self.scan_all(true, cx);
        } else if !self.switching {
            self.load_libraries(true, cx);
        }
    }

    fn toggle_details(&mut self, cx: &mut Context<Self>) {
        Layout::update(cx, |s| s.details = !s.details);
        cx.notify();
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
            "preview" if let Some(ix) = self.selected => self.open_preview(ix, window, cx),
            "previous" | "next" if self.preview.is_some() => {
                self.step_preview(action == "next", window, cx);
            }
            "refresh" => self.refresh(cx),
            "details" if self.immersive => self.toggle_focus(cx),
            "details" => self.toggle_details(cx),
            "pin" | "edit-image" => self.selected_action(action, window, cx),
            "import" => {
                let targets = self
                    .import_targets()
                    .into_iter()
                    .filter(|(_, _, busy)| !busy)
                    .collect::<Vec<_>>();
                match targets.as_slice() {
                    [] => return,
                    [(id, _, _)] => self.import(*id, cx),
                    _ => {
                        let mut choices = targets
                            .iter()
                            .map(|(_, name, _)| PromptButton::Other(name.clone().into()))
                            .collect::<Vec<_>>();
                        choices.push(PromptButton::Cancel(
                            t!("global.cancel").into_owned().into(),
                        ));
                        let choice = window.prompt(
                            PromptLevel::Info,
                            &t!("library.import"),
                            None,
                            &choices,
                            cx,
                        );
                        cx.spawn(async move |this, cx| {
                            if let Ok(i) = choice.await
                                && let Some(&(id, _, _)) = targets.get(i)
                            {
                                let _ = this.update(cx, |panel, cx| panel.import(id, cx));
                            }
                        })
                        .detach();
                    }
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn actions(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let mut actions = Vec::new();
        if self.roots.is_empty() {
            return actions;
        }
        let library = self
            .scope
            .as_deref()
            .map(|key| sidebar::location(key).0)
            .or_else(|| self.selected.map(|ix| self.items[ix].library));
        if self.preview.is_none()
            && let Some(id) = library
        {
            actions.push(
                icon_button(
                    "library-settings",
                    IconName::Settings,
                    t!("library.settings").into_owned(),
                    cx.listener(move |this, _, _, cx| this.open_settings(id, cx)),
                )
                .into_any_element(),
            );
        }
        if self.preview.is_some() {
            if !self.immersive && !cx.global::<Layout>().details {
                actions.extend(self.asset_buttons(cx));
            }
            let (icon, label) = if self.immersive {
                (IconName::Shrink, t!("library.exit_focus"))
            } else {
                (IconName::Expand, t!("library.focus"))
            };
            actions.push(
                icon_button(
                    "focus",
                    icon,
                    shortcut_hint(label.into_owned(), "library", "focus", cx),
                    cx.listener(|this, _, _, cx| this.toggle_focus(cx)),
                )
                .into_any_element(),
            );
            if self.immersive {
                return actions;
            }
        } else {
            actions.push(
                icon_button(
                    "refresh",
                    IconName::RefreshCw,
                    shortcut_hint(t!("library.refresh").into_owned(), "library", "refresh", cx),
                    cx.listener(|this, _, _, cx| this.refresh(cx)),
                )
                .into_any_element(),
            );
            actions.push(self.import_button(cx));
        }
        actions.push(
            icon_button(
                "details",
                IconName::PanelRight,
                shortcut_hint(t!("library.details").into_owned(), "library", "details", cx),
                cx.listener(|this, _, _, cx| this.toggle_details(cx)),
            )
            .into_any_element(),
        );
        actions
    }

    fn browser(&mut self, mut viewport: Size<Pixels>, cx: &Context<Self>) -> AnyElement {
        viewport.height = (viewport.height - FOOTER_HEIGHT).max(px(0.));
        let Some(grid) = self.grid(viewport, cx) else {
            if self.switching || self.page.is_some() {
                return div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Spinner::new())
                    .into_any_element();
            }
            let first = self.roots.is_empty();
            let header = EmptyHeader::new()
                .title(
                    EmptyTitle::new().child(
                        if first {
                            t!("library.add")
                        } else {
                            t!("library.empty")
                        }
                        .into_owned(),
                    ),
                )
                .when(first, |h| {
                    h.description(
                        EmptyDescription::new().child(t!("library.screenshot_hint").into_owned()),
                    )
                });
            return Empty::new()
                .size_full()
                .header(header)
                .when(first, |e| {
                    e.content(
                        EmptyContent::new().child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("create")
                                        .primary()
                                        .label(t!("library.create").into_owned())
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            Self::pick(
                                                Add::Create,
                                                Some(Destination::Screenshots),
                                                cx,
                                            )
                                        })),
                                )
                                .child(
                                    Button::new("mount")
                                        .label(t!("library.mount").into_owned())
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            Self::pick(
                                                Add::Mount,
                                                Some(Destination::Screenshots),
                                                cx,
                                            )
                                        })),
                                ),
                        ),
                    )
                })
                .into_any_element();
        };
        let count = format!("{}{}", self.items.len(), if self.more { "+" } else { "" });
        v_flex()
            .size_full()
            .child(grid)
            .child(
                h_flex()
                    .h(FOOTER_HEIGHT)
                    .flex_shrink_0()
                    .px_4()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .text_color(cx.theme().muted_foreground)
                    .justify_between()
                    .child(t!("library.count", count = count).into_owned())
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Icon::new(IconName::LayoutGrid).size(theme::ICON))
                            .child(
                                div().w(ZOOM_WIDTH).child(
                                    Slider::new(&self.slider)
                                        .accessibility_label(t!("library.zoom").into_owned()),
                                ),
                            ),
                    ),
            )
            .into_any_element()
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
        let actions = self.actions(cx);
        let space = cx.theme().spacing_tokens();
        let actions_inset =
            space.lg + (ICON_BUTTON_SIZE * window.rem_size() + space.sm) * actions.len() as f32;
        let preview = self.preview.is_some();
        let body = v_flex()
            .size_full()
            .bg(theme::library_background(cx))
            .type_style(theme::LABEL)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::follow_up))
            .on_action(cx.listener(Self::copy_asset))
            .on_action(cx.listener(Self::pin_asset))
            .on_action(cx.listener(Self::edit_image))
            .child(self.toolbar(preview, actions_inset, cx))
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
                    match (&self.preview, self.selected) {
                        (Some(preview), Some(ix)) => {
                            self.detail_page(preview, ix, cx).into_any_element()
                        }
                        _ => container_query(
                            cx.processor(|this, size, _, cx| this.browser(size, cx)),
                        )
                        .into_any_element(),
                    },
                ),
            );
        let actions = h_flex()
            .absolute()
            .top_0()
            .right(space.lg)
            .gap(space.sm)
            .h(theme::LIBRARY_HEADER_HEIGHT)
            .children(actions);
        let surface = div().size_full().relative();
        if self.immersive {
            return surface.child(body).child(actions);
        }
        let details_width = px(220.)..px(420.);
        let split = window.use_keyed_state("details-size", cx, |_, _| ResizableState::default());
        let width = split.read(cx).sizes().get(1).copied().unwrap_or_else(|| {
            px(cx.global::<Layout>().details_width).clamp(details_width.start, details_width.end)
        });
        let content = v_flex()
            .size_full()
            .type_style(theme::LABEL)
            .child(
                h_flex()
                    .h(theme::LIBRARY_HEADER_HEIGHT)
                    .flex_shrink_0()
                    .pl_4()
                    .pr(actions_inset)
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .type_style(theme::EMPHASIS)
                            .child(t!("library.details").into_owned()),
                    ),
            )
            .child(div().flex_1().min_h_0().child(self.info(window, cx)));
        let sidebar = crate::ui::components::sidebar::inspector(cx);
        let motion = SpringAnimation::new(theme::SIDEBAR_SPRING).to(cx.global::<Layout>().details);
        let layout =
            h_flex()
                .size_full()
                .with_spring("library-details", motion, move |row, phase| {
                    let visible = phase.interpolate_clamped(px(0.), width);
                    if visible == width {
                        return row.child(
                            h_resizable("library-split")
                                .with_state(&split)
                                .on_resize(|split, _, cx| {
                                    if let Some(width) = split.read(cx).sizes().get(1).copied() {
                                        Layout::update(cx, |s| s.details_width = width.as_f32());
                                    }
                                })
                                .child(
                                    resizable_panel()
                                        .size_range(px(200.)..px(5000.))
                                        .child(body),
                                )
                                .child(
                                    resizable_panel()
                                        .size(width)
                                        .size_range(details_width)
                                        .child(sidebar.child(content)),
                                ),
                        );
                    }
                    // Clip a full-width inspector so labels and the preview don't reflow mid-slide.
                    row.child(body.flex_1().min_w_0())
                        .when(visible > px(0.), |row| {
                            row.child(div().w(visible).h_full().flex_shrink_0().child(
                                sidebar.child(
                                    content.w(width).opacity(phase.interpolate_between_clamped(
                                        0.35..=1.,
                                        0.,
                                        1.,
                                    )),
                                ),
                            ))
                        })
                });
        surface.child(layout).child(actions)
    }
}
