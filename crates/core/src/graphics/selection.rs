//! Capture and recording selection geometry. A preview is a projection, not
//! an additional coordinate system in which to quantize captured pixels.
use super::{Point, Rect, center, expanded};

const LEFT: u8 = 1;
const RIGHT: u8 = 2;
const TOP: u8 = 4;
const BOTTOM: u8 = 8;
pub const MOVE: u8 = 16;
pub const DRAW: u8 = 32;
const HANDLES: [u8; 8] = [
    LEFT | TOP,
    RIGHT | TOP,
    LEFT | BOTTOM,
    RIGHT | BOTTOM,
    LEFT,
    RIGHT,
    BOTTOM,
    TOP,
];

fn between(a: Point, b: Point) -> Rect {
    Rect::new(
        a.x.min(b.x),
        a.y.min(b.y),
        (a.x - b.x).abs(),
        (a.y - b.y).abs(),
    )
}

pub fn andthen_resize_selection(r: Rect, edges: u8, p: Point) -> Rect {
    let x = if edges & LEFT != 0 { p.x } else { r.x };
    let y = if edges & BOTTOM != 0 { p.y } else { r.y };
    let right = if edges & RIGHT != 0 { p.x } else { r.right() };
    let top = if edges & TOP != 0 { p.y } else { r.top() };
    between(Point::new(x, y), Point::new(right, top))
}

fn handle(r: Rect, edges: u8) -> Point {
    let mut p = center(r);
    if edges & LEFT != 0 {
        p.x = r.x
    }
    if edges & RIGHT != 0 {
        p.x = r.right()
    }
    if edges & TOP != 0 {
        p.y = r.top()
    }
    if edges & BOTTOM != 0 {
        p.y = r.y
    }
    p
}

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct CropDrag {
    original: Rect,
    start: Point,
    anchor: Point,
    pub mode: u8,
}

fn pixel(full: Rect, frame: Rect, point: Point) -> Point {
    Point::new(
        ((point.x - frame.x) * full.width / frame.width)
            .round()
            .max(0.)
            .min(full.width),
        ((point.y - frame.y) * full.height / frame.height)
            .round()
            .max(0.)
            .min(full.height),
    )
}

pub fn andthen_crop_box(full: Rect, selection: Rect, frame: Rect) -> Rect {
    let sx = frame.width / full.width;
    let sy = frame.height / full.height;
    Rect::new(
        frame.x + selection.x * sx,
        frame.y + selection.y * sy,
        selection.width * sx,
        selection.height * sy,
    )
}

pub fn andthen_crop_begin(full: Rect, selection: Rect, frame: Rect, point: Point) -> CropDrag {
    let r = andthen_crop_box(full, selection, frame);
    let radius = if r.contains(point) {
        (r.width.min(r.height) / 4.).min(8.)
    } else {
        8.
    };
    let nearest = HANDLES
        .into_iter()
        .map(|e| (e, handle(r, e).distance(point)))
        .filter(|(_, distance)| *distance <= radius)
        .min_by(|a, b| a.1.total_cmp(&b.1));
    let mode = if let Some((edges, _)) = nearest {
        edges
    } else if selection != full && r.contains(point) {
        MOVE
    } else if frame.contains(point) {
        DRAW
    } else {
        0
    };
    CropDrag {
        original: selection,
        start: pixel(full, frame, point),
        anchor: handle(selection, mode),
        mode,
    }
}

pub fn andthen_crop_update(drag: CropDrag, full: Rect, frame: Rect, point: Point) -> Rect {
    let p = pixel(full, frame, point);
    let (dx, dy) = (p.x - drag.start.x, p.y - drag.start.y);
    let r = drag.original;
    match drag.mode {
        0 => r,
        DRAW => {
            let next = between(drag.start, p);
            if next.width > 0. && next.height > 0. {
                next
            } else {
                r
            }
        }
        MOVE => r.at(Point::new(
            r.x + dx.max(-r.x).min(full.width - r.right()),
            r.y + dy.max(-r.y).min(full.height - r.top()),
        )),
        edges => {
            let anchor = Point::new((drag.anchor.x + dx).round(), (drag.anchor.y + dy).round());
            andthen_resize_selection(r, edges, anchor)
                .intersection(full)
                .unwrap_or(r)
        }
    }
}

