//! Library lightbox. The native reader handles offline volumes and profiles.
//! GPUI owns the pixels, shortcuts, zoom, pan and all presentation.
use super::{label, send};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Icon, Sizable,
    button::{Button, ButtonVariants},
    spinner::Spinner,
};
use gpui_kit_assets::IconName;
use std::{cell::Cell, rc::Rc, sync::Arc};

use crate::platform::preview_pixels;
use andthen_application::workspace::DesktopWorkspace;

#[derive(Default)]
pub(super) struct PreviewSnapshot {
    pub(super) visible: bool,
    id: String,
    caption: String,
    frame: u64,
    message: String,
    loading: bool,
}

impl PreviewSnapshot {
    pub(super) fn attach(&mut self, library: &andthen_application::pages::Library) {
        if let Some(card) = library.preview_card() {
            self.id = card.id.clone();
            self.caption = super::page::title(&card.title);
            self.visible = true;
            if card.offline {
                self.message = card.offline_issue(crate::english());
            }
        }
    }
}

pub(super) struct Preview {
    state: PreviewSnapshot,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    image: Option<Arc<RenderImage>>,
    zoom: f32,
    offset: Point<Pixels>,
    drag: Option<Point<Pixels>>,
    viewport: Rc<Cell<Bounds<Pixels>>>,
}

