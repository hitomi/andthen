use super::Pixel;
use andthen_core::{Rect, canvas::andthen_image_size_valid, palette};
use image::{Rgba, RgbaImage};
use std::io::Cursor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub [u8; 3]);

impl Rgb {
    pub fn hex(self) -> String {
        let [r, g, b] = self.0;
        format!("#{r:02X}{g:02X}{b:02X}")
    }
    pub fn label(self, rgb: bool) -> String {
        let [r, g, b] = self.0;
        if rgb {
            format!("rgb({r}, {g}, {b})")
        } else {
            self.hex()
        }
    }
}

pub struct Raster(RgbaImage);

impl Raster {
    pub fn decode(composite: &[u8], marks: Option<&[u8]>, gray: bool) -> Option<Self> {
        let (w, h) = image::ImageReader::new(Cursor::new(composite))
            .with_guessed_format()
            .ok()?
            .into_dimensions()
            .ok()?;
        if !andthen_image_size_valid(w.into(), h.into()) {
            return None;
        }
        let image = image::load_from_memory(composite).ok()?;
        if (image.width(), image.height()) != (w, h) {
            return None;
        }
        let bitmap = if gray {
            image.grayscale().into_rgba8()
        } else {
            image.into_rgba8()
        };
        Self::masked(bitmap, marks)
    }
    pub fn rgba(data: &[u8], w: u32, h: u32, marks: Option<&[u8]>) -> Option<Self> {
        if !andthen_image_size_valid(w.into(), h.into())
            || data.len() != w as usize * h as usize * 4
        {
            return None;
        }
        Self::masked(RgbaImage::from_raw(w, h, data.to_vec())?, marks)
    }
    fn masked(mut bitmap: RgbaImage, marks: Option<&[u8]>) -> Option<Self> {
        let (w, h) = bitmap.dimensions();
        let exclusions = crate::markup::recognition_masks(marks, w, h)?;
        for r in exclusions {
            let first = (r.x.floor() as u32).min(w);
            let end = (r.right().ceil() as u32).min(w);
            if first >= end {
                continue;
            }
            let top = h.saturating_sub(r.top().ceil() as u32);
            let bottom = h.saturating_sub(r.y.floor() as u32);
            for y in top..bottom {
                let start = (y * w + first) as usize * 4;
                bitmap.as_mut()[start..start + (end - first) as usize * 4].fill(0);
            }
        }
        Some(Self(bitmap))
    }
    pub fn size(&self) -> (u32, u32) {
        self.0.dimensions()
    }
    pub fn thumbnail(&self) -> RgbaImage {
        image::imageops::thumbnail(&self.0, 80, 80)
    }
    pub fn at(&self, p: Pixel) -> Option<Rgb> {
        let [r, g, b, a] = self
            .0
            .get_pixel_checked(p.x.try_into().ok()?, p.y.try_into().ok()?)?
            .0;
        (a > 0).then_some(Rgb([r, g, b]))
    }
    pub fn palette(&self, region: Rect, cancelled: impl Fn() -> bool) -> Vec<Rgb> {
        let (w, h) = self.size();
        let (left, top, right, bottom) = if region == Rect::default() {
            (0, 0, w, h)
        } else {
            (
                region.x.floor() as u32,
                region.y.floor() as u32,
                (region.right().ceil() as u32).min(w),
                (region.top().ceil() as u32).min(h),
            )
        };
        if left >= right || top >= bottom {
            return vec![];
        }
        let (pixels, _) = self.0.as_raw().as_chunks::<4>();
        let rows = (top..bottom)
            .map(|y| &pixels[(y * w + left) as usize..(y * w + right) as usize])
            .collect::<Vec<_>>();
        palette::palette(&rows, 6, cancelled)
            .into_iter()
            .map(|v| Rgb([v.red, v.green, v.blue].map(|level| (level * 255.).round() as u8)))
            .collect()
    }
}

