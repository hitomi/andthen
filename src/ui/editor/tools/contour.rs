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
}
