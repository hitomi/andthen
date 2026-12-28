use super::*;
use crate::ui::{editor, pin};
use gpui_component::{
    description_list::DescriptionList, native_menu::NativeMenu, scroll::ScrollableElement,
};
use std::ops::Range;

#[derive(Action, Clone, PartialEq)]
#[action(namespace = library, no_json)]
struct PinAsset {
    library: i64,
    path: PathBuf,
}

#[derive(Action, Clone, PartialEq)]
#[action(namespace = library, no_json)]
struct EditImage {
    library: i64,
    path: PathBuf,
}

const GAP: Pixels = px(12.);
const INSET: Pixels = px(10.);
const RADIUS: Pixels = px(13.);
const CAPTION: Pixels = px(34.);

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

impl LibraryPanel {
    fn edit_image(&mut self, asset: &EditImage, window: &mut Window, cx: &mut Context<Self>) {
        let EditImage { library, path } = asset.clone();
        let owner = window.window_handle();
        cx.spawn(async move |this, cx| {
            let Ok(path) = asset_path(library, path, cx).await else {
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

    fn pin_asset(&mut self, asset: &PinAsset, _: &mut Window, cx: &mut Context<Self>) {
        let PinAsset { library, path } = asset.clone();
        cx.spawn(async move |this, cx| {
            let result = async {
                let path = asset_path(library, path, cx).await?;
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
        let width = (viewport.width - INSET * 2.).max(px(24.));
        let target = px(self.slider.read(cx).value().start());
        let columns = (((width + GAP) / (target + GAP)).round() as usize).max(1);
        let cell = (width + GAP) / columns as f32 - GAP;
        let row_height = cell + CAPTION + px(2.) + GAP;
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
                            .gap(GAP)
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
                .track_focus(&self.focus)
                .on_action(cx.listener(Self::pin_asset))
                .on_action(cx.listener(Self::edit_image))
                .child(list)
                .vertical_scrollbar(&self.scroll),
        )
    }

    fn card(&self, ix: usize, width: Pixels, cx: &Context<Self>) -> impl IntoElement {
        let selected = self.selected == Some(ix);
        let pin_label = match self.items[ix].kind.as_str() {
            "image" => Some("library.pin_image"),
            "video" => Some("library.pin_video"),
            "note" => Some("library.pin_note"),
            _ => None,
        };
        let theme = cx.theme();
        let dark = theme.is_dark();
        let tint = theme.primary;
        let edge = if dark {
            white().opacity(0.09)
        } else {
            black().opacity(0.06)
        };
        let scale = if dark { 2.2 } else { 1. };
        let (offset, blur, alpha) = if selected {
            (5., 18., 0.105)
        } else {
            (2., 8., 0.055)
        };
        let mut shadows = vec![
            BoxShadow::new(px(0.), px(1.), black().opacity(0.052 * scale)).blur_radius(px(2.)),
            BoxShadow::new(px(0.), px(offset), black().opacity(alpha * scale))
                .blur_radius(px(blur))
                .spread_radius(px(-1.)),
        ];
        if selected {
            shadows.push(BoxShadow::new(px(0.), px(0.), tint).spread_radius(px(1.)));
        }
        v_flex()
            .id(("asset", ix))
            .w(width)
            .flex_shrink_0()
            .rounded(RADIUS)
            .overflow_hidden()
            .relative()
            .p(px(1.))
            .bg(rgb(if dark { 0x303135 } else { 0xffffff }))
            .shadow(shadows)
            .child(self.preview(ix, width, RADIUS - px(1.), cx))
            .child(
                h_flex()
                    .h(CAPTION)
                    .rounded_b(RADIUS - px(1.))
                    .px(px(12.))
                    .text_size(px(12.))
                    .bg(if selected {
                        tint.opacity(0.10)
                    } else {
                        theme.foreground.opacity(0.022)
                    })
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
                    .rounded(RADIUS)
                    .border_1()
                    .border_color(if selected { tint } else { edge })
                    .when(!selected, |d| {
                        d.hover(move |s| s.border_color(tint.opacity(0.35)))
                    }),
            )
            .when_some(pin_label, |card, label| {
                let menu = cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    if this.switching {
                        return;
                    }
                    let item = &this.items[ix];
                    let action = PinAsset {
                        library: item.library,
                        path: item.path.clone(),
                    };
                    this.selected = Some(ix);
                    window.focus(&this.focus, cx);
                    let mut menu = NativeMenu::new().menu(t!(label).into_owned(), Box::new(action));
                    if item.kind == "image"
                        && image::ImageFormat::from_path(&item.path)
                            .is_ok_and(|f| f.reading_enabled())
                    {
                        menu = menu.menu(
                            t!("library.edit_image").into_owned(),
                            Box::new(EditImage {
                                library: item.library,
                                path: item.path.clone(),
                            }),
                        );
                    }
                    menu.show(e.position, window, cx);
                    cx.stop_propagation();
                    cx.notify();
                });
                card.on_mouse_down(MouseButton::Right, menu)
            })
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.selected = Some(ix);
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
            .filter(|ix| self.details && !range.contains(ix));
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
            let mut db = cx.background_spawn(async { open() }).await;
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
                    .size(px(36.))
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
                        .border_color(crate::ui::main_window::panel_background(cx)),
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
                .iter()
                .find(|r| sidebar::location(&r.id).0 == item.library)
                .map(|r| r.label.clone())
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
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title(item)))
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
