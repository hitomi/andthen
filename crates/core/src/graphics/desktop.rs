//! Coordinate contract for frozen captures. An output tile has one integer
//! source crop, reused for drawing, mask projection and pin invalidation.
//! Never sample from outside that crop when scaling an adjacent display.
use super::{Point, Rect, center};

const EPSILON: f64 = 1e-8;

fn round(v: f64) -> f64 {
    // Translating the primary display can perturb half-pixel ties.
    let lo = v.floor();
    if (v - lo - 0.5).abs() <= EPSILON {
        lo + 1.
    } else {
        v.round()
    }
}

fn translated(r: Rect, dx: f64, dy: f64) -> Rect {
    Rect::new(r.x + dx, r.y + dy, r.width, r.height)
}

fn union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    Rect::new(x, y, a.right().max(b.right()) - x, a.top().max(b.top()) - y)
}

fn integral(r: Rect) -> Rect {
    let x = r.x.floor();
    let y = r.y.floor();
    Rect::new(x, y, r.right().ceil() - x, r.top().ceil() - y)
}

#[derive(Clone, Copy, PartialEq)]
#[repr(C)]
pub struct Screen {
    pub frame: Rect,
    pub scale: f64,
    pub rotation: f64,
    pub identity: usize,
    pub id: u32,
}

#[repr(C)]
pub struct Piece {
    pub screen: Screen,
    pub local: Rect,
}

pub fn andthen_capture_piece(frame: Rect, selection: Rect) -> Rect {
    selection
        .intersection(frame)
        .map(|r| translated(r, -frame.x, -frame.y))
        .unwrap_or_default()
}

fn equivalent(a: Rect, b: Rect) -> bool {
    (a.x - b.x).abs() <= EPSILON
        && (a.y - b.y).abs() <= EPSILON
        && (a.right() - b.right()).abs() <= EPSILON
        && (a.top() - b.top()).abs() <= EPSILON
}

pub fn restore(saved: &[Piece], screens: &[Screen], original: Option<Rect>) -> Option<Rect> {
    let mut offset = None;
    let mut bounds = None;
    for (i, piece) in saved.iter().enumerate() {
        let old = piece.screen;
        if old.identity == 0 || saved[..i].iter().any(|p| p.screen.identity == old.identity) {
            return None;
        }
        let mut matches = screens.iter().filter(|s| s.identity == old.identity);
        let now = matches.next()?;
        if matches.next().is_some()
            || old.rotation != now.rotation
            || old.scale != now.scale
            || old.frame.width != now.frame.width
            || old.frame.height != now.frame.height
        {
            return None;
        }
        let delta = Point::new(now.frame.x - old.frame.x, now.frame.y - old.frame.y);
        if offset.is_some_and(|prior| prior != delta) {
            return None;
        }
        offset = Some(delta);
        let part = translated(piece.local, now.frame.x, now.frame.y);
        bounds = Some(bounds.map_or(part, |prev| union(prev, part)));
    }
    let mut bounds = bounds?;
    if let Some(r) = original {
        let shift = offset?;
        let adjusted = translated(r, shift.x, shift.y);
        if !super::expanded(adjusted, EPSILON).encloses(bounds) {
            return None;
        }
        bounds = adjusted;
    }
    // Preserve empty margins but never silently capture a newly attached
    // display that now occupies a previously transparent area.
    let mut hits = 0;
    for s in screens {
        let local = andthen_capture_piece(s.frame, bounds);
        if local.width == 0. {
            continue;
        }
        if !saved
            .iter()
            .any(|p| p.screen.identity == s.identity && equivalent(p.local, local))
        {
            return None;
        }
        hits += 1;
    }
    (hits == saved.len()).then_some(bounds)
}

