//! Pure mark geometry. Paths stay in the editor's storage, including during
//! pointer movement. No temporary point list or serialized copy is needed.
use super::{Point, Rect, center, expanded};

pub const SELECT: u8 = 0;
pub const PEN: u8 = 1;
pub const RECTANGLE: u8 = 2;
pub const OVAL: u8 = 3;
pub const ARROW: u8 = 4;
pub const LINE: u8 = 5;
pub const TEXT: u8 = 6;
pub const NUMBER: u8 = 7;
pub const MOSAIC: u8 = 8;
pub const BLUR: u8 = 9;
pub const MASK: u8 = 10;
pub const SPOTLIGHT: u8 = 11;
pub const LENS: u8 = 12;
pub const MEASURE: u8 = 13;
pub const WATERMARK: u8 = 14;

#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub struct Stroke {
    pub start: Point,
    pub end: Point,
    pub width: f64,
    pub font_size: f64,
    pub strength: f64,
    pub magnification: f64,
    pub tool: u8,
}

fn integral(r: Rect) -> Rect {
    let x = r.x.floor();
    let y = r.y.floor();
    Rect::new(x, y, r.right().ceil() - x, r.top().ceil() - y)
}

fn ellipse(r: Rect, p: Point) -> bool {
    if r.width <= 0. || r.height <= 0. {
        return false;
    }
    let c = center(r);
    ((p.x - c.x) * 2. / r.width).hypot((p.y - c.y) * 2. / r.height) <= 1.
}

/// Round caps and joins are the union of the capsules of consecutive segments.
fn on_segment(a: Point, b: Point, p: Point, radius: f64) -> bool {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let length = dx * dx + dy * dy;
    if length == 0. {
        return p.distance(a) <= radius;
    }
    let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / length).clamp(0., 1.);
    p.distance(Point::new(a.x + t * dx, a.y + t * dy)) <= radius
}

impl Stroke {
    pub fn valid(self, path: &[Point], opacity: f64, watermark: bool) -> bool {
        let valid = |p: &Point| p.x.abs() <= 1_000_000. && p.y.abs() <= 1_000_000.;
        self.tool <= WATERMARK
            && valid(&self.start)
            && valid(&self.end)
            && (0. ..=1.).contains(&opacity)
            && (1. ..=64.).contains(&self.magnification)
            && [self.width, self.font_size, self.strength]
                .into_iter()
                .all(|s| s > 0. && s <= 4096.)
            && (self.tool != WATERMARK || watermark)
            && path.iter().all(valid)
    }

    pub fn bounds(self, path: &[Point]) -> Rect {
        let (mut x, mut right) = (self.start.x.min(self.end.x), self.start.x.max(self.end.x));
        let (mut y, mut top) = (self.start.y.min(self.end.y), self.start.y.max(self.end.y));
        for p in path {
            x = x.min(p.x);
            right = right.max(p.x);
            y = y.min(p.y);
            top = top.max(p.y);
        }
        Rect::new(x, y, right - x, top - y)
    }

    pub fn correction(self, path: &[Point]) -> Option<u8> {
        if self.tool != PEN || path.len() < 4 {
            return None;
        }
        let length: f64 = path.windows(2).map(|pair| pair[0].distance(pair[1])).sum();
        if length < 22. {
            return None;
        }
        let straightness = self.start.distance(self.end) / length;
        if straightness > 0.93 {
            return Some(LINE);
        }
        let r = self.bounds(path);
        if straightness >= 0.18 || r.width <= 5. || r.height <= 5. {
            return None;
        }
        let c = center(r);
        let (mut square, mut oval) = (0., 0.);
        for p in path {
            let x = (p.x - c.x).abs() * 2. / r.width;
            let y = (p.y - c.y).abs() * 2. / r.height;
            square += (1. - x.max(y)).abs();
            oval += (1. - x.hypot(y)).abs();
        }
        (square.min(oval) / (path.len() as f64) < 0.16).then_some(if square < oval {
            RECTANGLE
        } else {
            OVAL
        })
    }

