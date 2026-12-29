use super::screen::Screen;
use crate::ui::editor::from_image;
use ::image::RgbaImage;
use gpui::{AppContext, AsyncApp, Bounds, DisplayId, Pixels, Task};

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

// The same desktop region and pixel grid are used for every frame of a scroll.
pub(super) struct Area {
    rect: Rect,
    scale: f32,
    regions: Vec<(DisplayId, Rect)>,
}

impl Area {
    pub fn new(screens: &[Screen<()>], rect: Rect) -> Self {
        Self {
            rect,
            scale: density(screens, rect),
            regions: screens.iter().filter_map(|s| s.region(rect)).collect(),
        }
    }

    pub async fn capture(&self, cx: &AsyncApp) -> Option<Vec<RgbaImage>> {
        if self.regions.is_empty() {
            return None;
        }
        crate::platform::capture::freeze(&self.regions, &[], cx).await
    }

    pub fn compose(&self, mut frames: Vec<RgbaImage>) -> Option<RgbaImage> {
        if self.regions.len() == 1 && self.regions[0].1 == self.rect {
            let mut image = frames.pop()?;
            image_processing::screen_rgba(&mut image);
            return Some(image);
        }
        let tiles = self
            .regions
            .iter()
            .zip(&frames)
            .map(|(&(_, bounds), image)| {
                (
                    bounds,
                    image.width() as usize,
                    image.height() as usize,
                    image.as_raw().as_slice(),
                )
            });
        composite(self.rect, self.scale, tiles)
    }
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

        let origin = bounds.origin - rect.origin;
        image_processing::blit_screen(
            &mut output,
            [left, top, right, bottom],
            bytes,
            (stride, rows),
            [origin.x, origin.y, bounds.size.width, bounds.size.height]
                .map(|v| f32::from(v) * scale),
        );
    }
    Some(output)
}
