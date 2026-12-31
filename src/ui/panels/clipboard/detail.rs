use crate::ui::theme::{self, Typography};
use andthen_next::{Content, clipboard_history::History};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Icon, Sizable, h_flex,
    input::{Textarea, TextareaState},
    label::Label,
    scroll::ScrollableElement,
    spinner::Spinner,
    v_flex,
};
use gpui_kit_assets::IconName;
use rust_i18n::t;
use std::sync::Arc;

const MAX_HEIGHT: Pixels = px(260.);
const PREVIEW_HEIGHT: Pixels = px(192.);
const THUMBNAIL_EDGE: u32 = 640;

pub(super) struct Detail {
    loading: Option<Task<()>>,
    pub(super) parts: Vec<Content>,
    missing: Vec<usize>,
    image: Option<Thumbnail>,
}

struct Thumbnail {
    image: Arc<RenderImage>,
    dimensions: SharedString,
}

fn thumbnail(part: &Content) -> Option<Thumbnail> {
    let image = match part {
        #[cfg(target_os = "macos")]
        Content::Image {
            bytes,
            mime: "image/heic" | "image/heif",
        } => image_processing::from_bytes(&crate::platform::heic_tiff(bytes)?).ok()?,
        Content::Image { bytes, .. } => image_processing::from_bytes(bytes).ok()?,
        #[cfg(target_os = "macos")]
        Content::Path(path)
            if matches!(part.mime(), "image/heic" | "image/heif") && path.is_file() =>
        {
            if path.metadata().ok()?.len() > crate::clipboard::MAX_BYTES as u64 {
                return None;
            }
            let tiff = crate::platform::heic_tiff(&std::fs::read(path).ok()?)?;
            image_processing::from_bytes(&tiff).ok()?
        }
        Content::Path(path)
            if path.is_file()
                && image::ImageFormat::from_path(path).is_ok_and(|f| f.reading_enabled()) =>
        {
            image_processing::open(path).ok()?
        }
        _ => return None,
    };
    let dimensions = format!("{} × {}", image.width(), image.height()).into();
    let mut pixels = if image.width().max(image.height()) > THUMBNAIL_EDGE {
        image_processing::thumbnail(image, THUMBNAIL_EDGE)?
    } else {
        image
    }
    .into_rgba8();
    image_processing::swap_red_blue(&mut pixels);
    Some(Thumbnail {
        image: Arc::new(RenderImage::new([image::Frame::new(pixels)])),
        dimensions,
    })
}

impl Detail {
    pub(super) fn new(item: i64, cx: &mut Context<Self>) -> Self {
        Self::load(move || History::local().ok()?.content(item).ok(), cx)
    }

    pub(super) fn load(
        parts: impl FnOnce() -> Option<Vec<Content>> + Send + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(|this, cx| {
            if let Some(image) = this.image.take() {
                cx.drop_image(image.image, None);
            }
        })
        .detach();
        let loading = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let parts = parts()?;
                    let missing = parts
                        .iter()
                        .enumerate()
                        .filter_map(|(i, part)| {
                            matches!(part, Content::Path(path) if !path.exists()).then_some(i)
                        })
                        .collect();
                    let image = match parts.as_slice() {
                        [part] if part.mime().starts_with("image/") => {
                            // Bound peak memory when several full-resolution images scroll into view.
                            static DECODE: futures_util::lock::Mutex<()> =
                                futures_util::lock::Mutex::new(());
                            let _guard = DECODE.lock().await;
                            thumbnail(part)
                        }
                        _ => None,
                    };
                    Some((parts, missing, image))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.loading = None;
                if let Some((parts, missing, image)) = result {
                    this.parts = parts;
                    this.missing = missing;
                    this.image = image;
                }
                cx.notify();
            });
        });
        Self {
            loading: Some(loading),
            parts: Vec::new(),
            missing: Vec::new(),
            image: None,
        }
    }

    fn row(&self, part: &Content, index: usize, cx: &App) -> impl IntoElement {
        let label = |text: SharedString| {
            Label::new(text)
                .id(("part", index))
                .selectable(true)
                .flex_1()
                .min_w_0()
        };
        let body = h_flex().id(("row", index)).w_full().gap_2();
        let body = match part {
            Content::Text(text) => {
                body.child(label(text.clone().into()).type_style(theme::READING))
            }
            Content::Path(path) => {
                body.child(label(path.display().to_string().into()).type_style(theme::LABEL))
            }
            Content::Image { .. } => body,
        };
        if self.missing.contains(&index) {
            return body.child(
                div()
                    .type_style(theme::CAPTION)
                    .text_color(cx.theme().danger)
                    .child(t!("clipboard_detail.missing").into_owned()),
            );
        }
        let body = body.when(self.parts.len() > 1, |row| {
            row.children(super::toolbar::buttons(part, cx))
        });
        match part {
            Content::Path(path) => body.child(super::toolbar::reveal(path.clone())),
            _ => body,
        }
    }
}

impl Render for Detail {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.loading.is_some() {
            return h_flex()
                .w_full()
                .child(Spinner::new().small())
                .into_any_element();
        }
        if self.parts.is_empty() {
            return div()
                .w_full()
                .type_style(theme::LABEL)
                .text_color(cx.theme().danger)
                .child(t!("clipboard_detail.unavailable").into_owned())
                .into_any_element();
        }
        // Clipboard text is always literal, including HTML and Markdown.
        if let [Content::Text(text)] = self.parts.as_slice() {
            let value =
                window.use_keyed_state(("clipboard-text", cx.entity_id()), cx, |window, cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(1, 12)
                        .default_value(text.clone())
                });
            return Textarea::new(&value)
                .readonly(true)
                .appearance(false)
                .type_style(theme::READING)
                .w_full()
                .max_h(MAX_HEIGHT)
                .into_any_element();
        }
        v_flex()
            .w_full()
            .max_h(MAX_HEIGHT)
            .gap_2()
            .when_some(self.image.as_ref(), |view, image| {
                view.child(
                    img(image.image.clone())
                        .w_full()
                        .h(PREVIEW_HEIGHT)
                        .object_fit(ObjectFit::Contain),
                )
            })
            .children(
                self.parts
                    .iter()
                    .enumerate()
                    .map(|(index, part)| self.row(part, index, cx)),
            )
            .overflow_y_scrollbar()
            .into_any_element()
    }
}

pub(super) fn picture(
    key: (&'static str, u64),
    item: i64,
    extent: Size<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> (AnyElement, SharedString) {
    let detail = window.use_keyed_state(key, cx, |_, cx| Detail::new(item, cx));
    detail.read(cx).image_preview(extent, cx)
}

impl Detail {
    pub(super) fn image_preview(
        &self,
        extent: Size<Pixels>,
        cx: &App,
    ) -> (AnyElement, SharedString) {
        let frame = h_flex()
            .flex_none()
            .w(extent.width)
            .h(extent.height)
            .justify_center();
        if let Some(image) = &self.image {
            let preview = img(image.image.clone())
                .size_full()
                .object_fit(ObjectFit::Contain);
            (
                frame.child(preview).into_any_element(),
                image.dimensions.clone(),
            )
        } else if self.loading.is_some() {
            (
                frame.child(Spinner::new().small()).into_any_element(),
                t!("clipboard.image").into_owned().into(),
            )
        } else {
            (
                frame
                    .child(
                        Icon::new(IconName::ImageOff)
                            .size(theme::ICON)
                            .text_color(cx.theme().muted_foreground),
                    )
                    .into_any_element(),
                t!("clipboard_detail.no_preview").into_owned().into(),
            )
        }
    }
}