    pub fn transformed(mut self, path: &mut [Point], scale: f64, offset: Point) -> Self {
        let map = |v: &mut Point| {
            v.x = v.x * scale + offset.x;
            v.y = v.y * scale + offset.y;
        };
        map(&mut self.start);
        map(&mut self.end);
        path.iter_mut().for_each(map);
        self.width *= scale;
        self.font_size *= scale;
        self.strength *= scale;
        self
    }

    pub fn hit(
        self,
        path: &[Point],
        content: Rect,
        measurement: Rect,
        p: Point,
        scale: f64,
    ) -> bool {
        let tolerance = self.width / 2. + 5. * scale;
        if self.tool == LENS {
            let r = self.strength * 5.;
            if p.distance(self.end) <= r + tolerance
                || p.distance(self.start) <= r / self.magnification + tolerance
            {
                return true;
            }
        }
        if self.tool == MEASURE && measurement.contains(p) {
            return true;
        }
        let outer = expanded(content, tolerance);
        if !outer.contains(p) {
            return false;
        }
        let inner = expanded(content, -tolerance);
        match self.tool {
            RECTANGLE => !inner.contains(p),
            OVAL => ellipse(outer, p) && !ellipse(inner, p),
            ARROW | PEN | LENS | MEASURE | LINE => {
                let mut previous = self.start;
                for &next in path {
                    if on_segment(previous, next, p, tolerance) {
                        return true;
                    }
                    previous = next;
                }
                on_segment(previous, self.end, p, tolerance)
            }
            _ => true,
        }
    }
}

pub fn andthen_stroke_reaches(stroke: Stroke, content: Rect, frame: Rect) -> bool {
    let width = stroke.width.max(0.5);
    let expansion = match stroke.tool {
        MASK | BLUR | MOSAIC => return integral(content).intersection(frame).is_some(),
        SPOTLIGHT | WATERMARK | NUMBER => 0.,
        LENS => stroke.strength * 5. + width,
        MEASURE => (width * 6.).max(stroke.font_size * 6.),
        ARROW => width * 6.,
        TEXT => width * 2.,
        _ => width,
    };
    expanded(content, expansion).intersection(frame).is_some()
}

