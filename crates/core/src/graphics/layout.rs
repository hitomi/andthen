//! Reference window placement in global points. A transient layout never
//! mutates the persisted anchor, even when the preferred screen is offline.
use super::{Point, Rect, center, expanded};

fn overlap(a: Rect, b: Rect) -> f64 {
    a.intersection(b).map_or(0., |r| r.width * r.height)
}

pub fn best_display(frame: Rect, screens: &[Rect]) -> Option<usize> {
    let p = center(frame);
    let distance = |r: Rect| {
        (r.x - p.x)
            .max(p.x - r.right())
            .max(0.)
            .hypot((r.y - p.y).max(p.y - r.top()).max(0.))
    };
    (0..screens.len()).min_by(|&i, &j| {
        let a = screens[i];
        let b = screens[j];
        overlap(frame, b)
            .total_cmp(&overlap(frame, a))
            .then_with(|| b.contains(p).cmp(&a.contains(p)))
            .then_with(|| distance(a).total_cmp(&distance(b)))
    })
}

pub fn andthen_pin_toolbar(area: Rect, size: Point, anchor: Rect, diameter: f64) -> Rect {
    let w = size.x.min(area.width);
    let h = size.y.min(area.height);
    let top = anchor.top().max(area.y + diameter);
    let bottom = anchor.y.min(area.top() - diameter);
    let mut r = Rect::new(center(anchor).x - w / 2., top + 4., w, h);
    if r.top() > area.top() {
        r.y = bottom - 4. - h;
    }
    if r.y < area.y {
        r.y = anchor.top() - h - 6.;
    }
    r.fit(area)
}

pub fn andthen_pin_close(
    area: Rect,
    size: Point,
    anchor: Rect,
    toolbar: Rect,
    sampling: bool,
) -> Rect {
    let (w, h) = (size.x, size.y);
    let obstacle = expanded(toolbar, 4.);
    let mut corner = Rect::new(anchor.x - w / 2., anchor.top() - h / 2., w, h);
    if toolbar.y >= anchor.top() && corner.intersection(obstacle).is_some() {
        corner.y = obstacle.y - h;
    }
    let fitted = corner.fit(area);
    let clear = fitted.intersection(obstacle).is_none();
    if !sampling
        && clear
        && anchor.width >= 60.
        && anchor.height >= 60.
        && fitted.right() <= anchor.x + 16.
        && fitted.y >= anchor.top() - h
    {
        return fitted;
    }
    for (x, y) in [
        (anchor.x - w - 4., anchor.top() - h),
        (anchor.x, anchor.top() + 4.),
        (anchor.right() + 4., anchor.top() - h),
        (anchor.x, anchor.y - h - 4.),
    ] {
        let r = Rect::new(x, y, w, h).fit(area);
        if r.intersection(anchor).is_none() && r.intersection(obstacle).is_none() {
            return r;
        }
    }
    if sampling {
        return Rect::default();
    }
    if clear {
        return fitted;
    }
    let below = Rect::new(corner.x, obstacle.y - h, w, h).fit(area);
    if below.intersection(obstacle).is_none() {
        below
    } else {
        Rect::default()
    }
}

fn adjacent(area: Rect, w: f64, h: f64, anchor: Rect) -> [Rect; 4] {
    [
        (anchor.right() + 12., anchor.top() - h),
        (anchor.x - w - 12., anchor.top() - h),
        (center(anchor).x - w / 2., anchor.top() + 12.),
        (center(anchor).x - w / 2., anchor.y - h - 12.),
    ]
    .map(|(x, y)| Rect::new(x, y, w, h).fit(area))
}

pub fn andthen_pin_inspector(area: Rect, size: Point, anchor: Rect) -> Rect {
    adjacent(area, size.x, size.y, anchor)
        .into_iter()
        .min_by(|a, b| overlap(*a, anchor).total_cmp(&overlap(*b, anchor)))
        .unwrap_or(area)
}

