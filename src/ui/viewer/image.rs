use super::ViewerSize;
use crate::{
    clipboard,
    ui::{
        actions::FollowUp,
        components::toolbar_icon,
        editor,
        theme::{self, Typography},
    },
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Placement, Sizable,
    button::{Button, ButtonVariants},
    h_flex,
    native_menu::NativeMenu,
    v_flex,
};
use gpui_kit_assets::IconName;
use image::RgbaImage;
use rust_i18n::t;
use std::sync::Arc;

#[derive(Action, Clone, Copy, PartialEq)]
#[action(namespace = viewer, no_json)]
enum ImageAction {
    Copy,
    Edit,
}

pub(super) fn menu(menu: NativeMenu) -> NativeMenu {
    menu.separator()
        .menu(t!("global.copy").into_owned(), Box::new(ImageAction::Copy))
        .menu(t!("image.edit").into_owned(), Box::new(ImageAction::Edit))
}

fn pixels(image: &RenderImage) -> Option<RgbaImage> {
    let size = image.size(0);
    let mut pixels = RgbaImage::from_raw(
        size.width.0 as u32,
        size.height.0 as u32,
        image.as_bytes(0)?.to_vec(),
    )?;
    image_processing::swap_red_blue(&mut pixels);
    Some(pixels)
}

pub(super) fn paint_cover(
    image: Arc<RenderImage>,
    preview: Option<Arc<RenderImage>>,
    radius: Pixels,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            // During the spring animation, keep the original crop.
            let target = bounds.size.to_device_pixels(window.scale_factor());
            let image = preview.filter(|p| p.size(0) == target).unwrap_or(image);
            let scaled = ObjectFit::Cover.get_bounds(bounds, image.size(0));
            if let Err(error) =
                window.paint_image(bounds, scaled, Corners::all(radius), image, 0, false)
            {
                eprintln!("Could not draw pin image: {error}");
            }
        },
    )
    .size_full()
}

pub struct ImageViewer {
    image: Arc<RenderImage>,
    // None fits the viewport. 100% maps one source pixel to one display pixel.
    zoom: Option<f32>,
    pan: Point<Pixels>,
    grab: Option<Point<Pixels>>,
    viewport: ScrollHandle,
}

impl ImageViewer {
    pub fn new(image: Arc<RenderImage>) -> Self {
        Self {
            image,
            zoom: None,
            pan: Point::default(),
            grab: None,
            viewport: ScrollHandle::new(),
        }
    }

    pub(in crate::ui) fn size(&self) -> Size<Pixels> {
        self.image.size(0).to_pixels(1.)
    }

    pub(in crate::ui) fn pixel_size(&self) -> Size<DevicePixels> {
        self.image.size(0)
    }

    pub(super) fn pin(
        &self,
        content: Size<Pixels>,
        folded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl FnOnce(Pixels, f32) -> Div + use<> {
        let image = self.image.clone();
        let preview = resample(&image, content, folded, window, cx);
        let body = div()
            .size_full()
            .on_action(cx.listener(Self::action))
            .on_action(cx.listener(|this, action: &FollowUp, _, cx| {
                let image = this.image.clone();
                action.run_image(async move { pixels(&image) }, cx);
            }));
        move |radius, _| body.child(paint_cover(image, preview, radius))
    }

    fn action(&mut self, action: &ImageAction, _: &mut Window, cx: &mut Context<Self>) {
        let image = self.image.clone();
        match action {
            ImageAction::Copy => clipboard::copy_pixels(move || pixels(&image), cx),
            ImageAction::Edit => {
                let frame =
                    cx.background_spawn(async move { pixels(&image).and_then(editor::from_image) });
                cx.spawn(async move |_, cx| {
                    if let Some(image) = frame.await {
                        editor::open(image, cx).await;
                    } else {
                        cx.update(|cx| crate::ui::warn(&t!("editor.invalid"), cx));
                    }
                })
                .detach();
            }
        }
    }

    pub fn replace_image(&mut self, image: Arc<RenderImage>, cx: &mut Context<Self>) {
        let old = self.image.size(0);
        *self = Self::new(image);
        if self.image.size(0) != old {
            cx.emit(ViewerSize(self.image.size(0).to_pixels(1.)));
        }
        cx.notify();
    }
}

impl EventEmitter<ViewerSize> for ImageViewer {}
impl Render for ImageViewer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        container_query(cx.processor(Self::browser))
    }
}

