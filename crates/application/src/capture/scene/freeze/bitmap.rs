//! Native-resolution desktop composition, independent of GPUI or the OS.
//! Inputs match GPUI's straight BGRA texture memory. Only the final selected
//! area is converted to RGBA for editing. Pixels outside all monitors stay clear.
use andthen_core::{
    Rect,
    graphics::desktop::{Raster, Tile, andthen_capture_coverage, plan},
};
use image::{RgbaImage, imageops};

fn dimensions(w: f64, h: f64) -> Option<(u32, u32)> {
    if !(1.0..=16384.).contains(&w)
        || !(1.0..=16384.).contains(&h)
        || w.fract() != 0.
        || h.fract() != 0.
        || w * h > 134_217_728.
    {
        return None;
    }
    Some((w as u32, h as u32))
}

/// The hardware capture supplies the individual layer *without* the OS
/// window opacity. Apply it once while building the frozen, pinned variant.
pub struct Layer {
    pub frame: Rect,
    pub alpha: f64,
    pub bgra: RgbaImage,
}

#[derive(Default)]
pub struct Composite {
    pub bgra: Option<RgbaImage>,
    pub coverage: Vec<Rect>,
}

/// Layers arrive in front-to-back order. Only displays with intersecting
/// layers allocate a second full-size texture. Both variants share one instant.
pub fn overlay(display: Raster, base: &RgbaImage, layers: &[Layer]) -> Option<Composite> {
    let (width, height) = dimensions(display.width, display.height)?;
    if base.dimensions() != (width, height) {
        return None;
    }
    let mut composed = Composite::default();
    for layer in layers.iter().rev() {
        let rect = andthen_capture_coverage(display, layer.frame);
        let Some(area) = rect.intersection(Rect::new(0., 0., display.width, display.height)) else {
            continue;
        };
        if !layer.alpha.is_finite() || layer.alpha <= 0. {
            continue;
        }
        let (w, h) = dimensions(rect.width, rect.height)?;
        let mut adjusted;
        let pixels = if (w, h) != layer.bgra.dimensions() || layer.alpha < 1. {
            adjusted = if (w, h) != layer.bgra.dimensions() {
                imageops::resize(&layer.bgra, w, h, imageops::FilterType::Nearest)
            } else {
                layer.bgra.clone()
            };
            if layer.alpha < 1. {
                for pixel in adjusted.pixels_mut() {
                    pixel[3] = (f64::from(pixel[3]) * layer.alpha).round() as u8;
                }
            }
            &adjusted
        } else {
            &layer.bgra
        };
        let output = composed.bgra.get_or_insert_with(|| base.clone());
        imageops::overlay(
            output,
            pixels,
            rect.x as i64,
            (display.height - rect.top()) as i64,
        );
        composed.coverage.push(area);
    }
    Some(composed)
}

pub fn crop<'a>(
    displays: &[Raster],
    region: Rect,
    pixels: impl Fn(usize) -> Option<&'a [u8]>,
) -> Option<RgbaImage> {
    if ![region.x, region.y, region.width, region.height]
        .into_iter()
        .all(f64::is_finite)
        || region.width <= 0.
        || region.height <= 0.
    {
        return None;
    }
    let mut tiles = vec![
        Tile {
            source: Rect::default(),
            native: Rect::default(),
            target: Rect::default(),
            destination: Rect::default(),
            index: 0
        };
        displays.len()
    ];
    let layout = plan(displays, region, Some(&mut tiles));
    if layout.count == 0 {
        return None;
    }
    let (width, height) = dimensions(layout.size.x, layout.size.y)?;
    let mut out = vec![0; (width * height * 4) as usize];
    // Map destination pixel centers to integer source samples. At native
    // scale an entire row is a single slice copy; other scales never blend
    // text edges, or allocate a temporary floating-point image.
    let sample = |index: u32, from: u32, to: u32| ((2 * index + 1) * from) / (2 * to);
    for tile in &tiles[..layout.count] {
        let raster = displays[tile.index];
        let (w, h) = dimensions(raster.width, raster.height)?;
        let bgra = pixels(tile.index)?;
        let s = tile.source;
        let t = tile.target;
        if !Rect::new(0., 0., w as f64, h as f64).encloses(s)
            || !Rect::new(0., 0., layout.size.x, layout.size.y).encloses(t)
        {
            return None;
        }
        let (sw, sh) = dimensions(s.width, s.height)?;
        let (tw, th) = dimensions(t.width, t.height)?;
        let (tx, ty) = (t.x as u32, (layout.size.y - t.top()) as u32);
        for y in 0..th {
            let row = s.y as u32 + sample(y, sh, th);
            let start = ((row * w + s.x as u32) * 4) as usize;
            let src = bgra.get(start..start + (sw * 4) as usize)?;
            let offset = (((ty + y) * width + tx) * 4) as usize;
            let dst = out.get_mut(offset..offset + (tw * 4) as usize)?;
            if sw == tw {
                dst.copy_from_slice(src);
            } else {
                for (x, pixel) in dst.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let from = (sample(x as u32, sw, tw) * 4) as usize;
                    pixel.copy_from_slice(&src[from..from + 4]);
                }
            }
            for pixel in dst.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
    }
    RgbaImage::from_raw(width, height, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn display(x: f64, y: f64, scale: f64) -> Raster {
        Raster {
            frame: Rect::new(x, y, 4., 3.),
            scale,
            width: 4. * scale,
            height: 3. * scale,
        }
    }

    #[test]
    fn mixed_scale_crop_preserves_native_rows_and_transparent_gaps() {
        let screens = [display(-4., -1., 1.), display(0., 0., 2.)];
        let left = RgbaImage::from_pixel(4, 3, Rgba([7, 1, 2, 255]));
        let right = RgbaImage::from_fn(8, 6, |x, y| Rgba([x as u8, y as u8, 38, 255]));
        let areas = [&left, &right];
        let result = crop(&screens, Rect::new(-1., 0., 3., 3.), |i| {
            Some(areas[i].as_raw())
        })
        .unwrap();
        assert_eq!(result.dimensions(), (6, 6));
        assert_eq!(result[(0, 0)], Rgba([0; 4]));
        assert_eq!(result[(1, 2)], Rgba([2, 1, 7, 255]));
        assert_eq!(result[(2, 0)], Rgba([38, 0, 0, 255]));
        assert_eq!(result[(5, 5)], Rgba([38, 5, 3, 255]));
        assert!(crop(&screens, Rect::new(0., 0., 2., 1.), |_| Some(&[])).is_none());
    }

    #[test]
    fn front_pin_is_composed_last_and_clipped_at_top_left_without_changing_base() {
        let d = display(-4., -1., 1.);
        let base = RgbaImage::from_pixel(4, 3, Rgba([0, 0, 0, 255]));
        let layer = |frame, bgra| Layer {
            frame,
            alpha: 1.,
            bgra: RgbaImage::from_pixel(2, 2, Rgba(bgra)),
        };
        let front = layer(Rect::new(-5., 1., 2., 2.), [77, 66, 55, 255]);
        let back = layer(Rect::new(-4., 0., 2., 2.), [11, 22, 33, 255]);
        let result = overlay(d, &base, &[front, back]).unwrap();
        let composed = result.bgra.unwrap();
        assert_eq!(result.coverage[1], Rect::new(0., 2., 1., 1.));
        assert_eq!(composed[(0, 0)][0], 77);
        assert_eq!(composed[(0, 1)][0], 11);
        assert_eq!(composed[(0, 2)], base[(0, 2)]);
        assert_eq!(base[(0, 0)][0], 0);
    }
}