/// Prefer opening below and to the right. Flip each axis independently
/// before clamping, including when neither side has enough space.
pub fn pin_context_menu(area: Rect, size: Point, click: Point) -> Rect {
    let width = size.x.min(area.width);
    let height = size.y.min(area.height);
    let x = if click.x + width <= area.right() {
        click.x
    } else {
        click.x - width
    };
    let y = if click.y - height >= area.y {
        click.y - height
    } else {
        click.y
    };
    Rect::new(x, y, width, height).fit(area)
}

pub fn pin_loupe(area: Rect, p: Point, obstacles: &[Rect]) -> Rect {
    let penalty = |r: Rect| {
        obstacles.iter().map(|c| overlap(r, *c)).sum::<f64>()
            + if expanded(r, 10.).contains(p) {
                1_000_000.
            } else {
                0.
            }
    };
    [
        (p.x + 24., p.y - 54.),
        (p.x - 188., p.y - 54.),
        (p.x - 82., p.y + 24.),
        (p.x - 82., p.y - 220.),
    ]
    .into_iter()
    .map(|(x, y)| Rect::new(x, y, 164., 196.).fit(area))
    .min_by(|a, b| penalty(*a).total_cmp(&penalty(*b)))
    .unwrap_or(area)
}

pub fn comparison(area: Rect, source: Rect, occupied: &[Rect]) -> Rect {
    let fitted = source.fit(area);
    let (w, h) = (fitted.width, fitted.height);
    let windows: Vec<_> = std::iter::once(source)
        .chain(
            occupied
                .iter()
                .copied()
                .filter(|r| r.intersection(area).is_some()),
        )
        .collect();
    for &anchor in &windows {
        for r in adjacent(area, w, h, anchor) {
            if windows.iter().all(|o| r.intersection(*o).is_none()) {
                return r;
            }
        }
    }
    // Sweep each possible left edge down the display, allowing no gap as a last resort.
    let mut sorted = windows.clone();
    sorted.sort_by(|a, b| b.top().total_cmp(&a.top()));
    for gap in [12., 0.] {
        let obstacles: Vec<_> = sorted.iter().map(|&r| expanded(r, gap)).collect();
        for x in std::iter::once(area.x).chain(obstacles.iter().map(|r| r.right())) {
            if x + w > area.right() {
                continue;
            }
            let mut slot = Rect::new(x, area.top() - h, w, h);
            for &obstacle in &obstacles {
                if slot.intersection(obstacle).is_some() {
                    slot.y = obstacle.y - h;
                    if slot.y < area.y {
                        break;
                    }
                }
            }
            if area.encloses(slot) {
                return slot;
            }
        }
    }
    // Stagger crowded copies while preserving a grab edge on every window.
    let dx = if center(source).x < center(area).x {
        22.
    } else {
        -22.
    };
    let dy = if center(source).y < center(area).y {
        22.
    } else {
        -22.
    };
    let scale = if (area.width - w).max(area.height - h) < 22. {
        (1. - 44. / w.min(h).max(1.)).max(0.85)
    } else {
        1.
    };
    let inset_x = w * (1. - scale) / 2.;
    let inset_y = h * (1. - scale) / 2.;
    let base = Rect::new(
        fitted.x + inset_x,
        fitted.y + inset_y,
        w - 2. * inset_x,
        h - 2. * inset_y,
    );
    let mut best = base;
    let mut fewest = usize::MAX;
    for anchor in std::iter::once(base).chain(windows.iter().copied()) {
        for (x, y) in [(0., 0.), (dx, dy), (-dx, dy), (dx, -dy), (-dx, -dy)] {
            let r = base.at(Point::new(anchor.x + x, anchor.y + y)).fit(area);
            let covered = windows
                .iter()
                .filter(|&&o| expanded(r, 1.).encloses(o))
                .count();
            if covered == 0 {
                return r;
            }
            if covered < fewest {
                fewest = covered;
                best = r;
            }
        }
    }
    best
}

/// A fold uses one fixed window for both endpoints. The body and icon are
/// in desktop points, while each rendered frame is local to the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fold {
    pub window: Rect,
    pub expanded: Rect,
    pub icon: Rect,
    pub collapsing: bool,
}