/// Match the existing swatch strip dimensions. The optional monospaced HEX
/// captions are rasterized once per strip, without a platform font dependency.
pub fn strip(colors: &[Rgb], labels: bool) -> Option<Vec<u8>> {
    let count = u32::try_from(colors.len()).ok()?;
    if count == 0 {
        return None;
    }
    let (side, cols) = if count <= 204 {
        (160, count)
    } else {
        (80, (f64::from(count).sqrt().ceil() as u32))
    };
    let stride = side + if labels { 32 } else { 0 };
    let width = side * cols;
    let height = stride * count.div_ceil(cols);
    if !andthen_image_size_valid(width.into(), height.into()) {
        return None;
    }
    let mut image = RgbaImage::new(width, height);
    let alphabet = if labels { Some(glyphs()?) } else { None };
    for (index, color) in colors.iter().enumerate() {
        let x = (index as u32 % cols) * side;
        let y = (index as u32 / cols) * stride;
        let [r, g, b] = color.0;
        for dy in 0..stride {
            let c = if dy < side {
                Rgba([r, g, b, 255])
            } else {
                Rgba([255; 4])
            };
            for dx in 0..side {
                image.put_pixel(x + dx, y + dy, c)
            }
        }
        if let Some(font) = &alphabet {
            for (i, ch) in color.hex().bytes().enumerate() {
                let index = match ch {
                    b'0'..=b'9' => ch - b'0',
                    b'A'..=b'F' => 10 + ch - b'A',
                    _ => 16,
                } as u32;
                let left = x + (side - 70) / 2 + i as u32 * 10;
                for dy in 0..16 {
                    let src = ((dy * 170 + index * 10) * 4) as usize;
                    let dst = (((y + side + 8 + dy) * width + left) * 4) as usize;
                    image.as_mut()[dst..dst + 40].copy_from_slice(&font.data()[src..src + 40]);
                }
            }
        }
    }
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

fn glyphs() -> Option<tiny_skia::Pixmap> {
    use tiny_skia::{
        Color, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform,
    };
    let mut font = Pixmap::new(170, 16)?;
    font.fill(Color::WHITE);
    let mut paint = Paint::default();
    paint.set_color_rgba8(21, 21, 22, 255);
    let stroke = Stroke {
        width: 1.45,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    for g in 0..17 {
        let mut p = PathBuilder::new();
        let line = |p: &mut PathBuilder, points: &[(f32, f32)]| {
            p.move_to(points[0].0, points[0].1);
            for &(x, y) in &points[1..] {
                p.line_to(x, y);
            }
        };
        match g {
            0 => p.push_oval(Rect::from_xywh(2., 3., 6., 10.)?),
            1 => {
                line(&mut p, &[(2.5, 5.), (5.5, 3.), (5.5, 13.)]);
                line(&mut p, &[(2.5, 13.), (8., 13.)]);
            }
            2 => {
                p.move_to(2., 5.5);
                p.cubic_to(2.4, 1.6, 9., 2.3, 7.7, 6.6);
                p.quad_to(7.4, 7.7, 2., 13.);
                p.line_to(8., 13.);
            }
            3 => {
                line(&mut p, &[(2.2, 3.), (7.4, 3.), (4.2, 7.4)]);
                p.cubic_to(10.8, 6.8, 8., 16., 2., 12.);
            }
            4 => line(&mut p, &[(6.6, 13.), (6.6, 3.), (1.5, 10.), (8.5, 10.)]),
            5 => {
                line(&mut p, &[(7.6, 3.), (2.8, 3.), (2.3, 7.6)]);
                p.cubic_to(9., 4., 10.3, 15.3, 2., 12.3);
            }
            6 => {
                p.push_oval(Rect::from_xywh(2., 7., 6., 6.)?);
                p.move_to(2., 10.);
                p.cubic_to(1.8, 5., 4., 2., 7.5, 3.3);
            }
            7 => line(&mut p, &[(2., 3.), (8., 3.), (3.5, 13.)]),
            8 => {
                p.push_oval(Rect::from_xywh(2.4, 3., 5.2, 4.6)?);
                p.push_oval(Rect::from_xywh(1.9, 7.6, 6.2, 5.4)?);
            }
            9 => {
                p.push_oval(Rect::from_xywh(2., 3., 6., 6.)?);
                p.move_to(8., 6.);
                p.cubic_to(8.2, 11., 6., 14., 2.5, 12.7);
            }
            10 => {
                line(&mut p, &[(1.5, 13.), (5., 3.), (8.5, 13.)]);
                line(&mut p, &[(2.7, 10.), (7.3, 10.)]);
            }
            11 => {
                line(&mut p, &[(2., 13.), (2., 3.), (5., 3.)]);
                p.cubic_to(9., 3., 9., 7.6, 5., 7.6);
                p.cubic_to(9.4, 7.6, 9.4, 13., 5., 13.);
                p.close();
                line(&mut p, &[(2., 7.6), (5., 7.6)]);
            }
            12 => {
                p.move_to(8., 4.1);
                p.cubic_to(-0.1, -2., -0.1, 18., 8., 11.9);
            }
            13 => {
                line(&mut p, &[(2., 13.), (2., 3.), (4., 3.)]);
                p.cubic_to(9.5, 3., 9.5, 13., 4., 13.);
                p.close();
            }
            14 | 15 => {
                line(&mut p, &[(8., 3.), (2., 3.), (2., 13.)]);
                if g == 14 {
                    p.line_to(8., 13.);
                }
                line(&mut p, &[(2., 7.8), (7., 7.8)]);
            }
            _ => {
                for (x, y) in [(4., 6.), (7., 10.)] {
                    line(&mut p, &[(x, 3.), (x - 1.5, 13.)]);
                    line(&mut p, &[(1.5, y), (8., y)]);
                }
            }
        }
        font.stroke_path(
            &p.finish()?,
            &paint,
            &stroke,
            Transform::from_translate(g as f32 * 10., 0.),
            None,
        );
    }
    Some(font)
}