/// Top-left pixel convention also used by ScreenCaptureKit for video.
pub fn andthen_capture_align(frame: Rect, scale: f64, r: Rect) -> Rect {
    if r.width <= 0. || r.height <= 0. || scale <= 0. {
        return r;
    }
    let w = round(r.width * scale).max(1.);
    let h = round(r.height * scale).max(1.);
    let left = round((center(r).x - frame.x) * scale - w / 2.);
    let top = round((frame.top() - center(r).y) * scale - h / 2.);
    Rect::new(
        frame.x + left / scale,
        frame.top() - (top + h) / scale,
        w / scale,
        h / scale,
    )
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Raster {
    pub frame: Rect,
    pub scale: f64, // display backing scale; independent of captured dimensions
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
pub struct Window {
    pub frame: Rect,
    pub pin: bool,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Tile {
    pub source: Rect,      // top-down, native crop
    pub native: Rect,      // bottom-up, same crop
    pub target: Rect,      // bottom-up output pixels
    pub destination: Rect, // matched display points
    pub index: usize,
}

#[repr(C)]
pub struct Plan {
    pub size: Point,
    pub scale: f64,
    pub count: usize,
}

impl Raster {
    fn sx(self) -> f64 {
        self.width / self.frame.width
    }
    fn sy(self) -> f64 {
        self.height / self.frame.height
    }

    fn source(self, r: Rect, out: Rect, scale: f64) -> Rect {
        let sx = self.sx();
        let sy = self.sy();
        // Keep sample counts on axes at native resolution. Center the
        // integer extent so rounding both ends cannot add an outside pixel.
        let width = if sx == scale {
            out.width
        } else {
            round(r.width * sx)
        }
        .max(1.)
        .min(self.width);
        let height = if sy == scale {
            out.height
        } else {
            round(r.height * sy)
        }
        .max(1.)
        .min(self.height);
        let x = round((center(r).x - self.frame.x) * sx - width / 2.);
        let y = round((self.frame.top() - center(r).y) * sy - height / 2.);
        Rect::new(
            x.max(0.).min(self.width - width),
            y.max(0.).min(self.height - height),
            width,
            height,
        )
    }

    fn tile(self, index: usize, source: Rect, target: Rect) -> Tile {
        let native = Rect::new(
            source.x,
            self.height - source.top(),
            source.width,
            source.height,
        );
        let sx = 1. / self.sx();
        let sy = 1. / self.sy();
        let scale = self.scale;
        let rounded = |x: f64, min: f64| {
            if scale > 0. {
                (x * scale).round().max(min) / scale
            } else {
                x
            }
        };
        let destination = Rect::new(
            self.frame.x + rounded(native.x * sx, 0.),
            self.frame.y + rounded(native.y * sy, 0.),
            rounded(native.width * sx, 1.),
            rounded(native.height * sy, 1.),
        );
        Tile {
            index,
            source,
            native,
            target,
            destination,
        }
    }
}

pub fn andthen_capture_pixel(r: Raster, p: Point) -> Point {
    if !r.frame.contains(p) {
        return Point::new(-1., -1.);
    }
    let x = ((p.x - r.frame.x) * r.sx()).floor().min(r.width - 1.);
    let y = ((p.y - r.frame.y) * r.sy()).floor().min(r.height - 1.);
    Point::new(x, r.height - 1. - y)
}

pub fn andthen_capture_coverage(r: Raster, pin: Rect) -> Rect {
    integral(Rect::new(
        (pin.x - r.frame.x) * r.sx(),
        (pin.y - r.frame.y) * r.sy(),
        pin.width * r.sx(),
        pin.height * r.sy(),
    ))
}

fn native(rasters: &[Raster], r: Rect) -> Option<(usize, Raster)> {
    let mut parts = rasters
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, s)| s.frame.intersection(r).is_some());
    let (index, only) = parts.next()?;
    (parts.next().is_none() && only.frame.encloses(r)).then_some((index, only))
}

fn scale(rasters: &[Raster], rect: Rect) -> f64 {
    rasters
        .iter()
        .filter(|s| s.frame.intersection(rect).is_some())
        .map(|s| s.sx())
        .reduce(f64::max)
        .unwrap_or(1.)
}

struct Crop {
    rect: Rect,
    size: Point,
    scale: f64,
    exact: Option<(usize, Rect)>,
}

impl Crop {
    fn new(rasters: &[Raster], rect: Rect) -> Self {
        if let Some((index, screen)) = native(rasters, rect) {
            let source = screen.source(rect, Rect::default(), 0.);
            return Self {
                rect,
                size: Point::new(source.width, source.height),
                scale: screen.sx(),
                exact: Some((index, source)),
            };
        }
        let scale = scale(rasters, rect);
        let size = Point::new(round(rect.width * scale), round(rect.height * scale));
        Self {
            rect,
            size,
            scale,
            exact: None,
        }
    }

    fn tile(&self, i: usize, s: Raster) -> Option<Tile> {
        if let Some((index, source)) = self.exact {
            return (index == i).then(|| s.tile(i, source, source.at(Point::default())));
        }
        let r = self.rect;
        let scale = self.scale;
        let part = s.frame.intersection(r)?;
        // Snap shared edges in output space, never individual widths.
        let x = round((part.x - r.x) * scale);
        let y = round((part.y - r.y) * scale);
        let right = if s.frame.right() >= r.right() {
            self.size.x
        } else {
            round((part.right() - r.x) * scale)
        };
        let top = if s.frame.top() >= r.top() {
            self.size.y
        } else {
            round((part.top() - r.y) * scale)
        };
        if right <= x || top <= y {
            return None;
        }
        let target = Rect::new(x, y, right - x, top - y);
        Some(s.tile(i, s.source(part, target, scale), target))
    }
}

pub fn plan(rasters: &[Raster], rect: Rect, mut output: Option<&mut [Tile]>) -> Plan {
    let crop = Crop::new(rasters, rect);
    let mut count = 0;
    for (index, screen) in rasters.iter().copied().enumerate() {
        if let Some(tile) = crop.tile(index, screen) {
            if let Some(slot) = output.as_mut().and_then(|o| o.get_mut(count)) {
                *slot = tile;
            }
            count += 1;
        }
    }
    Plan {
        size: crop.size,
        scale: crop.scale,
        count,
    }
}

/// Invert the *same* independently rounded crop edges used for painting.
/// A drag that has left all tiles still uses the full selection as fallback.
pub fn canvas_at(rasters: &[Raster], selection: Rect, image: Point, point: Point) -> (Rect, f64) {
    let crop = Crop::new(rasters, selection);
    let frame = rasters
        .iter()
        .copied()
        .enumerate()
        .find_map(|(i, screen)| {
            if !screen.frame.contains(point) {
                return None;
            }
            let tile = crop.tile(i, screen)?;
            Some(andthen_capture_canvas(tile.destination, tile.target, image))
        })
        .unwrap_or(selection);
    (frame, crop.scale)
}

pub fn andthen_capture_canvas(destination: Rect, pixels: Rect, size: Point) -> Rect {
    let sx = destination.width / pixels.width;
    let sy = destination.height / pixels.height;
    Rect::new(
        destination.x - pixels.x * sx,
        destination.y - pixels.y * sy,
        size.x * sx,
        size.y * sy,
    )
}

pub fn offset(rasters: &[Raster], old: Rect, new: Rect, scale: f64) -> Point {
    if let Some((_, display)) = native(rasters, union(old, new)) {
        let before = display.source(old, Rect::default(), 0.);
        let after = display.source(new, Rect::default(), 0.);
        return Point::new(before.x - after.x, after.top() - before.top());
    }
    Point::new((old.x - new.x) * scale, (old.y - new.y) * scale)
}

/// Move a crop in actual output pixels, using the same sample density as
/// composition. A native crop stays on its display and keeps its dimensions.
pub fn nudge(rasters: &[Raster], selection: Rect, step: Point) -> Option<Rect> {
    let crop = Crop::new(rasters, selection);
    if let Some((index, source)) = crop.exact {
        let screen = rasters[index];
        // The native source has a top-left origin while desktop Y points up.
        let target = translated(source, step.x, -step.y);
        if !Rect::new(0., 0., screen.width, screen.height).encloses(target) {
            return None;
        }
        let mut next = translated(selection, step.x / screen.sx(), step.y / screen.sy());
        // Fractional edges can reach the last sample just before the frame
        // edge. Clamp the origin only, never resize the selection.
        next.x = next
            .x
            .min(screen.frame.right() - next.width)
            .max(screen.frame.x);
        next.y = next
            .y
            .min(screen.frame.top() - next.height)
            .max(screen.frame.y);
        return (screen.source(next, Rect::default(), 0.) == target).then_some(next);
    }
    let bounds = rasters.iter().map(|s| s.frame).reduce(union)?;
    let next = translated(selection, step.x / crop.scale, step.y / crop.scale);
    // A partly off-screen window can move back onto the desktop.
    if (step.x < 0. && next.x < bounds.x)
        || (step.y < 0. && next.y < bounds.y)
        || (step.x > 0. && next.right() > bounds.right())
        || (step.y > 0. && next.top() > bounds.top())
    {
        return None;
    }
    (plan(rasters, next, None).count > 0).then_some(next)
}

#[repr(C)]
pub struct Mask {
    pub start: Point,
    pub end: Point,
}

fn project(area: Rect, src: Rect, dst: Rect) -> Option<Rect> {
    let p = area.intersection(src)?;
    let x = ((p.x - src.x) * dst.width / src.width).floor();
    let y = ((p.y - src.y) * dst.height / src.height).floor();
    let right = ((p.right() - src.x) * dst.width / src.width).ceil();
    let top = ((p.top() - src.y) * dst.height / src.height).ceil();
    Some(Rect::new(dst.x + x, dst.y + y, right - x, top - y))
}

pub fn project_mask(displays: &[Raster], before: Rect, after: Rect, mask: Mask) -> Mask {
    let prior = Crop::new(displays, before);
    let next = Crop::new(displays, after);
    let shift = offset(displays, before, after, next.scale);
    let ratio = next.scale / prior.scale;
    let Mask { start: a, end: b } = mask;
    let area = Rect::new(
        a.x.min(b.x),
        a.y.min(b.y),
        (a.x - b.x).abs(),
        (a.y - b.y).abs(),
    );
    let mut bounds = Rect::new(
        area.x * ratio + shift.x,
        area.y * ratio + shift.y,
        area.width * ratio,
        area.height * ratio,
    );
    // Project outwards both ways. Keep all originally touched native pixels
    // hidden even if the crop grows into a higher-density adjacent display.
    for (i, s) in displays.iter().copied().enumerate() {
        let Some(old) = prior.tile(i, s) else {
            continue;
        };
        let Some(new) = next.tile(i, s) else { continue };
        if let Some(required) = project(integral(area), old.target, old.native)
            .and_then(|p| project(p, new.native, new.target))
            && !integral(bounds).encloses(required)
        {
            bounds = union(bounds, required);
        }
    }
    let (left, right) = if a.x <= b.x {
        (bounds.x, bounds.right())
    } else {
        (bounds.right(), bounds.x)
    };
    let (bottom, top) = if a.y <= b.y {
        (bounds.y, bounds.top())
    } else {
        (bounds.top(), bounds.y)
    };
    Mask {
        start: Point::new(left, bottom),
        end: Point::new(right, top),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nudge_uses_native_pixels_on_a_negative_origin_portrait_and_stops_at_edges() {
        let frame = Rect::new(-300., -40., 300., 400.);
        let screen = Raster {
            frame,
            scale: 1.,
            width: 600.,
            height: 1200.,
        };
        let rasters = [screen];
        let area = Rect::new(-300., -40., 50., 100.);
        let right = nudge(&rasters, area, Point::new(1., 0.)).unwrap();
        let up = nudge(&rasters, right, Point::new(0., 1.)).unwrap();
        assert_eq!(right.x, -299.5);
        assert!((up.y - area.y - 1. / 3.).abs() <= EPSILON);
        assert_eq!(offset(&rasters, area, up, 1.), Point::new(-1., -1.));
        assert_eq!(
            plan(&rasters, area, None).size,
            plan(&rasters, up, None).size
        );
        assert!(nudge(&rasters, area, Point::new(-1., 0.)).is_none());
        assert!(nudge(&rasters, area, Point::new(0., -1.)).is_none());
        assert!(nudge(&rasters, frame, Point::new(0., 1.)).is_none());
    }

    #[test]
    fn nudge_across_mixed_density_screens_uses_the_composited_pixel_grid() {
        let rasters = [
            Raster {
                frame: Rect::new(-400., 0., 400., 400.),
                scale: 1.,
                width: 400.,
                height: 400.,
            },
            Raster {
                frame: Rect::new(0., 0., 400., 400.),
                scale: 2.,
                width: 800.,
                height: 800.,
            },
        ];
        let area = Rect::new(-50., 80., 100., 50.);
        let next = nudge(&rasters, area, Point::new(1., 0.)).unwrap();
        assert_eq!(next, Rect::new(-49.5, 80., 100., 50.));
        assert_eq!(plan(&rasters, next, None).size, Point::new(200., 100.));
        assert_eq!(nudge(&rasters, next, Point::new(-1., 0.)), Some(area));
    }
}