impl Fold {
    pub fn new(collapsing: bool, expanded: Rect, icon: Rect) -> Self {
        let x = expanded.x.min(icon.x);
        let y = expanded.y.min(icon.y);
        let window = Rect::new(
            x,
            y,
            expanded.right().max(icon.right()) - x,
            expanded.top().max(icon.top()) - y,
        );
        Self {
            window,
            expanded,
            icon,
            collapsing,
        }
    }

    /// Progress always measures how close the content is to its folded
    /// shape. Both directions begin and end at rest.
    pub fn progress(self, elapsed: f64) -> f64 {
        let duration = if self.collapsing { 0.26 } else { 0.29 };
        let t = (elapsed / duration).clamp(0., 1.);
        let t = if self.collapsing { t } else { 1. - t };
        t * t * (3. - 2. * t)
    }

    pub fn bounds(self, progress: f64) -> Rect {
        let a = self.expanded;
        let b = self.icon;
        let mix = |start: f64, end: f64| start * (1. - progress) + end * progress;
        Rect::new(
            mix(a.x, b.x) - self.window.x,
            self.window.top() - mix(a.top(), b.top()),
            mix(a.width, b.width),
            mix(a.height, b.height),
        )
    }
}

#[cfg(test)]
mod pin_tests {
    use super::*;

    #[test]
    fn context_menu_follows_the_click_and_flips_at_work_area_edges() {
        let area = Rect::new(-1200., -600., 900., 1000.);
        let size = Point::new(290., 475.);
        for (x, left) in [(-1040.5, -1040.5), (-301., -591.)] {
            for (y, bottom) in [(300., -175.), (-599., -599.)] {
                let menu = pin_context_menu(area, size, Point::new(x, y));
                assert_eq!(menu, Rect::new(left, bottom, 290., 475.));
                assert!(area.encloses(menu));
            }
        }
        let tiny = Rect::new(0., 0., 190., 320.);
        assert_eq!(pin_context_menu(tiny, size, Point::new(98., 12.)), tiny);
    }

    #[test]
    fn stationary_window_and_continuous_edges_in_both_directions() {
        let expanded = Rect::new(-768.5, -250.5, 640.5, 180.5);
        let icon = Rect::new(-768.5, -118., 48., 48.);
        let close = Fold::new(true, expanded, icon);
        let open = Fold::new(false, expanded, icon);
        assert_eq!(close.window, expanded);
        assert_eq!(open.window, close.window);
        assert_eq!(
            close.bounds(close.progress(0.)),
            Rect::new(0., 0., 640.5, 180.5)
        );
        assert_eq!(
            close.bounds(close.progress(1.)),
            Rect::new(0., 0., 48., 48.)
        );
        for step in 0..=100 {
            let t = step as f64 / 100.;
            let p = close.progress(0.26 * t);
            assert!((p - open.progress(0.29 * (1. - t))).abs() < 1e-12);
            let frame = close.bounds(p);
            assert!(frame.x.abs() < 1e-10 && frame.y.abs() < 1e-10);
            assert!((48.0..=640.5).contains(&frame.width));
            assert!((48.0..=180.5).contains(&frame.height));
        }
    }

    #[test]
    fn tiny_pin_and_repositioned_icon_both_fit_the_transition() {
        let f = Fold::new(
            false,
            Rect::new(-12., 20., 8., 4.),
            Rect::new(0., -16., 48., 48.),
        );
        assert_eq!(f.window, Rect::new(-12., -16., 60., 48.));
        assert_eq!(f.bounds(0.), Rect::new(0., 8., 8., 4.));
        assert_eq!(f.bounds(1.), Rect::new(12., 0., 48., 48.));
    }
}