impl Preview {
    pub(super) fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.on_release(|view, cx| {
            if let Some(image) = view.image.take() {
                cx.drop_image(image, None);
            }
        })
        .detach();
        Self {
            state: PreviewSnapshot::default(),
            focus: cx.focus_handle(),
            previous: None,
            image: None,
            zoom: 1.,
            offset: Point::default(),
            drag: None,
            viewport: Rc::default(),
        }
    }

    pub(super) fn apply(
        &mut self,
        mut next: PreviewSnapshot,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !next.visible && !self.state.visible {
            return;
        }
        if next.visible && !self.state.visible {
            self.previous = w.focused(cx);
            w.focus(&self.focus, cx);
        } else if !next.visible
            && self.focus.contains_focused(w, cx)
            && let Some(handle) = self.previous.take()
        {
            w.focus(&handle, cx);
        }
        if self.state.id != next.id || !next.visible {
            self.zoom = 1.;
            self.offset = Point::default();
            self.drag = None;
        }
        let mut pixels = None;
        if next.visible
            && let Some(library) = DesktopWorkspace::library()
        {
            let (sender, receiver) = async_channel::bounded(1);
            let size = w.bounds().size;
            let edge = f32::from(size.width.max(size.height)) * w.scale_factor();
            let shown =
                library.display_preview(&next.id, f64::from(edge), preview_pixels, move || {
                    let _ = sender.try_send(());
                });
            if let Some(display) = shown {
                next.frame = display.frame;
                next.loading = display.loading;
                pixels = display.pixels;
                if display.failed && next.message.is_empty() {
                    next.message = label(
                        "无法读取原图，请检查文件或图片卷。",
                        "Cannot read the original. Check the file or image volume.",
                    )
                    .to_owned();
                }
                if display.started {
                    let id = next.id.clone();
                    let owner = Rc::downgrade(&library);
                    cx.spawn_in(w, async move |this, cx| {
                        if receiver.recv().await.is_ok()
                            && let Some(owner) = owner.upgrade()
                        {
                            let _ = this.update_in(cx, |view, w, cx| {
                                if !view.state.visible || view.state.id != id {
                                    return;
                                }
                                let mut snapshot = PreviewSnapshot::default();
                                snapshot.attach(&owner);
                                if snapshot.id == id {
                                    view.apply(snapshot, w, cx);
                                }
                            });
                        }
                    })
                    .detach();
                }
            }
        }
        if !next.visible || self.state.frame != next.frame {
            if let Some(old) = self.image.take() {
                cx.drop_image(old, Some(w));
            }
            if let Some(bitmap) =
                pixels.and_then(|p| image::RgbaImage::from_raw(p.width, p.height, p.bgra))
            {
                self.image = Some(Arc::new(RenderImage::new([image::Frame::new(bitmap)])));
            }
        }
        self.state = next;
        cx.notify();
    }

    fn command(&self, op: &str) {
        send(op, &self.state.id, &self.state.frame.to_string())
    }

    fn zoom_to(&mut self, factor: f32, cursor: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let next = factor.clamp(1., 12.);
        let anchor = cursor
            .map(|p| p - self.viewport.get().center())
            .unwrap_or_default();
        self.offset = anchor + (self.offset - anchor) * (next / self.zoom);
        self.zoom = next;
        self.constrain();
        cx.notify();
    }

    fn constrain(&mut self) {
        let Some(image) = &self.image else { return };
        self.offset = fitted(self.viewport.get(), image, self.zoom, self.offset).center()
            - self.viewport.get().center();
    }

    fn key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match e.keystroke.key.as_str() {
            "escape" | "space" => self.command("preview.close"),
            "left" => self.command("preview.previous"),
            "right" => self.command("preview.next"),
            "+" | "=" => self.zoom_to(self.zoom * 1.25, None, cx),
            "-" => self.zoom_to(self.zoom / 1.25, None, cx),
            "0" => self.zoom_to(1., None, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn stage(&self, cx: &mut Context<Self>) -> Div {
        let viewport = self.viewport.clone();
        let mut stage = div()
            .flex()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .overflow_hidden();
        if let Some(image) = self.image.clone() {
            let (zoom, offset) = (self.zoom, self.offset);
            stage = stage
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|s, e: &MouseDownEvent, w, cx| {
                        w.focus(&s.focus, cx);
                        let Some(image) = &s.image else {
                            return;
                        };
                        if !fitted(s.viewport.get(), image, s.zoom, s.offset).contains(&e.position)
                        {
                            s.command("preview.close");
                        } else if e.click_count == 2 {
                            s.zoom_to(if s.zoom > 1. { 1. } else { 2. }, Some(e.position), cx);
                        } else {
                            s.drag = Some(e.position);
                        }
                    }),
                )
                .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, _, cx| {
                    if !e.dragging() {
                        s.drag = None;
                        return;
                    }
                    if let Some(last) = s.drag {
                        s.offset += e.position - last;
                        s.drag = Some(e.position);
                        s.constrain();
                        cx.notify();
                    }
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|s, _, _, _| s.drag = None))
                .on_mouse_up_out(MouseButton::Left, cx.listener(|s, _, _, _| s.drag = None))
                .on_pinch(cx.listener(|s, e: &PinchEvent, _, cx| {
                    s.zoom_to(s.zoom * (1. + e.delta), Some(e.position), cx);
                    cx.stop_propagation();
                }))
                .on_scroll(cx.listener(|s, e: &ScrollEvent, _, cx| {
                    let delta = e.delta.pixel_delta(px(30.));
                    if e.delta.precise() && !e.modifiers.platform && s.zoom > 1. {
                        s.offset += delta;
                        s.constrain();
                        cx.notify();
                    } else if !e.delta.precise() || e.modifiers.platform {
                        s.zoom_to(
                            s.zoom * (f32::from(delta.y) * 0.005).exp(),
                            Some(e.position),
                            cx,
                        );
                    }
                    cx.stop_propagation();
                }))
                .child(
                    canvas(
                        move |bounds, _, _| viewport.set(bounds),
                        move |bounds, _, w, _| {
                            let rect = fitted(bounds, &image, zoom, offset);
                            let scale = w.scale_factor();
                            let snap = |n: Pixels| px((f32::from(n) * scale).round() / scale);
                            let target = Bounds::new(rect.origin.map(snap), rect.size.map(snap));
                            let _ =
                                w.paint_image(bounds, target, Corners::default(), image, 0, false);
                        },
                    )
                    .size_full(),
                );
        } else if self.state.loading {
            stage = stage.child(Spinner::new());
        } else {
            stage = stage.child(
                Icon::new(IconName::ImageOff)
                    .size(px(34.))
                    .text_color(cx.theme().muted_foreground),
            );
        }
        stage
    }
}

