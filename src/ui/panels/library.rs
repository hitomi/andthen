mod grid;
mod sidebar;

use super::LibraryViews;
use crate::preferences::Preferences;
use crate::ui::{
    theme::{self, Typography},
    viewer::{Source, Viewer},
};
use andthen_next::library::{Item, Libraries, Options, Query};
use anyhow::{Context as _, Result};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Icon, Sizable,
    button::{Button, ButtonVariants},
    empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle},
    h_flex,
    menu::{DropdownMenu, PopupMenuItem},
    resizable::{ResizableState, h_resizable, resizable_panel},
    slider::{Slider, SliderState},
    spinner::Spinner,
    tree::{TreeEvent, TreeItem, TreeState},
    v_flex,
};
use gpui_kit_assets::IconName;
use hashlink::LinkedHashMap;
use rust_i18n::t;
use std::{collections::HashSet, path::PathBuf, sync::Arc};

pub(in crate::ui) fn register(cx: &mut App) -> LibraryViews {
    let view = cx.new(LibraryPanel::new);
    LibraryViews {
        expanded: cx.new(|_| sidebar::Sidebar(view.clone())).into(),
        collapsed: cx.new(|_| sidebar::Icons(view.clone())).into(),
        tree: view.read(cx).tree.clone(),
        view,
    }
}

fn open() -> Result<Libraries> {
    Libraries::open(
        &dirs::data_local_dir()
            .context("Missing local data folder")?
            .join("AndThen Next"),
    )
}

async fn asset_path(id: i64, path: PathBuf, cx: &AsyncApp) -> Result<PathBuf> {
    cx.background_spawn(async move {
        let db = open()?;
        db.get(id)?.resolve(&path)
    })
    .await
}

const PAGE: usize = 200;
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