/// The workspace is in bottom-left logical points. A requested zoom of zero
/// fits the image, and a negative zoom fits without enlarging small images.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct EditorViewport {
    pub viewport: Rect,
    pub output: Rect,
    pub image: Rect,
    pub offset: Point,
    pub scale: f64,
}
pub fn andthen_editor_viewport(
    size: Point,
    pixels: Point,
    image: Rect,
    backing: f64,
    zoom: f64,
    offset: Point,
    inspector: bool,
) -> EditorViewport {
    let backing = backing.max(1.);
    let side = if inspector { 280. } else { 0. };
    let viewport = Rect::new(
        56.,
        0.,
        (size.x - side - 56.).max(1.),
        (size.y - 48.).max(1.),
    );
    let width = pixels.x.max(1.);
    let height = pixels.y.max(1.);
    let fit = ((viewport.width - 40.).max(1.) / width)
        .min((viewport.height - 40.).max(1.) / height)
        * backing;
    let scale = if zoom < 0. {
        fit.min(1.)
    } else if zoom == 0. {
        fit
    } else {
        zoom.clamp(fit.min(0.1), fit.max(16.))
    };
    let snap = |v: f64| (v * backing).round() / backing;
    let axis = |length: f64, available: f64, delta: f64| {
        let shown = snap(length * scale / backing).max(1. / backing);
        let limit = ((shown - available) / 2.).max(0.);
        let pan = snap(delta.clamp(-limit, limit));
        (shown, snap((available - shown) / 2. + pan), pan)
    };
    let (w, x, dx) = axis(width, viewport.width, offset.x);
    let (h, y, dy) = axis(height, viewport.height, offset.y);
    let output = Rect::new(viewport.x + x, viewport.y + y, w, h);
    let left = output.x + snap(image.x * w / width);
    let bottom = output.y + snap(image.y * h / height);
    let right = output.x + snap((image.x + image.width) * w / width);
    let top = output.y + snap((image.y + image.height) * h / height);
    EditorViewport {
        viewport,
        output,
        image: Rect::new(left, bottom, right - left, top - bottom),
        offset: Point::new(dx, dy),
        scale,
    }
}

/// Physical image coordinates use a top-left origin even on a flipped display.
/// Never produce a sample in the inspector, chrome or blank canvas margins.
pub fn andthen_editor_sample(g: EditorViewport, pixels: Point, p: Point) -> Point {
    if !g.viewport.contains(p) || !g.output.contains(p) {
        return Point::new(-1., -1.);
    }
    let x = ((p.x - g.output.x) * pixels.x / g.output.width).floor();
    let y = ((p.y - g.output.y) * pixels.y / g.output.height).floor();
    Point::new(x.min(pixels.x - 1.), (pixels.y - 1. - y).max(0.))
}

/// Pinch gestures keep their physical pixel under the pointer. Explicit zoom
/// presets without an anchor reset the pan so the user can find the image.
pub fn andthen_editor_zoom(g: EditorViewport, value: f64, anchor: Point, anchored: bool) -> Point {
    if !anchored || value <= 0. || g.scale <= 0. {
        return Point::default();
    }
    let delta = 1. - value / g.scale;
    let mid = center(g.output);
    Point::new(
        g.offset.x + (anchor.x - mid.x) * delta,
        g.offset.y + (anchor.y - mid.y) * delta,
    )
}

pub fn andthen_editor_pan(offset: Point, delta: Point, precise: bool) -> Point {
    let step = if precise { 1. } else { 16. };
    Point::new(offset.x + step * delta.x, offset.y - step * delta.y)
}

pub fn andthen_thumbnail_frame(image: Point, area: Rect) -> Rect {
    let inset = 16_f64.min(area.width.min(area.height) / 8.);
    let scale = 1_f64
        .min((area.width - 2. * inset).min(220.) / image.x)
        .min((area.height - 2. * inset).min(156.) / image.y);
    let width = (image.x * scale).ceil();
    Rect::new(
        area.right() - inset - width,
        area.y + inset,
        width,
        (image.y * scale).ceil(),
    )
}

pub fn andthen_notice_frame(area: Rect, avoid: Rect, measured: Point, extras: f64) -> Rect {
    let w = (measured.x.ceil() + extras).max(108.).min(area.width);
    let h = ((measured.y * 1.3).ceil() + 22.).max(42.).min(area.height);
    let gap = 14_f64.min((area.height - h) * 0.5);
    let mut frame = Rect::new(
        (area.x + (area.width - w) * 0.5).floor(),
        area.top() - h - gap,
        w,
        h,
    );
    if frame.intersection(avoid).is_some() {
        frame.y = area.y + gap;
    }
    frame.fit(area)
}
