pub mod interaction;
pub mod sampler;
pub mod session;
use crate::{Point, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Still,
    Bounce,
    Follow,
    Dodge,
}

impl Motion {
    pub fn from_code(mode: u8) -> Self {
        match mode {
            1 => Self::Bounce,
            2 => Self::Follow,
            3 => Self::Dodge,
            _ => Self::Still,
        }
    }
}

/// Ephemeral presentation state owned by a single pin. Never persist this as
/// the user's placement or use rounded window coordinates as the next step.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct Trajectory {
    pub frame: Rect,
    width: f64,
    height: f64,
    velocity: Point,
    target: Point,
    pointer: Point,
    approaching: bool,
    started: bool,
    left: bool,
    above: bool,
}

impl Trajectory {
    pub fn new(frame: Rect, width: f64, height: f64) -> Self {
        Self {
            frame,
            width,
            height,
            velocity: Point::new(156.0, -108.0),
            target: Point::default(),
            pointer: Point::default(),
            approaching: false,
            started: false,
            left: false,
            above: false,
        }
    }

    pub fn resting(&self, mode: Motion, pointer: Point) -> bool {
        mode != Motion::Bounce && !self.approaching && self.started && self.pointer == pointer
    }

    /// The caller selects the physical display under the pointer for follow
    /// only. Keep the original display in the other modes.
    pub fn advance(&mut self, mode: Motion, tick: MotionTick) -> Rect {
        if mode == Motion::Still {
            return self.frame;
        }
        let snap = !self.started || tick.changed_display;
        self.pointer = tick.pointer;
        self.started = true;
        if tick.changed_display {
            self.left = false;
            self.above = false;
        }
        let area = tick.area;
        if area.width <= 1.0 || area.height <= 1.0 {
            return self.frame;
        }
        let h = area.width / self.width.max(1.0);
        let v = area.height / self.height.max(1.0);
        let scale = if mode == Motion::Bounce {
            0.9 * h.min(v)
        } else {
            h.min(v).min(0.42 * h.max(v))
        }
        .min(1.0);
        self.frame.width = self.width * scale;
        self.frame.height = self.height * scale;
        self.frame = self.frame.fit(area);
        let dt = tick.seconds.clamp(0.0, 0.05) * tick.speed;
        match mode {
            Motion::Still => {}
            Motion::Bounce => {
                self.frame.x = reflect(
                    self.frame.x,
                    &mut self.velocity.x,
                    dt,
                    area.x,
                    area.right() - self.frame.width,
                );
                self.frame.y = reflect(
                    self.frame.y,
                    &mut self.velocity.y,
                    dt,
                    area.y,
                    area.top() - self.frame.height,
                );
            }
            Motion::Follow => self.follow(area, snap, dt),
            Motion::Dodge => self.dodge(area, tick.bounds, dt),
        }
        self.frame = self.frame.fit(area);
        self.frame
    }

    fn follow(&mut self, area: Rect, snap: bool, dt: f64) {
        let p = self.pointer;
        let sides = (self.left, self.above);
        let gap = 20.0;
        if p.x + gap + self.frame.width > area.right() {
            self.left = true;
        }
        if p.x - gap - self.frame.width < area.x {
            self.left = false;
        }
        if p.y - gap - self.frame.height < area.y {
            self.above = true;
        }
        if p.y + gap + self.frame.height > area.top() {
            self.above = false;
        }
        let x = if self.left {
            p.x - gap - self.frame.width
        } else {
            p.x + gap
        };
        let y = if self.above {
            p.y + gap
        } else {
            p.y - gap - self.frame.height
        };
        self.target = self.frame.at(Point::new(x, y)).fit(area).origin();
        if !snap && sides == (self.left, self.above) {
            self.approaching = true;
            self.approach(dt, 36.0);
            if !self.frame.contains(p) {
                return;
            }
        }
        // Do not glide through the cursor or a gap between displays.
        self.frame = self.frame.at(self.target);
        self.approaching = false;
    }

