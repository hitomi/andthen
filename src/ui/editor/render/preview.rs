use super::super::{Editor, Page};
use gpui::{Bounds, Pixels, RenderImage, canvas, div, prelude::*};
use std::{
    cell::{Cell, RefCell},
    sync::Arc,
};

// GPUI's Metal and D3D11 texture limits. Only reduce the display copy.
const MAX_TEXTURE: u32 = 16384;

#[derive(Default)]
pub(in crate::ui::editor) struct Preview {
    raster: RefCell<Option<Arc<RenderImage>>>,
    failed: Cell<bool>,
    #[cfg(target_os = "macos")]
    target: RefCell<Option<Metal>>,
    #[cfg(target_os = "macos")]
    ready: Cell<bool>,
}
impl Preview {
    pub fn invalidate(&self) {
        self.raster.borrow_mut().take();
        self.failed.set(false);
        #[cfg(target_os = "macos")]
        self.ready.set(false);
    }
    pub fn view(
        editor: &gpui::Entity<Editor>,
        bounds: Bounds<Pixels>,
        cx: &gpui::App,
    ) -> gpui::AnyElement {
        if editor.read(cx).preview.read(cx).failed.get() {
            return div()
                .absolute()
                .size_full()
                .flex()
                .justify_center()
                .items_center()
                .child(rust_i18n::t!("editor.render_failed").into_owned())
                .into_any_element();
        }
        let editor = editor.clone();
        canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                let e = editor.read(cx);
                let preview = e.preview.read(cx);
                if preview
                    .paint(&e.state.page, &e.base, bounds, window)
                    .is_none()
                {
                    preview.failed.set(true);
                    window.request_animation_frame();
                }
            },
        )
        .absolute()
        .size_full()
        .into_any_element()
    }
    fn paint(
        &self,
        page: &Page,
        base: &skia_safe::Image,
        bounds: Bounds<Pixels>,
        window: &mut gpui::Window,
    ) -> Option<()> {
        let mut raster = self.raster.borrow_mut();
        if raster.is_none() {
            #[cfg(target_os = "macos")]
            if self.draw_metal(page, base, window, bounds).is_ok() {
                return Some(());
            }
            let mut rgba = page.export(base)?;
            if rgba.width().max(rgba.height()) > MAX_TEXTURE {
                rgba = image_processing::thumbnail(rgba.into(), MAX_TEXTURE)?.into_rgba8();
            }
            image_processing::swap_red_blue(&mut rgba);
            *raster = Some(Arc::new(RenderImage::new([image::Frame::new(rgba)])));
        }
        window
            .paint_image(
                bounds,
                bounds,
                Default::default(),
                raster.as_ref()?.clone(),
                0,
                false,
            )
            .ok()
    }
    #[cfg(target_os = "macos")]
    fn draw_metal(
        &self,
        page: &Page,
        base: &skia_safe::Image,
        window: &mut gpui::Window,
        bounds: Bounds<Pixels>,
    ) -> anyhow::Result<()> {
        let size = page.layout().0;
        image_processing::check_rgba(size.width as u32, size.height as u32)?;
        anyhow::ensure!(
            size.width.max(size.height) <= MAX_TEXTURE as i32,
            "Oversized preview"
        );
        let mut target = self.target.borrow_mut();
        if target.as_ref().is_none_or(|t| t.size != size) {
            *target = Some(Metal::new(size)?);
        }
        let target = target.as_mut().unwrap();
        if !self.ready.get() {
            page.draw(&mut target.surface, base)
                .ok_or_else(|| anyhow::anyhow!("Skia drawing failed"))?;
            target
                .ctx
                .flush_and_submit()
                .map_err(|e| anyhow::anyhow!("{e:?}"))?;
            window.refresh_dynamic_texture(target.texture.0)?;
            self.ready.set(true);
        }
        window.paint_dynamic_texture(bounds, target.texture.0)
    }
}

#[cfg(target_os = "macos")]
struct Metal {
    size: skia_safe::ISize,
    texture: Target,
    surface: skia_safe::Surface,
    ctx: skia_safe::gpu::DirectContext,
}
#[cfg(target_os = "macos")]
impl Metal {
    fn new(size: skia_safe::ISize) -> anyhow::Result<Self> {
        use anyhow::Context;
        use gpui::DevicePixels;
        use objc2::rc::Retained;
        use skia_safe::{
            ColorType,
            gpu::{self, SurfaceOrigin, mtl},
        };
        let (w, h) = (size.width, size.height);
        let (texture, device, queue, raw) =
            gpui_apple::skia_target(gpui::size(DevicePixels(w), DevicePixels(h)))?;
        let texture = Target(texture);
        // Both renderers submit to the same queue. The Skia wrappers retain
        // these Metal objects and the GPUI registration lives with the target.
        let backend = unsafe {
            mtl::BackendContext::new(
                Retained::as_ptr(&device) as _,
                Retained::as_ptr(&queue) as _,
            )
        };
        let mut ctx = gpu::direct_contexts::make_metal(&backend, None).context("Metal context")?;
        let info = unsafe { mtl::TextureInfo::new(Retained::as_ptr(&raw) as _) };
        let target = gpu::backend_render_targets::make_mtl((w, h), &info);
        let surface = gpu::surfaces::wrap_backend_render_target(
            &mut ctx,
            &target,
            SurfaceOrigin::TopLeft,
            ColorType::BGRA8888,
            None,
            None,
        )
        .context("Metal surface")?;
        Ok(Self {
            size,
            texture,
            ctx,
            surface,
        })
    }
}
#[cfg(target_os = "macos")]
struct Target(gpui::DynamicTexture);
#[cfg(target_os = "macos")]
impl Drop for Target {
    fn drop(&mut self) {
        gpui_apple::release_skia_target(self.0);
    }
}
