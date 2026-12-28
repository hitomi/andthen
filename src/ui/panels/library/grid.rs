use super::*;
use crate::{
    clipboard,
    ui::{editor, pin},
};
use gpui_component::{
    description_list::DescriptionList, native_menu::NativeMenu, scroll::ScrollableElement,
};
use std::ops::Range;

#[derive(Action, Clone, PartialEq)]
#[action(namespace = library, no_json)]
pub(super) struct CopyAsset {
    library: i64,
    path: PathBuf,
}

#[derive(Action, Clone, PartialEq)]
#[action(namespace = library, no_json)]
pub(super) struct PinAsset {
    library: i64,
    path: PathBuf,
}

#[derive(Action, Clone, PartialEq)]
#[action(namespace = library, no_json)]
pub(super) struct EditImage {
    library: i64,
    path: PathBuf,
}

const CARD_PADDING: Pixels = px(1.);
const PLACEHOLDER: Pixels = px(36.);
const INSET: Pixels = px(10.);
const CAPTION_HEIGHT: Pixels = px(34.);

pub(super) fn title(item: &Item) -> String {
    if item.metadata.title.is_empty() {
        item.path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    } else {
        item.metadata.title.clone()
    }
}

pub(super) fn decode(bytes: Vec<u8>, renderer: &SvgRenderer) -> Option<Arc<RenderImage>> {
    Image::from_bytes(ImageFormat::Png, bytes)
        .to_image_data(renderer.clone())
        .ok()
}

fn pin_label(item: &Item) -> Option<&'static str> {
    match item.kind.as_str() {
        "image" => Some("library.pin_image"),
        "video" => Some("library.pin_video"),
        "note" => Some("library.pin_note"),
        _ => None,
    }
}

fn editable(item: &Item) -> bool {
    item.kind == "image"
        && image::ImageFormat::from_path(&item.path).is_ok_and(|f| f.reading_enabled())
}

impl LibraryPanel {
    pub(super) fn selected_action(
        &mut self,
        action: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.switching {
            return;
        }
        let Some(item) = self.selected.and_then(|i| self.items.get(i)) else {
            return;
        };
        let library = item.library;
        let path = item.path.clone();
        match action {
            "pin" if pin_label(item).is_some() => {
                self.pin_asset(&PinAsset { library, path }, window, cx)
            }
            "edit-image" if editable(item) => {
                self.edit_image(&EditImage { library, path }, window, cx)
            }
            _ => {}
        }
    }

    pub(super) fn copy_asset(&mut self, asset: &CopyAsset, _: &mut Window, cx: &mut Context<Self>) {
        let path = self.asset_path(asset.library, asset.path.clone(), cx);
        clipboard::copy_asset(path, cx);
    }

