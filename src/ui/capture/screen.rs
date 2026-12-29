use crate::platform::capture;
use gpui::*;
use std::sync::Arc;

type Rect = Bounds<Pixels>;
type Pos = Point<Pixels>;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Screen<T = Arc<RenderImage>> {
    pub id: DisplayId,
    pub uuid: Option<uuid::Uuid>,
    pub bounds: Rect,
    // Desktop units per logical UI point, independent of capture resolution.
    pub ui_scale: f32,
    pub density: f32,
    pub frame: T,
}

impl<T> Screen<T> {
    pub fn new(display: &dyn PlatformDisplay, bounds: Rect, density: f32, frame: T) -> Self {
        Self {
            id: display.id(),
            bounds,
            uuid: display.uuid().ok(),
            ui_scale: bounds.size.width / display.bounds().size.width,
            density,
            frame,
        }
    }

    pub fn local(&self, p: Pos, viewport: Size<Pixels>) -> Pos {
        let p = p - self.bounds.origin;
        point(
            p.x * (viewport.width / self.bounds.size.width),
            p.y * (viewport.height / self.bounds.size.height),
        )
    }

    pub fn viewport(&self) -> Size<Pixels> {
        self.bounds.size / self.ui_scale
    }

    pub fn desktop_rect(&self, rect: Rect) -> Rect {
        Rect::new(
            self.bounds.origin + rect.origin * self.ui_scale,
            rect.size.map(|n| n * self.ui_scale),
        )
    }

    pub fn local_rect(&self, rect: Rect) -> Rect {
        Rect::new(
            (rect.origin - self.bounds.origin) / self.ui_scale,
            rect.size / self.ui_scale,
        )
    }
}

impl Screen<()> {
    pub fn displays(cx: &App) -> Vec<Self> {
        cx.displays()
            .iter()
            .filter_map(|d| {
                let bounds = capture::desktop(d.id());
                (!bounds.is_empty())
                    .then(|| Self::new(d.as_ref(), bounds, capture::density(d.id()), ()))
            })
            .collect()
    }

    // Round outward so a fractional edge on another display keeps its source pixels.
    pub fn region(&self, rect: Rect) -> Option<(DisplayId, Rect)> {
        let tile = self.bounds.intersect(&rect);
        if tile.is_empty() {
            return None;
        }
        let origin = self.bounds.origin;
        let a = (tile.origin - origin).map(|v| (v * self.density).floor() / self.density);
        let b = (tile.bottom_right() - origin).map(|v| (v * self.density).ceil() / self.density);
        Some((self.id, Rect::from_corners(origin + a, origin + b)))
    }
}

pub(super) fn bounds<T>(screens: &[Screen<T>]) -> Rect {
    screens
        .iter()
        .map(|s| s.bounds)
        .reduce(|a, b| a.union(&b))
        .unwrap_or_default()
}

pub(super) fn at<T>(screens: &[Screen<T>], p: Pos) -> Option<&Screen<T>> {
    screens.iter().find(|s| s.bounds.contains(&p))
}

pub(super) fn best<T>(screens: &[Screen<T>], rect: Rect) -> Option<&Screen<T>> {
    let area = |s: &Screen<T>| {
        let size = s.bounds.intersect(&rect).size;
        f32::from(size.width) * f32::from(size.height)
    };
    screens
        .iter()
        .filter(|s| s.bounds.intersects(&rect))
        .max_by(|a, b| area(a).total_cmp(&area(b)))
}
