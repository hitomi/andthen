use super::*;

pub(super) const PEN: Tool = Tool {
    id: "pen",
    gesture: Gesture::Freehand,
    bounds: |o, _| bounds(o),
    path: Some(|o| {
        if o.points.len() == 1 {
            return Path::line(o.a, (o.a.x + 0.01, o.a.y));
        }
        let close = o.style.fill != Fill::None || o.tool.gesture == Gesture::Polygon;
        Path::polygon(&o.points, close, None, None)
    }),
    ..SHAPE
};

fn bounds(o: &Object) -> Rect {
    Rect::bounds_or_empty(&o.points)
}

pub(super) const POLYGON: Tool = Tool {
    id: "polygon",
    gesture: Gesture::Polygon,
    ..PEN
};

// Compare the normalized stroke with a straight segment, box and ellipse.
pub(in crate::ui::editor) fn correct(o: &Object) -> Option<&'static Tool> {
    if o.tool.id != PEN.id || o.points.len() < 4 {
        return None;
    }
    let length: f32 = o
        .points
        .windows(2)
        .map(|p| Point::distance(p[0], p[1]))
        .sum();
    if length < 22. {
        return None;
    }
    let ratio = Point::distance(o.a, o.b) / length;
    if ratio > 0.93 && o.style.fill == Fill::None {
        return Some(&line::TOOL);
    }
    let r = bounds(o);
    if ratio >= 0.18 || r.width().min(r.height()) < 5. {
        return None;
    }
    let (mut square, mut oval) = (0., 0.);
    for p in &o.points {
        let x = ((p.x - r.left()) * 2. / r.width() - 1.).abs();
        let y = ((p.y - r.top()) * 2. / r.height() - 1.).abs();
        square += (1. - x.max(y)).abs();
        oval += (1. - x.hypot(y)).abs();
    }
    (square.min(oval) / (o.points.len() as f32) < 0.16).then_some(if square < oval {
        &geometry::RECT
    } else {
        &geometry::OVAL
    })
}

impl Object {
    pub fn valid_drawing(&self) -> bool {
        match self.tool.gesture {
            Gesture::Shape => self.can_fill(),
            Gesture::Segment => Point::distance(self.a, self.b) >= 1.,
            Gesture::Polygon if self.points.len() < 3 => false,
            _ => self.style.stroke || self.can_fill(),
        }
    }

    pub fn can_fill(&self) -> bool {
        if self.tool.gesture == Gesture::Shape {
            let size = self.b - self.a;
            return size.x.abs().min(size.y.abs()) >= 1.;
        }
        let b = bounds(self);
        if b.width().min(b.height()) < 1. {
            return false;
        }
        let start = self.points[0];
        let Some(next) = self.points.iter().find(|&&p| p != start) else {
            return false;
        };
        let d = *next - start;
        self.points
            .iter()
            .any(|&p| d.cross(p - start).abs() >= 0.01)
    }

    pub fn correct(&mut self, tool: &'static Tool) {
        if tool.gesture == Gesture::Shape {
            let r = bounds(self);
            self.a = Point::new(r.left(), r.top());
            self.b = Point::new(r.right(), r.bottom());
        }
        self.tool = tool;
        self.points.clear();
    }
}
