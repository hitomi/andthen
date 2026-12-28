pub(super) mod backdrop;
pub(super) mod paragraph;
pub(super) mod preview;
use super::{Fill, Page, Style};
use image::RgbaImage;
use skia_safe::{self as sk, BlendMode, Color, Image, Paint, Path, Surface, TileMode};

// All compositing, including filter samples, stays in premultiplied RGBA.
pub(in crate::ui) fn from_image(image: impl Into<image::DynamicImage>) -> Option<Image> {
    let image = image.into();
    let has_alpha = image.color().has_alpha();
    let mut image = image.into_rgba8();
    if !has_alpha {
        return rgba(image, sk::AlphaType::Opaque);
    }
    for pixel in image.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        if alpha < 255 {
            for c in &mut pixel[..3] {
                *c = ((u16::from(*c) * alpha + 127) / 255) as u8;
            }
        }
    }
    rgba(image, sk::AlphaType::Premul)
}
fn rgba(image: RgbaImage, alpha: sk::AlphaType) -> Option<Image> {
    let info = sk::ImageInfo::new(
        (image.width() as i32, image.height() as i32),
        sk::ColorType::RGBA8888,
        alpha,
        None,
    );
    sk::images::raster_from_data(
        &info,
        sk::Data::new_with_owner(image.into_raw()),
        info.min_row_bytes(),
    )
}
pub(super) fn color([r, g, b, a]: [u8; 4]) -> Color {
    Color::from_argb(a, r, g, b)
}
// Composite overlapping parts once, so their joins keep the object's opacity.
pub(super) fn group(
    canvas: &sk::Canvas,
    bounds: sk::Rect,
    [r, g, b, alpha]: [u8; 4],
    draw: impl FnOnce(&Paint),
) {
    let mut fill = Paint::default();
    fill.set_anti_alias(true)
        .set_color(Color::from_rgb(r, g, b));
    if alpha == 255 {
        return draw(&fill);
    }
    canvas.save_layer_alpha(bounds.with_outset((1., 1.)), alpha.into());
    draw(&fill);
    canvas.restore();
}