    pub(super) fn edit_image(
        &mut self,
        asset: &EditImage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = self.asset_path(asset.library, asset.path.clone(), cx);
        let owner = window.window_handle();
        cx.spawn(async move |this, cx| {
            let Ok(path) = path.await else {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(t!("editor.invalid").into_owned());
                    cx.notify();
                });
                return;
            };
            if let Some(image) = editor::load_image(path, Some(owner), cx).await {
                editor::open(image, cx).await;
            }
        })
        .detach();
    }

    pub(super) fn pin_asset(&mut self, asset: &PinAsset, _: &mut Window, cx: &mut Context<Self>) {
        let path = self.asset_path(asset.library, asset.path.clone(), cx);
        cx.spawn(async move |this, cx| {
            let result = async {
                let path = path.await?;
                cx.update(|cx| pin::open(path, cx.global::<Preferences>().pin, cx))
                    .await
            }
            .await;
            if result.is_err() {
                this.update(cx, |this, cx| {
                    this.error = Some(t!("viewer.unreadable").into_owned());
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    pub(super) fn grid(&mut self, viewport: Size<Pixels>, cx: &Context<Self>) -> Option<Div> {
        let gap = cx.theme().spacing_tokens().md;
        let width = (viewport.width - INSET * 2.).max(gap * 2.);
        let target = px(self.slider.read(cx).value().start());
        let columns = (((width + gap) / (target + gap)).round() as usize).max(1);
        let cell = (width + gap) / columns as f32 - gap;
        let row_height = cell + CAPTION_HEIGHT + CARD_PADDING * 2. + gap;
        // Measure while scanning too, before the first page requests cached thumbnails.
        self.preload_count = columns * (viewport.height / row_height).ceil() as usize;
        if self.items.is_empty() {
            return None;
        }
        let rows = self.items.len().div_ceil(columns);
        let list = uniform_list(
            "assets",
            rows,
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let end = (range.end * columns).min(this.items.len());
                if end + columns * 2 >= this.items.len() {
                    this.next_page(cx);
                }
                // uniform_list measures row zero separately. Don't evict the prepared page for that pass.
                if range != (0..1) || rows == 1 || viewport.height <= row_height {
                    this.load_visible(range.start * columns..end, cx);
                }
                range
                    .map(|row| {
                        let start = row * columns;
                        let count = columns.min(this.items.len() - start);
                        h_flex()
                            .w_full()
                            .h(row_height)
                            .px(INSET)
                            .gap(gap)
                            .children((start..start + count).map(|ix| this.card(ix, cell, cx)))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        Some(
            div()
                .flex_1()
                .w_full()
                .min_h_0()
                .child(list)
                .vertical_scrollbar(&self.scroll),
        )
    }

    fn card(&self, ix: usize, width: Pixels, cx: &Context<Self>) -> impl IntoElement {
        let selected = self.selected == Some(ix);
        let style = theme::asset_card(selected, cx);
        let inner_radius = cx.theme().radius_tokens().xl;
        let radius = inner_radius + CARD_PADDING;
        v_flex()
            .id(("asset", ix))
            .w(width)
            .flex_shrink_0()
            .rounded(radius)
            .overflow_hidden()
            .relative()
            .p(CARD_PADDING)
            .bg(style.background)
            .shadow(style.shadows)
            .child(self.preview(ix, width, inner_radius, cx))
            .child(
                h_flex()
                    .h(CAPTION_HEIGHT)
                    .rounded_b(inner_radius)
                    .px(cx.theme().spacing_tokens().md)
                    .type_style(theme::CAPTION)
                    .bg(style.caption)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(title(&self.items[ix])),
                    ),
            )
            .child(
                div()
                    .id(("asset-border", ix))
                    .absolute()
                    .inset_0()
                    .rounded(radius)
                    .border_1()
                    .border_color(style.border)
                    .when(!selected, |d| d.hover(move |s| s.border_color(style.hover))),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    if this.switching {
                        return;
                    }
                    let item = &this.items[ix];
                    let library = item.library;
                    let path = &item.path;
                    this.selected = Some(ix);
                    window.focus(&this.focus, cx);
                    let mut menu = NativeMenu::new().menu(
                        t!("global.copy").into_owned(),
                        Box::new(CopyAsset {
                            library,
                            path: path.clone(),
                        }),
                    );
                    if let Some(label) = pin_label(item) {
                        menu = menu.menu(
                            t!(label).into_owned(),
                            Box::new(PinAsset {
                                library,
                                path: path.clone(),
                            }),
                        );
                    }
                    if editable(item) {
                        menu = menu.menu(
                            t!("library.edit_image").into_owned(),
                            Box::new(EditImage {
                                library,
                                path: path.clone(),
                            }),
                        );
                    }
                    menu.show(e.position, window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.selected = Some(ix);
                window.focus(&this.focus, cx);
                if e.click_count() == 2 && !this.switching {
                    this.open_preview(ix, window, cx);
                }
                cx.notify()
            }))
    }

    // Visible entries are at the back. Never evict them while they are being drawn.
    pub(super) fn trim(&mut self, visible: usize, cx: &mut Context<Self>) {
        let limit = cx
            .global::<Preferences>()
            .library
            .thumbnail_cache_mib
            .min(512)
            * 1024
            * 1024;
        let mut bytes = self.thumbnail_bytes();
        while bytes > limit && self.thumbnails.len() > visible {
            if let Some((_, Some(image))) = self.thumbnails.pop_front() {
                bytes -= image.as_bytes(0).map_or(0, |data| data.len());
                cx.drop_image(image, None);
            }
        }
    }

    fn load_visible(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        if self.switching {
            return;
        }
        let detail = self
            .selected
            .filter(|ix| cx.global::<Layout>().details && !range.contains(ix));
        self.pending.clear();
        let mut visible = 0;
        for ix in range.chain(detail).rev() {
            let item = &self.items[ix];
            if item.kind != "image" {
                continue;
            }
            let key = ThumbnailKey::from(item);
            if self.thumbnails.to_back(&key).is_some() {
                visible += 1;
            } else {
                self.pending.push(key);
            }
        }
        self.trim(visible, cx);
        if self.pending.is_empty() || self.loader.is_some() {
            return;
        }
        let renderer = cx.svg_renderer();
        self.loader = Some(cx.spawn(async move |this, cx| {
            let mut db = cx.background_spawn(async { Libraries::open_local() }).await;
            while let Ok(Some(key)) = this.update(cx, |this, _| {
                std::iter::from_fn(|| this.pending.pop())
                    .find(|key| !this.thumbnails.contains_key(key))
            }) {
                let renderer = renderer.clone();
                let (conn, key, image) = cx
                    .background_spawn(async move {
                        let image = db
                            .as_ref()
                            .ok()
                            .and_then(|db| db.get(key.library).ok()?.thumbnail(&key.path).ok()?)
                            .and_then(|bytes| decode(bytes, &renderer));
                        (db, key, image)
                    })
                    .await;
                db = conn;
                this.update(cx, |this, cx| {
                    this.thumbnails.insert(key, image);
                    cx.notify()
                })
                .ok();
            }
            this.update(cx, |this, _| this.loader = None).ok();
        }));
    }

    fn preview(&self, ix: usize, height: Pixels, top_radius: Pixels, cx: &App) -> impl IntoElement {
        let loading = || Spinner::new().small().into_any_element();
        let item = &self.items[ix];
        let content = match self.thumbnails.get(&ThumbnailKey::from(item)) {
            None if item.kind == "image" => loading(),
            Some(Some(image)) => img(image.clone())
                .object_fit(ObjectFit::Contain)
                .size_full()
                .into_any_element(),
            _ => {
                let icon = match item.kind.as_str() {
                    "video" => IconName::Video,
                    "audio" => IconName::Music,
                    "image" => IconName::ImageOff,
                    "note" | "text" => IconName::FileText,
                    _ => IconName::File,
                };
                Icon::new(icon)
                    .size(PLACEHOLDER)
                    .text_color(cx.theme().muted_foreground)
                    .into_any_element()
            }
        };
        h_flex()
            .w_full()
            .h(height)
            .justify_center()
            .relative()
            .overflow_hidden()
            .child(content)
            // GPUI clips to a rectangle. Only the inside corners of this border
            // fall inside the preview, independent of the fitted image bounds.
            .when(top_radius > px(0.), |preview| {
                preview.child(
                    div()
                        .absolute()
                        .inset(-top_radius)
                        .rounded_t(top_radius * 2.)
                        .border(top_radius)
                        .border_color(theme::library_background(cx)),
                )
            })
    }

    pub(super) fn info(&self, cx: &Context<Self>) -> impl IntoElement {
        let mut panel = v_flex()
            .id("info")
            .size_full()
            .overflow_y_scroll()
            .px_4()
            .pb_4()
            .gap_3();
        if let Some(ix) = self.selected {
            let item = &self.items[ix];
            let source = self
                .roots
                .get(&item.library)
                .map(|r| r.node.label.clone())
                .unwrap_or_default();
            let size = if item.bytes < 1024 {
                format!("{} B", item.bytes)
            } else if item.bytes < 1048576 {
                format!("{:.1} KB", item.bytes as f64 / 1024.)
            } else {
                format!("{:.1} MB", item.bytes as f64 / 1048576.)
            };
            let modified = jiff::Timestamp::from_nanosecond(item.modified_ns.into())
                .map(|ts| {
                    ts.to_zoned(jiff::tz::TimeZone::system())
                        .strftime("%Y-%m-%d %H:%M")
                        .to_string()
                })
                .unwrap_or_default();
            panel = panel
                .child(self.preview(ix, px(200.), px(0.), cx))
                .child(div().type_style(theme::EMPHASIS).child(title(item)))
                .child(
                    DescriptionList::vertical()
                        .columns(1)
                        .bordered(false)
                        .item(t!("library.source").into_owned(), source, 1)
                        .item(
                            t!("library.location").into_owned(),
                            item.path.display().to_string(),
                            1,
                        )
                        .item(t!("library.size").into_owned(), size, 1)
                        .item(t!("library.modified").into_owned(), modified, 1),
                );
        } else {
            panel = panel.child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("library.select").into_owned()),
            );
        }
        panel
    }
}