pub(in crate::ui) struct LibraryPanel {
    roots: Vec<TreeItem>,
    writable: Vec<i64>,
    importing: bool,
    tree: Entity<TreeState>,
    scope: Option<SharedString>,
    items: Vec<Item>,
    selected: Option<usize>,
    viewer: Option<Viewer>,
    loading: Option<Task<()>>,
    focus: FocusHandle,
    details: bool,
    slider: Entity<SliderState>,
    preload_count: usize,
    switching: bool,
    scroll: UniformListScrollHandle,
    thumbnails: LinkedHashMap<ThumbnailKey, Option<Arc<RenderImage>>>,
    pending: Vec<ThumbnailKey>,
    loader: Option<Task<()>>,
    page: Option<Task<()>>,
    more: bool,
    scanning: bool,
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
        let slider = cx.new(|_| {
            SliderState::new()
                .min(110.)
                .max(300.)
                .step(1.)
                .default_value(180.)
        });
        cx.observe(&slider, |_, _, cx| cx.notify()).detach();
        let mut panel = Self {
            roots: vec![],
            writable: vec![],
            importing: false,
            tree,
            scope: None,
            items: vec![],
            selected: None,
            viewer: None,
            loading: None,
            focus: cx.focus_handle(),
            details: false,
            slider,
            preload_count: 0,
            switching: false,
            scroll: UniformListScrollHandle::new(),
            thumbnails: LinkedHashMap::new(),
            pending: vec![],
            loader: None,
            page: None,
            more: false,
            scanning: false,
            error: None,
        };
        panel.scan(None, cx);
        panel
    }

    fn scan(&mut self, add: Option<(PathBuf, bool)>, cx: &mut Context<Self>) {
        if self.scanning {
            return;
        }
        self.scanning = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let db = open()?;
                    let added = match add {
                        Some((path, create)) => Some(
                            if create {
                                db.create(&path, Options::default())?
                            } else {
                                db.mount(&path, Options::default())?
                            }
                            .id(),
                        ),
                        None => None,
                    };
                    let mut roots = vec![];
                    let mut writable = vec![];
                    let mut errors = vec![];
                    for lib in db.list()? {
                        let online = lib.online();
                        if online && !lib.options().read_only {
                            writable.push(lib.id());
                        }
                        if online
                            && (added.is_none() || added == Some(lib.id()))
                            && let Err(e) = lib.rescan()
                        {
                            errors.push(format!("{} · {e}", lib.options().name));
                        }
                        let children = online.then(|| {
                            lib.has_subdirectories(std::path::Path::new(""))
                                .unwrap_or(false)
                        });
                        roots.push((lib.id(), lib.options().name.clone(), children));
                    }
                    Ok::<_, anyhow::Error>((roots, added, errors, writable))
                })
                .await;
            this.update(cx, |this, cx| {
                this.scanning = false;
                match result {
                    Ok((roots, added, errors, writable)) => {
                        this.writable = writable;
                        this.set_roots(roots, added, cx);
                        this.error = (!errors.is_empty()).then(|| errors.join(" · "));
                        this.browse(cx);
                    }
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(in crate::ui) fn close_preview(&mut self, cx: &mut Context<Self>) {
        self.loading = None;
        self.viewer = None;
        cx.notify();
    }

    fn open_preview(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let item = &self.items[ix];
        let id = item.library;
        let path = item.path.clone();
        self.error = None;
        window.focus(&self.focus, cx);
        self.loading = Some(cx.spawn(async move |this, cx| {
            let result = async {
                let path = asset_path(id, path, cx).await?;
                Source::File(path).load(true, cx).await
            }
            .await;
            this.update(cx, |this, cx| {
                this.loading = None;
                match result {
                    Ok(viewer) => this.viewer = Some(viewer),
                    Err(_) => this.error = Some(t!("viewer.unreadable").into_owned()),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn browse(&mut self, cx: &mut Context<Self>) {
        self.close_preview(cx);
        // Keep the current frame until the new page and its cached previews are ready.
        self.switching = true;
        self.loader = None;
        self.page = None;
        self.more = true;
        self.next_page(cx);
        cx.notify();
    }

    fn next_page(&mut self, cx: &mut Context<Self>) {
        if !self.more || self.page.is_some() || self.importing {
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
        let limit = PAGE.max(preload);
        let renderer = cx.svg_renderer();
        let scope = self.scope.as_deref().map(sidebar::location);
        self.page = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let db = open()?;
                    let query = Query {
                        after,
                        limit: Some(limit),
                        recursive: true,
                        ..Default::default()
                    };
                    let items = match scope {
                        Some((id, path)) => db.get(id)?.query(&Query {
                            directory: Some(&path),
                            ..query
                        }),
                        None => db.query(&query),
                    }?;
                    let mut previews = Vec::new();
                    for item in items.iter().take(preload).filter(|i| i.kind == "image") {
                        let key = ThumbnailKey::from(item);
                        if !cached.contains(&key)
                            && let Some(bytes) = db.cached_thumbnail(item)?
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
                if this.switching {
                    this.switching = false;
                    this.scroll = UniformListScrollHandle::new();
                    this.items.clear();
                    this.selected = None;
                    this.pending.clear();
                    if result.as_ref().is_ok_and(|(items, _)| items.is_empty()) {
                        this.trim(0, cx);
                    }
                }
                match result {
                    Ok((items, previews)) => {
                        this.thumbnails.extend(previews);
                        this.more = items.len() == limit;
                        this.items.extend(items);
                    }
                    Err(e) => {
                        this.more = false;
                        this.error = Some(e.to_string());
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn toolbar(&self, preview: bool, cx: &Context<Self>) -> impl IntoElement {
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
        h_flex()
            .h(px(49.))
            .flex_shrink_0()
            .px_4()
            .gap_2()
            .when(preview, |d| {
                d.child(
                    Button::new("back")
                        .ghost()
                        .small()
                        .icon(IconName::ArrowLeft)
                        .tooltip(t!("library.back").into_owned())
                        .on_click(cx.listener(|this, _, _, cx| this.close_preview(cx))),
                )
            })
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .type_style(theme::EMPHASIS)
                    .child(title),
            )
            .when(self.scanning, |d| {
                d.child(Spinner::new().small())
                    .child(t!("library.scanning").into_owned())
            })
            .when(!self.details && !self.roots.is_empty(), |d| d.pr(px(128.)))
    }

    fn import_button(&self, cx: &Context<Self>) -> AnyElement {
        let scope = self.scope.as_deref().map(sidebar::location);
        let button = Button::new("import-assets")
            .ghost()
            .small()
            .icon(IconName::Plus)
            .loading(self.importing);
        let target = match scope {
            Some((id, path)) if self.writable.contains(&id) => Some((id, path)),
            Some(_) => None,
            None if self.writable.len() == 1 => Some((self.writable[0], PathBuf::new())),
            None if !self.writable.is_empty() => {
                let view = cx.weak_entity();
                let targets: Vec<_> = self
                    .roots
                    .iter()
                    .filter_map(|root| {
                        let id = sidebar::location(&root.id).0;
                        self.writable
                            .contains(&id)
                            .then(|| (id, root.label.clone()))
                    })
                    .collect();
                return button
                    .tooltip(t!("library.import").into_owned())
                    .dropdown_menu(move |mut menu, _, _| {
                        for (id, name) in &targets {
                            let view = view.clone();
                            let id = *id;
                            menu = menu.item(PopupMenuItem::new(name.clone()).on_click(
                                move |_, _, cx| {
                                    view.update(cx, |this, cx| this.import(id, None, cx)).ok();
                                },
                            ));
                        }
                        menu
                    })
                    .into_any_element();
            }
            None => None,
        };
        let Some((id, path)) = target else {
            return button
                .disabled(true)
                .tooltip(t!("library.unavailable").into_owned())
                .into_any_element();
        };
        button
            .tooltip(t!("library.import").into_owned())
            .on_click(cx.listener(move |this, _, _, cx| {
                let dir = (!path.as_os_str().is_empty()).then(|| path.clone());
                this.import(id, dir, cx);
            }))
            .into_any_element()
    }

    fn import(&mut self, id: i64, dir: Option<PathBuf>, cx: &mut Context<Self>) {
        let files = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(t!("library.import").into_owned().into()),
        });
        // A page requested before the insert would use an out-of-date offset.
        self.page = None;
        self.importing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result: Result<(Vec<Item>, Vec<String>)> = async {
                let Some(paths) = files.await?? else {
                    return Ok((Vec::new(), Vec::new()));
                };
                cx.background_spawn(async move {
                    let db = open()?;
                    let library = db.get(id)?;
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
                this.importing = false;
                match result {
                    Err(e) => this.error = Some(e.to_string()),
                    Ok((added, failures)) => {
                        this.error = (!failures.is_empty()).then(|| failures.join("\n"));
                        if added.iter().any(|item| item.path.components().count() > 1)
                            && let Some(root) =
                                this.roots.iter().find(|r| sidebar::location(&r.id).0 == id)
                            && !root.is_folder()
                        {
                            root.clone().folder(true);
                            this.sync_tree(cx);
                        }
                        let scope = this.scope.as_deref().map(sidebar::location);
                        for item in added {
                            if this.switching {
                                break;
                            }
                            if let Some((library, folder)) = &scope
                                && (*library != item.library || !item.path.starts_with(folder))
                            {
                                continue;
                            }
                            let ix = this
                                .items
                                .partition_point(|old| old.sort_key() < item.sort_key());
                            // Unloaded rows belong to the next page, not the end of this one.
                            if this.more && ix == this.items.len() {
                                continue;
                            }
                            this.items.insert(ix, item);
                            if let Some(selected) = &mut this.selected
                                && *selected >= ix
                            {
                                *selected += 1;
                            }
                        }
                    }
                }
                if this.switching || this.items.is_empty() {
                    this.next_page(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn actions(&self, cx: &Context<Self>) -> impl IntoElement {
        h_flex()
            .flex_shrink_0()
            .gap_2()
            .child(
                Button::new("refresh")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .tooltip(t!("library.refresh").into_owned())
                    .on_click(cx.listener(|this, _, _, cx| this.scan(None, cx))),
            )
            .child(self.import_button(cx))
            .child(
                Button::new("details")
                    .ghost()
                    .small()
                    .icon(IconName::PanelRight)
                    .tooltip(t!("library.details").into_owned())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.details = !this.details;
                        cx.notify()
                    })),
            )
    }

    fn browser(&mut self, mut viewport: Size<Pixels>, cx: &Context<Self>) -> AnyElement {
        viewport.height = (viewport.height - FOOTER_HEIGHT).max(px(0.));
        let Some(grid) = self.grid(viewport, cx) else {
            if self.scanning || self.page.is_some() || self.importing {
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
                    h.description(EmptyDescription::new().child(t!("library.hint").into_owned()))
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
                                        .on_click(cx.listener(|_, _, _, cx| Self::pick(true, cx))),
                                )
                                .child(
                                    Button::new("mount")
                                        .label(t!("library.mount").into_owned())
                                        .on_click(cx.listener(|_, _, _, cx| Self::pick(false, cx))),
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
                            .child(Icon::new(IconName::LayoutGrid).size(px(14.)))
                            .child(
                                div().w(px(120.)).child(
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
        let preview = self.viewer.is_some() || self.loading.is_some();
        let body = v_flex()
            .size_full()
            .bg(crate::ui::main_window::panel_background(cx))
            .text_size(px(13.))
            .when(preview, |d| {
                d.track_focus(&self.focus).on_key_down(cx.listener(
                    |this, e: &KeyDownEvent, _, cx| {
                        if e.keystroke.key == "escape" {
                            this.close_preview(cx);
                            cx.stop_propagation();
                        }
                    },
                ))
            })
            .child(self.toolbar(preview, cx))
            .when_some(self.error.clone(), |d, error| {
                d.child(
                    h_flex()
                        .px_4()
                        .gap_2()
                        .text_color(cx.theme().danger)
                        .child(div().flex_1().child(error))
                        .child(
                            Button::new("dismiss")
                                .ghost()
                                .small()
                                .icon(IconName::X)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.error = None;
                                    cx.notify()
                                })),
                        ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(match &self.viewer {
                        Some(viewer) => viewer.embedded(cx),
                        None if self.loading.is_some() => div()
                            .size_full()
                            .flex()
                            .justify_center()
                            .items_center()
                            .child(Spinner::new())
                            .into_any_element(),
                        None => container_query(
                            cx.processor(|this, size, _, cx| this.browser(size, cx)),
                        )
                        .into_any_element(),
                    }),
            );
        let split = window.use_keyed_state("details-size", cx, |_, _| ResizableState::default());
        let width = split.read(cx).sizes().get(1).copied().unwrap_or(px(280.));
        let content = v_flex()
            .size_full()
            .text_size(px(13.))
            .child(
                h_flex()
                    .h(px(49.))
                    .flex_shrink_0()
                    .pl_4()
                    .pr(px(128.))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .type_style(theme::EMPHASIS)
                            .child(t!("library.details").into_owned()),
                    ),
            )
            .child(div().flex_1().min_h_0().child(self.info(cx)));
        let sidebar = crate::ui::main_window::sidebar_style(cx)
            .border_l_1()
            .overflow_hidden()
            .h_full();
        let motion = SpringAnimation::new(SpringConfig::new(900., 60., 1.)).to(self.details);
        let layout =
            h_flex()
                .size_full()
                .with_spring("library-details", motion, move |row, phase| {
                    let visible = phase.interpolate_clamped(px(0.), width);
                    if visible == width {
                        return row.child(
                            h_resizable("library-split")
                                .with_state(&split)
                                .child(
                                    resizable_panel()
                                        .size_range(px(200.)..px(5000.))
                                        .child(body),
                                )
                                .child(
                                    resizable_panel()
                                        .size(width)
                                        .size_range(px(220.)..px(420.))
                                        .child(sidebar.w_full().child(content)),
                                ),
                        );
                    }
                    // Clip a full-width inspector so labels and the preview don't reflow mid-slide.
                    row.child(body.flex_1().min_w_0())
                        .when(visible > px(0.), |row| {
                            row.child(sidebar.w(visible).flex_shrink_0().child(
                                content.w(width).opacity(phase.interpolate_between_clamped(
                                    0.35..=1.,
                                    0.,
                                    1.,
                                )),
                            ))
                        })
                });
        div()
            .relative()
            .size_full()
            .child(layout)
            .when(!self.roots.is_empty(), |d| {
                d.child(
                    h_flex()
                        .absolute()
                        .top_0()
                        .right_4()
                        .h(px(49.))
                        .child(self.actions(cx)),
                )
            })
    }
}