impl ImageViewer {
    fn browser(&mut self, size: Size<Pixels>, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let scale = window.scale_factor();
        let natural = Point::from(self.pixel_size().to_pixels(scale));
        let area = point(size.width, size.height - theme::CONTROL_HEIGHT).map(|n| n.max(px(1.)));
        let inset = cx.theme().spacing_tokens().lg;
        let fit = ((area.x - inset * 2.) / natural.x)
            .min((area.y - inset * 2.) / natural.y)
            .clamp(0.001, 16.);
        let zoom = self.zoom.unwrap_or(fit);
        let extent = natural * zoom;
        let limit = ((extent - area) * 0.5).map(|v| v.max(px(0.)));
        self.pan = self.pan.clamp(&(Point::default() - limit), &limit);
        let origin = ((area - extent) * 0.5 + self.pan).map(|v| (v * scale).round() / scale);
        let pan = limit != Point::default();
        if !pan || !window.is_window_active() {
            self.grab = None;
        }
        let zoom_to = move |this: &mut Self,
                            value: Option<f32>,
                            at: Option<Point<Pixels>>,
                            cx: &mut Context<Self>| {
            let next = value.map(|z| z.clamp(fit.min(0.05), 32.));
            let anchor = at
                .map(|p| p - this.viewport.bounds().center())
                .unwrap_or_default();
            this.pan = match next {
                Some(z) => anchor + (this.pan - anchor) * (z / this.zoom.unwrap_or(fit)),
                None => Point::default(),
            };
            this.zoom = next;
            this.grab = None;
            cx.notify();
        };
        let image = self.image.clone();
        let preview = if image.frame_count() == 1 {
            resample(&image, extent.into(), false, window, cx)
        } else {
            None
        };
        let release =
            |this: &mut Self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>| {
                if this.grab.take().is_some() {
                    cx.notify();
                }
            };
        let canvas = div()
            .id("image-viewport")
            .track_scroll(&self.viewport)
            .relative()
            .w_full()
            .h(area.y)
            .overflow_hidden()
            .child(
                img(preview.unwrap_or(image))
                    .absolute()
                    .left(origin.x)
                    .top(origin.y)
                    .w(extent.x)
                    .h(extent.y)
                    .object_fit(ObjectFit::Fill),
            )
            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                if e.click_count() == 2 {
                    zoom_to(
                        this,
                        this.zoom.is_none().then_some(1.),
                        Some(e.position()),
                        cx,
                    );
                }
            }))
            .on_pinch(cx.listener(move |this, e: &PinchEvent, _, cx| {
                if e.delta != 0. {
                    zoom_to(
                        this,
                        Some(this.zoom.unwrap_or(fit) * (1. + e.delta)),
                        Some(e.position),
                        cx,
                    );
                }
            }))
            .on_scroll(cx.listener(move |this, e: &ScrollEvent, _, cx| {
                let delta = e.delta.pixel_delta(px(1.));
                if crate::platform::precise_scroll(e.delta) {
                    if pan {
                        this.pan += delta;
                        cx.notify();
                    }
                } else if super::wheel_browses(e, cx) {
                    // Let the host navigate without changing the image scale.
                    return;
                } else if delta.y != px(0.) {
                    let factor = if delta.y > px(0.) { 1.2 } else { 1. / 1.2 };
                    zoom_to(
                        this,
                        Some(this.zoom.unwrap_or(fit) * factor),
                        Some(e.position),
                        cx,
                    );
                }
                cx.stop_propagation();
            }))
            .when(pan, |d| {
                d.cursor(if self.grab.is_some() {
                    CursorStyle::ClosedHand
                } else {
                    CursorStyle::OpenHand
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, e: &MouseDownEvent, _, cx| {
                        this.grab = Some(e.position - this.pan);
                        cx.notify();
                    }),
                )
                .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                    if e.dragging()
                        && let Some(anchor) = this.grab
                    {
                        this.pan = e.position - anchor;
                        cx.notify();
                    }
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(release))
                .on_mouse_up_out(MouseButton::Left, cx.listener(release))
            });
        let button = |id, icon, label: &'static str, value| {
            toolbar_icon(
                id,
                icon,
                t!(label).into_owned(),
                Placement::Top,
                cx.listener(move |this, _, _, cx| zoom_to(this, value, None, cx)),
            )
        };
        let controls = h_flex()
            .w_full()
            .h(theme::CONTROL_HEIGHT)
            .px_3()
            .gap_1()
            .justify_center()
            .when(size.width > px(320.), |bar| {
                bar.child(
                    div()
                        .flex_1()
                        .type_style(theme::CAPTION)
                        .text_color(cx.theme().muted_foreground)
                        .child(format!(
                            "{} × {} px",
                            self.image.size(0).width.0,
                            self.image.size(0).height.0
                        )),
                )
            })
            .child(button(
                "zoom-out",
                IconName::ZoomOut,
                "editor.zoom_out",
                Some(zoom / 1.25),
            ))
            .child(
                Button::new("actual-size")
                    .ghost()
                    .small()
                    .label(format!("{}%", (zoom * 1000.).round() / 10.))
                    .tooltip_placement(Placement::Top)
                    .tooltip(t!("editor.actual_size").into_owned())
                    .on_click(cx.listener(move |this, _, _, cx| zoom_to(this, Some(1.), None, cx))),
            )
            .child(button(
                "zoom-in",
                IconName::ZoomIn,
                "editor.zoom_in",
                Some(zoom * 1.25),
            ))
            .child(button("fit", IconName::Maximize, "editor.fit", None));
        v_flex().size_full().child(canvas).child(controls)
    }
}