pub(super) fn stroke(style: &Style) -> Paint {
    let mut ink = Paint::default();
    ink.set_anti_alias(true);
    ink.set_style(sk::paint::Style::Stroke)
        .set_stroke_width(style.width)
        .set_stroke_cap(sk::paint::Cap::Round)
        .set_stroke_join(sk::paint::Join::Round)
        .set_color(color(style.color));
    if style.dashed {
        ink.set_path_effect(sk::PathEffect::dash(
            &[3. * style.width, 2. * style.width],
            0.,
        ));
    }
    ink
}
pub(super) fn shape(dst: &mut Surface, p: &Path, style: &Style) -> Option<()> {
    let mut ink = Paint::default();
    ink.set_anti_alias(true);
    match style.fill {
        Fill::Solid => {
            dst.canvas()
                .draw_path(p, ink.set_color(color(style.fill_color)));
        }
        Fill::Blur | Fill::Mosaic
            if p.bounds()
                .intersects(sk::Rect::from(dst.image_info().bounds())) =>
        {
            let src = dst.image_snapshot_with_bounds(dst.image_info().bounds())?;
            let c = dst.canvas();
            let mut paint = Paint::default();
            paint.set_blend_mode(BlendMode::Src);
            let strength = style.strength.max(1.);
            if style.fill == Fill::Blur {
                paint.set_image_filter(sk::image_filters::blur(
                    (strength, strength),
                    TileMode::Clamp,
                    None,
                    None,
                )?);
                c.save();
                c.clip_path(p, None, true);
                c.draw_image(src, (0., 0.), Some(&paint));
            } else {
                let area = *p.bounds();
                let step = strength.round().max(2.);
                // Keep the original cell grid, allocating only cells touching the source.
                let axis = |start: f32, length: f32, limit: i32| {
                    let count = (length / step).ceil();
                    let cell = length / count;
                    let first = ((-start).max(0.) / cell).floor();
                    let last = ((limit as f32 - start) / cell).ceil().min(count);
                    (start + first * cell, (last - first) as i32, cell)
                };
                let (x, w, dx) = axis(area.left, area.width(), src.width());
                let (y, h, dy) = axis(area.top, area.height(), src.height());
                let info = sk::ImageInfo::new_n32_premul((w, h), None);
                let mut tile = c.new_surface(&info, None)?;
                let shader = src.to_shader(None, sk::FilterMode::Linear, None)?;
                tile.canvas()
                    .scale((1. / dx, 1. / dy))
                    .translate((-x, -y))
                    .draw_paint(
                        Paint::default()
                            .set_shader(shader)
                            .set_blend_mode(BlendMode::Src),
                    );
                let area = sk::Rect::from_xywh(x, y, w as f32 * dx, h as f32 * dy);
                let tile = tile.make_temporary_image()?;
                c.save();
                c.clip_path(p, None, true);
                c.draw_image_rect_with_sampling_options(
                    tile,
                    None,
                    area,
                    sk::FilterMode::Nearest,
                    &paint,
                );
            }
            c.restore();
        }
        _ => {}
    }
    if style.stroke {
        dst.canvas().draw_path(p, &stroke(style));
    }
    Some(())
}
impl Page {
    fn content(&self, dst: &mut Surface, base: &Image) -> Option<()> {
        dst.canvas()
            .clear(Color::TRANSPARENT)
            .draw_image(base, (0., 0.), None);
        let crop = sk::Rect::from(self.crop);
        for o in &self.layers {
            (o.tool.paint)(dst, o, crop)?;
        }
        let c = dst.canvas();
        let mut holes = self
            .layers
            .iter()
            .filter(|o| o.style.fill == Fill::Spotlight)
            .filter_map(|o| o.path())
            .filter(|path| {
                path.bounds().intersects(crop)
                    && path
                        .op(&Path::rect(crop, None), sk::PathOp::Intersect)
                        .is_some_and(|visible| !visible.is_empty())
            })
            .peekable();
        if holes.peek().is_some() {
            c.save();
            for hole in holes {
                c.clip_path(&hole, sk::ClipOp::Difference, true);
            }
            c.draw_color(Color::from_argb(140, 0, 0, 0), BlendMode::SrcATop);
            c.restore();
        }
        Some(())
    }
    pub(super) fn draw(&self, dst: &mut Surface, base: &Image) -> Option<()> {
        if !self.backdrop.enabled && self.crop == base.bounds() {
            return self.content(dst, base);
        }
        // Filters and lenses can read pixels outside the visible crop.
        let source = if self.layers.is_empty() {
            base.clone()
        } else {
            let mut surface = dst.new_surface_with_dimensions(base.dimensions())?;
            self.content(&mut surface, base)?;
            surface.make_temporary_image()?
        };
        let (_, x, y) = self.layout();
        let c = dst.canvas();
        c.clear(Color::TRANSPARENT).save();
        if self.backdrop.enabled {
            self.backdrop.draw(c, self.crop.width(), self.crop.height());
        }
        c.draw_image(
            source,
            ((x - self.crop.x()) as f32, (y - self.crop.y()) as f32),
            None,
        );
        c.restore();
        Some(())
    }

    pub(super) fn export(&self, base: &Image) -> Option<RgbaImage> {
        let size = self.layout().0;
        let info = sk::ImageInfo::new(size, sk::ColorType::RGBA8888, sk::AlphaType::Premul, None);
        let bytes = info.compute_min_byte_size();
        image_processing::check_rgba(size.width as u32, size.height as u32).ok()?;
        let mut surface = sk::surfaces::raster(&info, None, None)?;
        self.draw(&mut surface, base)?;
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(bytes).ok()?;
        pixels.resize(bytes, 0);
        if !surface.read_pixels(
            &info.with_alpha_type(sk::AlphaType::Unpremul),
            &mut pixels,
            info.min_row_bytes(),
            (0, 0),
        ) {
            return None;
        }
        RgbaImage::from_raw(size.width as u32, size.height as u32, pixels)
    }
}
