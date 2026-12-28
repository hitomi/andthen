use super::*;

pub(super) const TOOL: Tool = Tool {
    id: "checkmark",
    gesture: Gesture::Stamp,
    properties: |_| &[Property::Color, WHEEL_WIDTH],
    bounds: |o, _| {
        let radius = o.style.width * 4.;
        Rect::from_xywh(o.a.x - radius, o.a.y - radius, radius * 2., radius * 2.)
    },
    path: Some(|o| {
        let p = |x, y| o.a + Point::new(x, y).scaled(o.style.width);
        Path::polygon(&[p(-3.5, 0.), p(-1., 2.5), p(3.5, -2.5)], false, None, None)
    }),
    ..Tool::DEFAULT
};
