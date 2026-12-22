//! ImageIO orients and color-converts once. Only protected, opaque BGRA
//! pixels leave Rust, including all native retries and the GPUI preview.
use super::image_io;
use andthen_application::{capture::recognition::search::Exclusions, markup};
use andthen_core::Rect;
use image::{
    Rgba, RgbaImage,
    imageops::{self, FilterType},
};
use std::sync::Arc;

pub(super) enum Source {
    Stored(Option<Arc<[u8]>>),
    Canvas(Vec<Rect>, (u32, u32)),
}

pub(super) struct Frame {
    pub pixels: RgbaImage,
    pub masks: Exclusions,
}

impl Source {
    pub fn prepare(self, bytes: &[u8]) -> Option<Frame> {
        let input = image_io::recognition_pixels(bytes)?;
        let size = (input.width, input.height);
        let rects = match self {
            Self::Stored(data) => markup::recognition_masks(data.as_deref(), size.0, size.1)?,
            Self::Canvas(rects, expected) if size == expected => rects,
            Self::Canvas(..) => return None,
        };
        let masks = Exclusions::new(size, rects)?;
        let mut pixels = RgbaImage::from_raw(size.0, size.1, input.bgra)?;
        masks.redact(pixels.as_mut(), 4)?;
        flatten(&mut pixels);
        Some(Frame { pixels, masks })
    }
}

// White lettering on a transparent canvas needs a dark background and
// vice versa. Sample only pixels remaining after redaction.
fn flatten(image: &mut RgbaImage) {
    let (w, h) = image.dimensions();
    let (mut dark, mut middle, mut light) = (0, 0, 0);
    for y in (0..h).step_by((h / 48).max(1) as usize) {
        for x in (0..w).step_by((w / 64).max(1) as usize) {
            let [b, g, r, a] = image.get_pixel(x, y).0.map(u16::from);
            if a == 0 {
                continue;
            }
            if b + g + r <= a {
                dark += 1;
            } else if b + g + r >= 2 * a {
                light += 1;
            } else {
                middle += 1;
            }
        }
    }
    let matte = if dark > 0 && light > 0 && middle <= dark.min(light) {
        128
    } else if light > dark {
        0
    } else {
        255
    };
    for pixel in image.pixels_mut() {
        let a = u16::from(pixel[3]);
        if a == 255 {
            continue;
        }
        let background = (matte * (255 - a) + 127) / 255;
        for c in &mut pixel.0[..3] {
            *c = (u16::from(*c).min(a) + background).min(255) as u8;
        }
        pixel[3] = 255;
    }
}

pub(super) fn thumbnail(image: &RgbaImage) -> RgbaImage {
    let scale = (1536. / f64::from(image.width().max(image.height()))).min(1.);
    let scaled = |size: u32| (f64::from(size) * scale).round().max(1.) as u32;
    imageops::resize(
        image,
        scaled(image.width()),
        scaled(image.height()),
        FilterType::Triangle,
    )
}

// Dense standalone codes can fail Vision at both one pixel per module
// and very large scales. Keep modules integral and restore the quiet zone.
// The second return value maps the normalized retry back to the source.
pub(super) fn normalize(image: &RgbaImage) -> Option<(RgbaImage, Rect)> {
    let size = image.width();
    if image.height() != size || !(128..=4096).contains(&size) {
        return None;
    }
    let black = |p: &Rgba<u8>| p.0 == [0, 0, 0, 255];
    let top = image.rows().position(|mut row| row.any(black))? as u32;
    let row = |x| image.get_pixel(x, top);
    let left = (0..size).find(|&x| black(row(x)))?;
    let right = (0..size).rfind(|&x| black(row(x)))?;
    let side = right - left + 1;
    let finder = (left..=right).take_while(|&x| black(row(x))).count() as u32;
    if finder < 7
        || !finder.is_multiple_of(7)
        || (left..=right).rev().take_while(|&x| black(row(x))).count() != finder as usize
        || left.abs_diff(size - right - 1) > 1
        || top.abs_diff(size.checked_sub(top + side)?) > 1
    {
        return None;
    }
    let module = finder / 7;
    let modules = side / module;
    if !side.is_multiple_of(module)
        || !(21..=177).contains(&modules)
        || !(modules - 21).is_multiple_of(4)
    {
        return None;
    }
    let canvas = 1024;
    let extent = modules * (canvas / (modules + 8));
    let margin = (canvas - extent) / 2;
    if size == canvas && side == extent {
        return None;
    }
    let code = imageops::crop_imm(image, left, top, side, side).to_image();
    let scaled = imageops::resize(&code, extent, extent, FilterType::Nearest);
    let mut normalized = RgbaImage::from_pixel(canvas, canvas, Rgba([255; 4]));
    imageops::replace(&mut normalized, &scaled, margin.into(), margin.into());
    let ratio = f64::from(side) / f64::from(extent);
    let scale = ratio * f64::from(canvas) / f64::from(size);
    let origin = |p| (f64::from(p) - f64::from(margin) * ratio) / f64::from(size);
    Some((
        normalized,
        Rect::new(origin(left), origin(top), scale, scale),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transparent_channels_cannot_reappear_in_recognition_or_preview() {
        let mut image = RgbaImage::from_pixel(8, 8, Rgba([17, 33, 91, 0]));
        image.put_pixel(0, 0, Rgba([255, 255, 255, 255]));
        flatten(&mut image);
        assert_eq!(image.get_pixel(0, 0).0, [255; 4]);
        assert_eq!(image.get_pixel(1, 0).0, [0, 0, 0, 255]);
        assert_eq!(thumbnail(&image), image);

        let mut mixed = RgbaImage::from_pixel(8, 8, Rgba([0; 4]));
        mixed.put_pixel(0, 0, Rgba([0, 0, 0, 255]));
        mixed.put_pixel(1, 0, Rgba([255; 4]));
        flatten(&mut mixed);
        assert_eq!(mixed.get_pixel(2, 0).0, [128, 128, 128, 255]);
    }

    #[test]
    fn normalized_retry_projects_back_to_the_original_code() {
        let mut image = RgbaImage::from_pixel(256, 256, Rgba([255; 4]));
        for x in (44..100).chain(156..212) {
            image.put_pixel(x, 44, Rgba([0, 0, 0, 255]));
        }
        let (retry, mapping) = normalize(&image).unwrap();
        assert_eq!(retry.dimensions(), (1024, 1024));
        let left = retry
            .rows()
            .find_map(|mut row| row.position(|p| p[0] == 0))
            .unwrap();
        assert!((mapping.x + mapping.width * left as f64 / 1024. - 44. / 256.).abs() < 1e-9);
    }
}
