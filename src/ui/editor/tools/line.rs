use super::*;

pub(super) const TOOL: Tool = Tool {
    id: "line",
    gesture: Gesture::Segment,
    properties: |_| &[Property::Color, WHEEL_WIDTH, DASHED],
    path: Some(|o| Path::line(o.a, o.b)),
    hit: |o, p, t, _| line_hit(o, p, t),
    ..Tool::DEFAULT
};