pub fn andthen_capture_loupe(p: Point, screen: Rect, controls: Rect, size: Point) -> Rect {
    if !screen.contains(p) {
        return Rect::default();
    }
    let margin = 20.;
    let room = ((screen.width / 2. - margin) / size.x).max((screen.height / 2. - margin) / size.y);
    let scale = room
        .min(1.)
        .min(screen.width / size.x)
        .min(screen.height / size.y);
    let w = (size.x * scale).floor();
    let h = (size.y * scale).floor();
    if w < 1. || h < 1. {
        return Rect::default();
    }
    // Keep one side for the whole strip. Minimizing overlap per button
    // would flip the lens when the cursor crosses the middle of the bar.
    if controls.width > 0. && expanded(controls, 10.).contains(p) {
        let above = controls.top() + margin;
        // Below the strip, leave room for its tooltip as well.
        let below = controls.y - h - 2. * margin;
        for y in [above, below] {
            if y >= screen.y && y + h <= screen.top() {
                return Rect::new(p.x - w / 2., y, w, h).fit(screen);
            }
        }
    }
    [
        (p.x + margin, p.y - 75. * scale),
        (p.x - margin - w, p.y - 75. * scale),
        (p.x - w / 2., p.y + margin),
        (p.x - w / 2., p.y - margin - h),
    ]
    .into_iter()
    .map(|(x, y)| Rect::new(x, y, w, h).fit(screen))
    .filter(|r| !expanded(*r, 10.).contains(p))
    .min_by(|a, b| overlap(*a, controls).total_cmp(&overlap(*b, controls)))
    .unwrap_or_default()
}

fn overlap(a: Rect, b: Rect) -> f64 {
    a.intersection(b).map_or(0., |r| r.width * r.height)
}

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Preview {
    frame: Rect,
    pub screen_length: f64,
    pub preview_length: f64,
}

impl Preview {
    fn x(self, x: f64) -> f64 {
        self.project(x - self.frame.x)
    }
    fn y(self, y: f64) -> f64 {
        self.project(self.frame.top() - y)
    }
    fn project(self, v: f64) -> f64 {
        if self.screen_length > 0. {
            v * self.preview_length / self.screen_length
        } else {
            0.
        }
    }
}

pub fn andthen_preview_map(frame: Rect, available: Point) -> Preview {
    let width = available.x * frame.height <= available.y * frame.width;
    Preview {
        frame,
        screen_length: if width { frame.width } else { frame.height },
        preview_length: 0f64.max(if width { available.x } else { available.y }),
    }
}

pub fn andthen_preview_box(map: Preview, r: Rect) -> Rect {
    let left = map.x(r.x);
    let top = map.y(r.top());
    Rect::new(left, top, map.x(r.right()) - left, map.y(r.y) - top)
}

pub fn andthen_preview_hit(map: Preview, r: Rect, p: Point) -> bool {
    // Compare projected *edges* to avoid a rounding gap between neighbours.
    p.x >= map.x(r.x) && p.x < map.x(r.right()) && p.y >= map.y(r.top()) && p.y < map.y(r.y)
}

pub fn andthen_preview_region(map: Preview, a: Point, b: Point) -> Rect {
    if map.screen_length <= 0. || map.preview_length <= 0. {
        return Rect::default();
    }
    let unproject = |v: f64| v * map.screen_length / map.preview_length;
    let edge = |v: f64| {
        if (v - v.round()).abs() < 1e-8 {
            v.round()
        } else {
            v
        }
    };
    let left = edge(map.frame.x + unproject(a.x.min(b.x))).floor();
    let right = edge(map.frame.x + unproject(a.x.max(b.x))).ceil();
    let bottom = edge(map.frame.top() - unproject(a.y.max(b.y))).floor();
    let top = edge(map.frame.top() - unproject(a.y.min(b.y))).ceil();
    Rect::new(left, bottom, right - left, top - bottom)
}

