use super::super::document::contains;
use super::*;
use skia_safe::IRect;

pub(super) const TOOL: Tool = Tool {
    id: "crop",
    gesture: Gesture::Crop,
    ..Tool::DEFAULT
};

pub(in crate::ui::editor) struct Crop {
    pub rect: Rect,
    drag: Option<Drag>,
}

enum Drag {
    Corner(Point, Point),
    Move(Rect, Point),
}

fn pixel(p: Point) -> Point {
    Point::new(p.x.round(), p.y.round())
}

impl Crop {
    pub fn new(p: Point) -> Self {
        let p = pixel(p);
        Self {
            rect: rect(p, p),
            drag: Some(Drag::Corner(p, Point::default())),
        }
    }

    pub fn down(&mut self, p: Point, tolerance: f32) {
        self.drag = Some(
            if let Some((corner, anchor)) = nearest(corners(self.rect), p, tolerance) {
                Drag::Corner(anchor, corner - p)
            } else if contains(self.rect, p, 0.) {
                Drag::Move(self.rect, p)
            } else {
                Drag::Corner(pixel(p), Point::default())
            },
        );
    }

    pub fn motion(&mut self, p: Point, end: bool, area: IRect) {
        let bounds = Rect::from(area);
        self.rect = match self.drag {
            None => return,
            Some(Drag::Corner(start, offset)) => rect(
                start,
                Point::new(
                    (p.x + offset.x)
                        .clamp(bounds.left(), bounds.right())
                        .round(),
                    (p.y + offset.y)
                        .clamp(bounds.top(), bounds.bottom())
                        .round(),
                ),
            ),
            Some(Drag::Move(r, start)) => {
                let delta = p - start;
                let x = (r.left() + delta.x).clamp(
                    bounds.left(),
                    (bounds.right() - r.width()).max(bounds.left()),
                );
                let y = (r.top() + delta.y).clamp(
                    bounds.top(),
                    (bounds.bottom() - r.height()).max(bounds.top()),
                );
                Rect::from_xywh(x.round(), y.round(), r.width(), r.height())
            }
        };
        if end {
            self.drag = None;
        }
    }
}
