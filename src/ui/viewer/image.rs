use super::ViewerSize;
use crate::{clipboard, ui::editor};
use gpui::{prelude::*, *};
use gpui_component::native_menu::NativeMenu;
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
}

impl ImageViewer {
    pub fn new(image: Arc<RenderImage>) -> Self {
        Self { image }
    }

    pub(super) fn size(&self) -> Size<Pixels> {
        self.image.size(0).to_pixels(1.)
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
        let body = div().size_full().on_action(cx.listener(Self::action));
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
                        crate::platform::show_warning(&t!("editor.invalid"));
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
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let image = self.image.clone();
        container_query(move |size, window, cx| {
            let bounds =
                ObjectFit::Contain.get_bounds(Bounds::new(Point::default(), size), image.size(0));
            // Let GPUI advance animated images instead of caching their first frame.
            let preview = if image.frame_count() == 1 {
                resample(&image, bounds.size, false, window, cx)
            } else {
                None
            };
            img(preview.unwrap_or(image))
                .size_full()
                .object_fit(ObjectFit::Contain)
        })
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