pub fn initial_display(p: Point, screens: &[Rect]) -> usize {
    screens
        .iter()
        .position(|s| s.contains(p))
        .or_else(|| {
            screens
                .iter()
                .position(|s| p.x >= s.x && p.x <= s.right() && p.y >= s.y && p.y <= s.top())
        })
        .unwrap_or(0)
}

/// Eligible backgrounds can be obscured by multiple windows. Traverse once
/// front to back, subtracting all opaque rectangles even if not recordable.
pub fn visible_windows(display: Rect, windows: &[Rect]) -> Vec<usize> {
    let mut free = vec![display];
    let mut next = Vec::new();
    let mut choices = Vec::new();
    for (index, &window) in windows.iter().enumerate() {
        if free.is_empty() {
            break;
        }
        if !free.iter().any(|r| r.intersection(window).is_some()) {
            continue;
        }
        if display.encloses(window) && window.width >= 16. && window.height >= 16. {
            choices.push(index);
        }
        for r in free.drain(..) {
            let Some(o) = r.intersection(window) else {
                next.push(r);
                continue;
            };
            next.extend(
                [
                    Rect::new(r.x, r.y, r.width, o.y - r.y),
                    Rect::new(r.x, o.top(), r.width, r.top() - o.top()),
                    Rect::new(r.x, o.y, o.x - r.x, o.height),
                    Rect::new(o.right(), o.y, r.right() - o.right(), o.height),
                ]
                .into_iter()
                .filter(|p| p.width > 0. && p.height > 0.),
            );
        }
        std::mem::swap(&mut next, &mut free);
    }
    choices
}

/// The original target is locked at pointer down. Starting a drag permanently
/// drops it, including if the pointer later returns to its original pixel.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct CaptureDrag {
    start: Point,
    original: Rect,
    pub mode: u8,
    pub live: bool,
    pub locked: bool,
}

#[derive(Default)]
#[repr(C)]
pub struct CaptureChange {
    pub drag: CaptureDrag,
    pub box_rect: Rect,
    pub preview: bool,
}

pub fn andthen_capture_begin(
    r: Rect,
    p: Point,
    editing: bool,
    drawing: bool,
    live: bool,
) -> CaptureDrag {
    let inside = r.contains(p);
    let radius = if inside {
        (r.width.min(r.height) / 4.).min(if drawing { 3.5 } else { 7. })
    } else {
        7.
    };
    let edge = if editing || r.width <= 0. || r.height <= 0. {
        None
    } else {
        HANDLES
            .into_iter()
            .map(|e| (e, handle(r, e).distance(p)))
            .filter(|(_, d)| *d <= radius)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|x| x.0)
    };
    let mode = edge.unwrap_or(if inside {
        MOVE
    } else if editing {
        0
    } else {
        DRAW
    });
    CaptureDrag {
        start: p,
        original: r,
        mode,
        live: mode == DRAW && live,
        locked: mode == DRAW,
    }
}

pub fn andthen_capture_drag(mut drag: CaptureDrag, p: Point) -> CaptureChange {
    let (start, r) = (drag.start, drag.original);
    let area = match drag.mode {
        0 => None,
        DRAW => {
            let box_rect = between(start, p);
            // A 2×2 crop can be smaller than the window-click tolerance.
            if !selectable(box_rect) && start.distance(p) < 3. {
                None
            } else {
                drag.live = false;
                drag.locked = false;
                Some(box_rect)
            }
        }
        MOVE => {
            let moved = Rect::new(
                r.x + (p.x - start.x),
                r.y + (p.y - start.y),
                r.width,
                r.height,
            );
            (moved != r).then_some(moved)
        }
        edges => {
            // A press can land anywhere in the handle's hit radius. Preserve
            // that offset instead of snapping the edge to the first move.
            let anchor = handle(r, edges);
            let end = Point::new(anchor.x + (p.x - start.x), anchor.y + (p.y - start.y));
            let resized = andthen_resize_selection(r, edges, end);
            (p != start && resized != r).then_some(resized)
        }
    };
    CaptureChange {
        drag,
        box_rect: area.unwrap_or_default(),
        preview: area.is_some(),
    }
}
fn selectable(r: Rect) -> bool {
    r.width >= 2. && r.height >= 2.
}