fn resize(stroke: Stroke, start: bool, delta: Point, shift: bool) -> Point {
    let (fixed, moving) = if start {
        (stroke.end, stroke.start)
    } else {
        (stroke.start, stroke.end)
    };
    let target = Point::new(moving.x + delta.x, moving.y + delta.y);
    if !shift || delta == Point::default() {
        return target;
    }
    let dx = target.x - fixed.x;
    let dy = target.y - fixed.y;
    match stroke.tool {
        RECTANGLE | OVAL => {
            let side = dx.abs().min(dy.abs());
            Point::new(fixed.x + side.copysign(dx), fixed.y + side.copysign(dy))
        }
        LINE | ARROW | MEASURE => {
            let step = std::f64::consts::FRAC_PI_4;
            let angle = (dy.atan2(dx) / step).round() * step;
            let length = dx.hypot(dy);
            Point::new(
                fixed.x + angle.cos() * length,
                fixed.y + angle.sin() * length,
            )
        }
        _ => target,
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
pub enum Press {
    Pass,
    Edit,
    Select,
    Start,
    End,
    Text,
    Number,
    Watermark,
    Draw,
    Ink,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Gesture {
    pub down: Point,
    pub previous: Point,
    pub next_number: u32,
    pub action: Press,
}

#[repr(C)]
pub struct Motion {
    pub start: Point,
    pub end: Point,
    pub delta: Point,
    pub append: bool,
    pub translate: bool,
    pub reset_mask: bool,
    pub ignore: bool,
}

impl Gesture {
    /// Prefer a resize handle over a nearby mark. A double click edits only
    /// text or a sequence number, leaving canvas double clicks to the caller.
    fn resolve(
        tool: u8,
        clicks: usize,
        text_hit: bool,
        selected: Stroke,
        point: Point,
        scale: f64,
    ) -> Press {
        if text_hit && (clicks >= 2 || tool == TEXT) {
            return Press::Edit;
        }
        if clicks >= 2 {
            return Press::Pass;
        }
        match tool {
            SELECT => {
                if !matches!(selected.tool, SELECT | NUMBER | TEXT | PEN) {
                    let a = point.distance(selected.start);
                    let b = point.distance(selected.end);
                    if a.min(b) < 8. * scale {
                        return if a < b { Press::Start } else { Press::End };
                    }
                }
                Press::Select
            }
            TEXT => Press::Text,
            NUMBER => Press::Number,
            WATERMARK => Press::Watermark,
            PEN => Press::Ink,
            _ => Press::Draw,
        }
    }

    /// Always derive geometry from the original layer. For a new freehand
    /// stroke, emit only the next distinct vertex, never a copy of its path.
    pub fn drag(&mut self, stroke: Stroke, point: Point, shift: bool) -> Motion {
        let delta = Point::new(point.x - self.down.x, point.y - self.down.y);
        let mut start = stroke.start;
        let mut end = stroke.end;
        let mut ignore = false;
        match self.action {
            Press::Ink => {
                ignore = self.previous == point;
                end = point;
            }
            Press::Select => {
                start = Point::new(start.x + delta.x, start.y + delta.y);
                end = Point::new(end.x + delta.x, end.y + delta.y);
            }
            Press::Start => start = resize(stroke, true, delta, shift),
            Press::End | Press::Draw | Press::Watermark => {
                end = resize(stroke, false, delta, shift)
            }
            _ => ignore = true,
        }
        self.previous = point;
        Motion {
            start,
            end,
            delta,
            append: self.action == Press::Ink && !ignore,
            translate: self.action == Press::Select && delta != Point::default(),
            reset_mask: start != stroke.start || end != stroke.end,
            ignore,
        }
    }
}

pub fn andthen_stroke_press(
    tool: u8,
    clicks: usize,
    text_hit: bool,
    selected: Stroke,
    point: Point,
    pixels_per_point: f64,
    number: u32,
) -> Gesture {
    let action = Gesture::resolve(tool, clicks, text_hit, selected, point, pixels_per_point);
    Gesture {
        down: point,
        previous: point,
        action,
        next_number: number
            .saturating_add(u32::from(action == Press::Number))
            .min(99999),
    }
}

pub fn andthen_stroke_commit(stroke: Stroke, empty: bool, replacing: bool) -> bool {
    if empty
        && matches!(
            stroke.tool,
            MASK | MOSAIC | BLUR | SPOTLIGHT | WATERMARK | RECTANGLE | OVAL
        )
    {
        return false;
    }
    replacing || stroke.tool == PEN || stroke.start.distance(stroke.end) > 1.
}

pub fn andthen_stroke_wheel(tool: u8) -> u8 {
    match tool {
        PEN | RECTANGLE | OVAL | ARROW | LINE => 1,
        TEXT | NUMBER | MEASURE => 2,
        LENS => 3,
        MOSAIC | BLUR => 4,
        _ => 0,
    }
}

/// Editing a scaled mark may start outside the inspector's usual range.
/// Allow a smooth return without snapping to the nearest limit.
pub fn andthen_stroke_adjust(field: u8, value: f64, steps: i64) -> f64 {
    let (lo, hi, step) = match field {
        1 => (1., 26., 1.),
        2 => (8., 180., 2.),
        3 | 4 => (2., 60., 1.),
        _ => return value,
    };
    (value + steps as f64 * step).clamp(value.min(lo), value.max(hi))
}
