//! A single frozen desktop feeds selection, pin visibility, recovery and recording.
//! All planes own tightly packed BGRA8 sRGB bytes in top-down row order.
use super::stage;
use andthen_application::{
    capture::{
        region::Display,
        scene::{
            Lease, Retake,
            freeze::{Camera, Crop, Frame, Notice, bitmap, select_previous},
        },
    },
    workspace::DesktopWorkspace,
};
use andthen_core::{Point, Rect, graphics::desktop::Raster};
use gpui::RenderImage;
use image::RgbaImage;
use std::{cell::RefCell, rc::Rc, sync::Arc};
type Window = (u32, i32, Rect, String, bool);
thread_local! {
    pub(crate) static DESKTOP: RefCell<Option<Rc<FrozenDesktop>>> = const {RefCell::new(None)};
    pub(crate) static RECOVERED:RefCell<Option<Vec<(u32,andthen_application::capture::region::Display)>>> = const{RefCell::new(None)};
}
pub(crate) fn camera(scene: &Lease) -> Option<Desktop> {
    crate::platform::freeze::scene()
        .filter(|s| s.same(scene))
        .map(Desktop)
}
fn report(text: String) {
    crate::platform::freeze::report(text);
}
pub(crate) fn texture(bgra: RgbaImage) -> Arc<RenderImage> {
    Arc::new(RenderImage::new([image::Frame::new(bgra)]))
}

pub(crate) struct Plane {
    pub(crate) plain: Arc<RenderImage>,
    pub(crate) pinned: Arc<RenderImage>,
    pub(crate) coverage: Vec<Rect>,
}
impl Plane {
    fn frame(&self, pins: bool) -> &Arc<RenderImage> {
        if pins { &self.pinned } else { &self.plain }
    }
}

pub(crate) struct FrozenDesktop {
    pub displays: Vec<(u32, Display)>,
    pub windows: Vec<Window>,
    pub rasters: Vec<Raster>,
    pub(crate) planes: Vec<Plane>,
    #[cfg(target_os = "macos")]
    pub(crate) excluded: Vec<u32>,
}

impl FrozenDesktop {
    pub(crate) fn frames(&self, pins: bool) -> Vec<Arc<RenderImage>> {
        self.planes.iter().map(|p| p.frame(pins).clone()).collect()
    }
    pub(crate) fn pins_available(&self) -> bool {
        self.planes.iter().any(|p| !p.coverage.is_empty())
    }
    pub(super) fn install(&self, scene: &Lease, pins: bool) -> bool {
        let mut live = scene.change();
        let installed = live.install_displays(
            self.displays.iter().enumerate().map(|(i, (_, screen))| {
                let r = self.rasters[i];
                (
                    *screen,
                    Point::new(r.width, r.height),
                    Some(self.planes[i].coverage.clone()),
                )
            }),
            self.pins_available(),
            pins,
            false,
        );
        if installed {
            live.frozen_windows(self.windows.iter().cloned());
        }
        drop(live);
        installed && stage::install(scene, self.frames(pins))
    }
}
pub(super) async fn crop_frame(
    desktop: &FrozenDesktop,
    frame: Rect,
    pins: bool,
    cx: &gpui::AsyncApp,
) -> Option<Arc<RgbaImage>> {
    let rasters = desktop.rasters.clone();
    let frames = desktop.frames(pins);
    cx.background_executor()
        .spawn(async move {
            bitmap::crop(&rasters, frame, |index| frames.get(index)?.as_bytes(0)).map(Arc::new)
        })
        .await
}

struct Replacement {
    desktop: Rc<FrozenDesktop>,
    pixels: Option<Arc<RgbaImage>>,
}

impl Replacement {
    async fn prepare(
        scene: &Lease,
        job: &Retake,
        desktop: Rc<FrozenDesktop>,
        cx: &gpui::AsyncApp,
    ) -> Option<Self> {
        if !job.pending(scene)
            || !DESKTOP.with_borrow(|old| {
                old.as_ref()
                    .is_some_and(|old| old.displays == desktop.displays)
            })
        {
            return None;
        }
        let pixels = if job.selection.width > 0. {
            let image = crop_frame(&desktop, job.selection, job.pins, cx).await?;
            // Never stretch existing artwork over a different pixel grid.
            if scene.editor()?.base.dimensions() != image.dimensions() {
                return None;
            }
            Some(image)
        } else {
            None
        };
        Some(Self { desktop, pixels })
    }
}