#[repr(u8)]
#[derive(Debug, PartialEq)]
pub enum Release {
    Ignore,
    Region,
    Snap,
    Live,
}

/// The platform keeps the window handle from mouse-down. Never retarget
/// a release to another window, even when the original one has closed.
pub fn andthen_capture_release(drag: CaptureDrag, preview: Rect, snap: Rect) -> Release {
    if drag.locked && drag.live {
        return Release::Live;
    }
    if drag.locked && selectable(snap) {
        return Release::Snap;
    }
    if selectable(preview) {
        Release::Region
    } else {
        Release::Ignore
    }
}

pub fn andthen_capture_toolbar(size: Point, bounds: Rect, selection: Rect) -> Rect {
    let width = size.x.min(bounds.width);
    let height = size.y.min(bounds.height);
    let mut x = center(bounds).x - width / 2.;
    let mut y = bounds.top() - height - 18.;
    if let Some(area) = bounds.intersection(selection) {
        let gap = 7.;
        x = center(area).x - width / 2.;
        if area.y - gap - height >= bounds.y {
            y = area.y - gap - height
        } else if area.top() + gap + height <= bounds.top() {
            y = area.top() + gap
        } else if area.right() + gap + width <= bounds.right() {
            x = area.right() + gap;
            y = center(area).y - height / 2.
        } else if area.x - gap - width >= bounds.x {
            x = area.x - gap - width;
            y = center(area).y - height / 2.
        } else if area.y - bounds.y >= bounds.top() - area.top() {
            y = bounds.y + gap
        } else {
            y = bounds.top() - height - gap
        }
    }
    Rect::new(
        x.min(bounds.right() - width).max(bounds.x),
        y.min(bounds.top() - height).max(bounds.y),
        width,
        height,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loupe_tracks_across_the_strip_without_flipping_at_button_edges() {
        let screen = Rect::new(-1080., -320., 1080., 1920.);
        let size = Point::new(190., 175.);
        for y in [screen.y + 8., 310., screen.top() - 62.] {
            let bar = Rect::new(-940., y, 800., 44.);
            let mut previous = None;
            for x in -941..=-139 {
                let point = Point::new(f64::from(x), y + 22.);
                let lens = andthen_capture_loupe(point, screen, bar, size);
                assert!(screen.encloses(lens) && lens.width == size.x);
                assert!(lens.intersection(bar).is_none() && !lens.contains(point));
                if let Some(prior) = previous {
                    assert!(lens.origin().distance(prior) <= 1.);
                }
                previous = Some(lens.origin());
            }
        }
    }

    #[test]
    fn once_a_drag_starts_returning_to_origin_does_not_capture_the_window() {
        let start = Point::new(1., 1.);
        let window = Rect::new(-60., -30., 120., 60.);
        let drag = andthen_capture_begin(Rect::default(), start, false, false, true);
        assert_eq!(
            andthen_capture_release(drag, Rect::default(), window),
            Release::Live
        );
        let next = andthen_capture_drag(drag, Point::new(3., 3.));
        assert_eq!(
            andthen_capture_release(next.drag, next.box_rect, window),
            Release::Region
        );
        let back = andthen_capture_drag(next.drag, start);
        assert_eq!(
            andthen_capture_release(back.drag, back.box_rect, window),
            Release::Ignore
        );
    }
}
