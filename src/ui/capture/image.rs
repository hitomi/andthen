use super::screen::Screen;
use crate::ui::editor::from_image;
use ::image::RgbaImage;
use gpui::{App, AppContext, Bounds, Pixels, Task};

type Rect = Bounds<Pixels>;

pub(super) fn density<T>(screens: &[Screen<T>], rect: Rect) -> f32 {
    screens
        .iter()
        .filter(|s| s.bounds.intersects(&rect))
        .map(|s| s.density)
        .fold(1., f32::max)
}

pub(super) fn edit(
    screens: &[Screen],
    rect: Rect,
    cx: &impl AppContext,
) -> Task<Option<skia_safe::Image>> {
    let screens = screens.to_vec();
    cx.background_spawn(async move { from_image(compose(&screens, rect)?) })
}

pub(super) fn dimensions(rect: Rect, scale: f32) -> (u32, u32) {
    let length = |v: Pixels| (f32::from(v) * scale).round().max(1.) as u32;
    (length(rect.size.width), length(rect.size.height))
}

pub(super) fn photo(screens: &[Screen<()>], rect: Rect, cx: &mut App) -> Task<Option<RgbaImage>> {
    let scale = density(screens, rect);
    let regions = screens
        .iter()
        .filter_map(|s| s.region(rect))
        .collect::<Vec<_>>();
    cx.spawn(async move |cx| {
        if regions.is_empty() {
            return None;
        }
        let mut frames = super::snapshot(&regions, &[], cx).await?;
        cx.background_spawn(async move {
            if regions.len() == 1 && regions[0].1 == rect {
                let mut image = frames.pop()?;
                for pixel in image.pixels_mut() {
                    pixel.0.swap(0, 2);
                    pixel.0[3] = 255;
                }
                return Some(image);
            }
            let tiles = regions.iter().zip(&frames).map(|(&(_, bounds), image)| {
                (
                    bounds,
                    image.width() as usize,
                    image.height() as usize,
                    image.as_raw().as_slice(),
                )
            });
            composite(rect, scale, tiles)
        })
        .await
    })
}

pub(super) fn compose(screens: &[Screen], rect: Rect) -> Option<RgbaImage> {
    let tiles = screens.iter().map(|s| {
        let size = s.frame.size(0);
        (
            s.bounds,
            size.width.0 as usize,
            size.height.0 as usize,
            s.frame.as_bytes(0).unwrap(),
        )
    });
    composite(rect, density(screens, rect), tiles)
}

// Round shared edges on a single output grid to avoid seams between displays.
fn composite<'a>(
    rect: Rect,
    scale: f32,
    tiles: impl Iterator<Item = (Rect, usize, usize, &'a [u8])>,
) -> Option<RgbaImage> {
    let (width, height) = dimensions(rect, scale);
    image_processing::check_rgba(width, height).ok()?;
    let mut output = RgbaImage::new(width, height);
    for (bounds, stride, rows, bytes) in tiles {
        let tile = bounds.intersect(&rect);
        let edge = |v: Pixels| (f32::from(v) * scale).round() as u32;
        let left = edge(tile.left() - rect.left());
        let right = edge(tile.right() - rect.left()).min(width);
        let top = edge(tile.top() - rect.top());
        let bottom = edge(tile.bottom() - rect.top()).min(height);
        if left >= right || top >= bottom {
            continue;
        }

        // Sample the center of each output pixel in the source frame (BGRA).
        let sample = |offset: Pixels, span: Pixels, count: usize| {
            let ratio = count as f32 / f32::from(span);
            move |i: u32| {
                let p = f32::from(offset) + (i as f32 + 0.5) / scale;
                ((p * ratio) as usize).min(count - 1)
            }
        };
        let offset = rect.origin - bounds.origin;
        let x = sample(offset.x, bounds.size.width, stride);
        let y = sample(offset.y, bounds.size.height, rows);
        let columns = (left..right).map(x).collect::<Vec<_>>();
        let data: &mut [u8] = output.as_mut();
        for row in top..bottom {
            let start = (row as usize * width as usize + left as usize) * 4;
            let target = &mut data[start..start + columns.len() * 4];
            let source = &bytes[y(row) * stride * 4..];
            for (pixel, &column) in target.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
                let i = column * 4;
                *pixel = [source[i + 2], source[i + 1], source[i], 255];
            }
        }
    }
    Some(output)
}