fn fitted(
    view: Bounds<Pixels>,
    image: &RenderImage,
    zoom: f32,
    offset: Point<Pixels>,
) -> Bounds<Pixels> {
    let original = image.size(0);
    let (w, h) = (original.width.0 as f32, original.height.0 as f32);
    let scale = (f32::from(view.size.width) / w).min(f32::from(view.size.height) / h) * zoom;
    let size = size(px(w * scale), px(h * scale));
    let clamp = |delta: Pixels, extent: Pixels| {
        let limit = extent.max(px(0.)) / 2.;
        delta.clamp(-limit, limit)
    };
    let x = clamp(offset.x, size.width - view.size.width);
    let y = clamp(offset.y, size.height - view.size.height);
    Bounds::new(
        view.center() + point(x - size.width / 2., y - size.height / 2.),
        size,
    )
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let button = |id: &'static str, icon, title: &'static str| {
            Button::new(id)
                .ghost()
                .with_size(px(30.))
                .icon(Icon::new(icon).size(px(16.)))
                .tooltip(title)
        };
        let action = |op: &'static str, icon, title| {
            button(op, icon, title).on_click(cx.listener(move |s, _, _, _| s.command(op)))
        };
        let zoom = |id, icon, title, rate: f32| {
            button(id, icon, title)
                .on_click(cx.listener(move |s, _, _, cx| s.zoom_to(s.zoom * rate, None, cx)))
        };
        let unavailable = self.image.is_none() || !self.state.message.is_empty();
        let top = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(12.))
            .h(px(52.))
            .flex_shrink_0()
            .child(action(
                "preview.close",
                IconName::X,
                label("关闭预览", "Close preview"),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .mx(px(6.))
                    .truncate()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.state.caption.clone()),
            )
            .child(
                action(
                    "preview.edit",
                    IconName::PencilLine,
                    label("编辑标注", "Edit annotations"),
                )
                .disabled(unavailable),
            )
            .child(action("preview.pin", IconName::Pin, label("贴屏", "Pin")).disabled(unavailable))
            .child(
                action(
                    "preview.copy",
                    IconName::Copy,
                    label("复制图片", "Copy image"),
                )
                .disabled(unavailable),
            )
            .child(
                action(
                    "preview.export",
                    IconName::Download,
                    label("保存文件", "Save as"),
                )
                .disabled(unavailable),
            );
        let bottom = div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .h(px(56.))
            .flex_shrink_0()
            .child(action(
                "preview.previous",
                IconName::ChevronLeft,
                label("上一张", "Previous"),
            ))
            .child(
                zoom("out", IconName::ZoomOut, label("缩小", "Zoom out"), 0.8)
                    .disabled(self.image.is_none() || self.zoom <= 1.),
            )
            .child(
                Button::new("fit")
                    .ghost()
                    .small()
                    .w(px(72.))
                    .label(if self.zoom == 1. {
                        label("适应窗口", "Fit").to_string()
                    } else {
                        format!("{:.2}×", self.zoom)
                    })
                    .tooltip(label("适应窗口", "Fit to window"))
                    .on_click(cx.listener(|s, _, _, cx| s.zoom_to(1., None, cx))),
            )
            .child(
                zoom("in", IconName::ZoomIn, label("放大", "Zoom in"), 1.25)
                    .disabled(self.image.is_none() || self.zoom >= 12.),
            )
            .child(action(
                "preview.next",
                IconName::ChevronRight,
                label("下一张", "Next"),
            ));
        let root = div()
            .id("library-preview")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground);
        root.child(top)
            .when(!self.state.message.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(8.))
                        .px(px(16.))
                        .text_size(px(12.))
                        .text_color(muted)
                        .child(self.state.message.clone())
                        .child(action(
                            "preview.retry",
                            IconName::RotateCcw,
                            label("重试", "Retry"),
                        )),
                )
            })
            .child(self.stage(cx))
            .child(bottom)
    }
}

#[cfg(feature = "operation-probe")]
impl super::Library {
    pub(crate) fn gallery_thumbnail(&self, id: &str) -> Option<(ScrollHandle, usize, Arc<Image>)> {
        if self.data.section != "library" || self.columns == 0 || self.data.loading {
            return None;
        }
        let index = self.rows.iter().position(|row| row.id == id)?;
        // The probe's date provider groups every record under a single header.
        assert!(self.rows.iter().all(|row| row.day == self.rows[0].day));
        let line = usize::from(self.data.newer) + 1 + index / self.columns;
        Some((
            self.scroll.clone(),
            line,
            self.images.get(id)?.image.clone(),
        ))
    }

    pub(crate) fn preview_lease(&self, cx: &App) -> Option<std::sync::Weak<RenderImage>> {
        self.preview.read(cx).image.as_ref().map(Arc::downgrade)
    }
}