    fn dodge(&mut self, area: Rect, bounds: Rect, dt: f64) {
        let p = self.pointer;
        if !bounds.contains(p) {
            self.approaching = false;
            return;
        }
        let margin = (area.width.min(area.height) * 0.05).min(40.0);
        let gap = margin * 2.4;
        let near = |r: Rect| {
            Rect::new(
                r.x - margin,
                r.y - margin,
                r.width + 2.0 * margin,
                r.height + 2.0 * margin,
            )
            .contains(p)
        };
        let f = self.frame;
        if self.approaching && near(f.at(self.target)) {
            self.approaching = false;
        }
        if !self.approaching && near(f) {
            // Lock the nearest feasible exit to prevent alternating directions.
            let mut best = f64::INFINITY;
            for candidate in [
                Point::new(p.x + gap, f.y),
                Point::new(p.x - f.width - gap, f.y),
                Point::new(f.x, p.y + gap),
                Point::new(f.x, p.y - f.height - gap),
            ] {
                let exit = f.at(candidate).fit(area);
                let distance = exit.origin().distance(f.origin());
                if !near(exit) && distance < best {
                    self.approaching = true;
                    self.target = exit.origin();
                    best = distance;
                }
            }
        }
        self.approach(dt, 18.0);
    }

    fn approach(&mut self, dt: f64, rate: f64) {
        if !self.approaching {
            return;
        }
        if self.frame.origin().distance(self.target) < 0.5 {
            self.frame = self.frame.at(self.target);
            self.approaching = false;
        } else {
            let step = 1.0 - (-rate * dt).exp();
            self.frame.x += (self.target.x - self.frame.x) * step;
            self.frame.y += (self.target.y - self.frame.y) * step;
        }
    }
}

#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct MotionTick {
    pub pointer: Point,
    pub area: Rect,
    pub bounds: Rect,
    pub seconds: f64,
    pub speed: f64,
    pub changed_display: bool,
}

fn reflect(x: f64, speed: &mut f64, dt: f64, low: f64, high: f64) -> f64 {
    if high <= low {
        return low;
    }
    let next = x + *speed * dt;
    if next >= high {
        *speed = -speed.abs();
        (2.0 * high - next).max(low)
    } else if next <= low {
        *speed = speed.abs();
        (2.0 * low - next).min(high)
    } else {
        next
    }
}

/// One vertical and one horizontal line at most, clipped to the current display.
pub fn alignment_guides(frame: Rect, neighbors: &[Rect], screen: Rect) -> [Option<Rect>; 2] {
    if frame.intersection(screen).is_none() {
        return [None; 2];
    }
    [true, false].map(|vertical| {
        let orient = |r: Rect| {
            if vertical {
                r
            } else {
                Rect::new(r.y, r.x, r.height, r.width)
            }
        };
        let a = orient(frame);
        let mut best = None;
        let mut best_score = f64::INFINITY;
        for &neighbor in neighbors {
            if neighbor.intersection(screen).is_none() {
                continue;
            }
            let b = orient(neighbor);
            let gap = (a.y.max(b.y) - a.top().min(b.top())).max(0.0);
            if gap > 72.0 {
                continue;
            }
            for edge in [b.x, b.right()] {
                let distance = (a.x - edge).abs().min((a.right() - edge).abs());
                let score = distance + gap / 100.0;
                if distance > 4.0 || score >= best_score {
                    continue;
                }
                let bottom = a.y.min(b.y);
                let line = Rect::new(
                    edge.round() - 1.0,
                    bottom - 4.0,
                    2.0,
                    a.top().max(b.top()) - bottom + 8.0,
                );
                if let Some(visible) = orient(line).intersection(screen) {
                    best = Some(visible);
                    best_score = score;
                }
            }
        }
        best
    })
}
