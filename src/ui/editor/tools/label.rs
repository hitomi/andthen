use super::*;

pub(super) const TOOL: Tool = Tool {
    id: "text",
    gesture: Gesture::Text,
    properties: |_| &[Property::Color, WHEEL_FONT],
    bounds: |o, _| {
        let (w, h) = paragraph::layout(o.text(), o.style.font, o.style.color).size();
        Rect::from_xywh(o.a.x.round(), o.a.y.round(), w, h)
    },
    paint: |dst, o, _| {
        paragraph::layout(o.text(), o.style.font, o.style.color).draw(dst.canvas(), o.a.x, o.a.y);
        Some(())
    },
    ..Tool::DEFAULT
};