/// Keep the original planes, selected pixels and undo history together on
/// failure. Only publish the new planes after the matching crop is ready.
pub(super) async fn replace_desktop(
    scene: Lease,
    job: Retake,
    desktop: Option<Rc<FrozenDesktop>>,
    cx: &gpui::AsyncApp,
) {
    let candidate = match desktop {
        Some(desktop) => Replacement::prepare(&scene, &job, desktop, cx).await,
        None => None,
    };
    let pins = job.pins;
    let stale = crate::platform::freeze::stale();
    if camera(&scene).is_none() || !job.pending(&scene) {
        return;
    }
    let valid = job.finish(&scene);
    if stale {
        crate::platform::freeze::layout_changed();
        return;
    }
    if let Some(next) = candidate
        && valid
        && next.desktop.install(&scene, pins)
    {
        DESKTOP.replace(Some(next.desktop));
        if let Some(pixels) = next.pixels {
            stage::apply(&scene, pixels);
        } else {
            stage::repaint(&scene);
        }
    } else {
        stage::repaint(&scene);
        stage::feedback(
            &scene,
            Some(crate::library::label(
                "刷新失败，已保留原画面。",
                "Could not refresh. Kept the previous frame.",
            )),
            false,
        );
    }
}

pub(crate) fn select_pixels(scene: &Lease, rect: Rect, release: Point, snapped: bool) {
    if let Some(device) = camera(scene) {
        scene.select_pixels(&device, rect, release, snapped);
    }
}
pub(crate) fn recompose_pixels(scene: &Lease) {
    scene.recompose_pixels(&Desktop(scene.clone()));
}

pub(crate) fn previous_region(scene: &Lease) {
    let Some(device) = camera(scene) else { return };
    let last = DesktopWorkspace::application().and_then(|a| a.preferences.get()?.last_region());
    select_previous(scene, &device, last.as_ref());
}

pub(crate) struct Desktop(pub(crate) Lease);

impl Desktop {
    fn recover(&self) -> bool {
        let Some(base) = crate::capture::canvas::current(&self.0).map(|canvas| canvas.base.clone())
        else {
            return false;
        };
        let screens = crate::platform::freeze::screens();
        let Some((_, screen)) = screens.first().copied() else {
            return false;
        };
        let size = Point::new(base.width().into(), base.height().into());
        if !self
            .0
            .change()
            .install_displays([(screen, size, Some(Vec::new()))], false, false, true)
        {
            return false;
        }
        // Rebind only the backing texture. The accepted editor, pending
        // text, annotations, version and undo history remain in this scene.
        let texture = crate::capture::canvas::texture((*base).clone());
        if !stage::install(&self.0, vec![texture]) {
            return false;
        }
        RECOVERED.replace(Some(screens));
        DESKTOP.take();
        true
    }
}
impl Camera for Desktop {
    fn install(&self, include: Frame) -> bool {
        if include == Frame::Selection {
            return self.recover();
        }
        DESKTOP
            .with_borrow(Clone::clone)
            .is_some_and(|d| d.install(&self.0, include == Frame::WithPins))
    }
    type Pixels = Arc<RgbaImage>;
    fn crop(&self, job: Crop) {
        let (Some(cx), Some(desktop)) = (
            crate::platform::async_app(),
            DESKTOP.with_borrow(Clone::clone),
        ) else {
            job.complete(self, None);
            return;
        };
        let device = Desktop(self.0.clone());
        let frame = job.frame;
        cx.spawn(async move |cx| {
            let result = crop_frame(&desktop, frame, job.pins, cx)
                .await
                .map(|pixels| {
                    let size = Point::new(pixels.width().into(), pixels.height().into());
                    (pixels, size)
                });
            job.complete(&device, result);
        })
        .detach()
    }
    fn refresh(&self) {
        stage::repaint(&self.0)
    }
    fn apply(&self, pixels: Self::Pixels) {
        stage::apply(&self.0, pixels);
    }
    fn cancel(&self) {
        stage::close(&self.0)
    }
    fn present(&self) {
        stage::show(&self.0)
    }
    fn notice(&self, scene: &Lease, notice: Notice) {
        use crate::library::label;
        let reason = match notice {
            Notice::NoRegion => label(
                "没有可复用的区域，或屏幕布局已改变，请重新框选。",
                "No previous area fits this display layout. Select a new area.",
            ),
            Notice::DisplayFailed => label(
                "无法截取当前显示器，请重试。",
                "Could not capture this display. Try again.",
            ),
            Notice::CropFailed => label(
                "无法更新选区，已保留原图。",
                "Could not update the selection. The original image is unchanged.",
            ),
            Notice::RegionFailed => label(
                "无法截取上次区域，请重新框选。",
                "The previous area could not be captured. Select a new area.",
            ),
            Notice::SelectionPreserved => label(
                "屏幕布局已变化，已固定原选区和标注。",
                "Display layout changed. Your selection and annotations are preserved.",
            ),
            Notice::ScreenUnavailable => {
                crate::capture::freeze::report(
                    label(
                        "无法在当前屏幕恢复截图。",
                        "Could not restore the capture on the current display.",
                    )
                    .into(),
                );
                return;
            }
            Notice::LayoutChanged => label(
                "屏幕布局已变化，已重新冻结，请重新选择范围。",
                "Display layout changed. The screen was captured again. Select a new area.",
            ),
        };
        crate::capture::stage::feedback(scene, Some(reason), false);
    }
}
