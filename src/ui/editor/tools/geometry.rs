use super::*;

pub(super) const RECT: Tool = Tool {
    id: "rectangle",
    path: Some(|o| Path::rect(rect(o.a, o.b), None)),
    ..SHAPE
};

pub(super) const OVAL: Tool = Tool {
    id: "ellipse",
    path: Some(|o| Path::oval(rect(o.a, o.b), None)),
    ..SHAPE
};

pub(super) const TRIANGLE: Tool = Tool {
    id: "triangle",
    path: Some(|o| {
        let r = rect(o.a, o.b);
        Path::polygon(
            &[
                Point::new(r.center().x, r.top()),
                Point::new(r.right(), r.bottom()),
                Point::new(r.left(), r.bottom()),
            ],
            true,
            None,
            None,
        )
    }),
    ..SHAPE
};