#[derive(Default)]
struct Preview {
    image: Option<Arc<RenderImage>>,
    task: Option<Task<()>>,
    target: Size<DevicePixels>,
}

fn resample(
    image: &Arc<RenderImage>,
    content: Size<Pixels>,
    folded: bool,
    window: &mut Window,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let target = content.to_device_pixels(window.scale_factor());
    let src = image.size(0);
    let (w, h) = (target.width.0 as u32, target.height.0 as u32);
    let init = |_: &mut Window, cx: &mut Context<Preview>| {
        cx.on_release(|preview, cx| {
            if let Some(image) = preview.image.take() {
                cx.drop_image(image, None);
            }
        })
        .detach();
        Preview::default()
    };
    // Keep one preview of each size across folds, scoped to this image and display scale.
    let mut slot = |name| {
        let key = SharedString::from(format!("{name}-{}-{}", image.id.0, window.scale_factor()));
        window.use_keyed_state(key, cx, init)
    };
    let expanded = slot("preview");
    let tile = slot("tile");
    let state = if folded { tile } else { expanded };
    let preview = state.read(cx);
    let downscale = w > 0 && h > 0 && target.width < src.width && target.height < src.height;
    if preview.target == target && (!downscale || preview.task.is_some() || preview.image.is_some())
    {
        return preview.image.clone();
    }
    let image = image.clone();
    state.update(cx, |preview, cx| {
        if let Some(old) = preview.image.take() {
            cx.drop_image(old, None);
        }
        preview.target = target;
        preview.task = None;
        if !downscale {
            return;
        }
        preview.task = Some(cx.spawn(async move |state, cx| {
            if !folded {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(70))
                    .await;
            }
            let frame = cx
                .background_spawn(async move {
                    let size = (src.width.0 as u32, src.height.0 as u32);
                    let frame =
                        image_processing::resize_bgra(image.as_bytes(0)?, size, (w, h), folded)?;
                    Some(Arc::new(RenderImage::new([::image::Frame::new(frame)])))
                })
                .await;
            state
                .update(cx, |slot, cx| {
                    slot.task = None;
                    slot.image = frame;
                    if slot.image.is_some() {
                        cx.notify();
                    }
                })
                .ok();
        }));
    });
    None
}
