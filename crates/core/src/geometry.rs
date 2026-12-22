//! Global display points, positive Y upward. Platform adapters supply physical
//! bounds and usable area separately, and round only the final window frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub(crate) fn distance(self, other: Self) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn origin(self) -> Point {
        Point::new(self.x, self.y)
    }

    pub(crate) fn at(self, p: Point) -> Self {
        Self {
            x: p.x,
            y: p.y,
            ..self
        }
    }

    pub fn right(self) -> f64 {
        self.x + self.width
    }
    pub fn top(self) -> f64 {
        self.y + self.height
    }

    pub fn contains(self, p: Point) -> bool {
        self.x <= p.x && p.x < self.right() && self.y <= p.y && p.y < self.top()
    }

    pub fn encloses(self, other: Self) -> bool {
        self.x <= other.x
            && self.y <= other.y
            && self.right() >= other.right()
            && self.top() >= other.top()
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let width = self.right().min(other.right()) - x;
        let height = self.top().min(other.top()) - y;
        (width > 0.0 && height > 0.0).then_some(Self::new(x, y, width, height))
    }

    pub fn fit(self, area: Self) -> Self {
        let scale = (area.width / self.width.max(1.0))
            .min(area.height / self.height.max(1.0))
            .min(1.0);
        let width = (self.width * scale).max(1.0).min(area.width);
        let height = (self.height * scale).max(1.0).min(area.height);
        let x = self.x.max(area.x).min(area.right() - width);
        let y = self.y.max(area.y).min(area.top() - height);
        Self::new(x, y, width, height)
    }
}
