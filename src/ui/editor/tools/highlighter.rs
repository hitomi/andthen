use super::*;

pub(super) const TOOL: Tool = Tool {
    id: "highlighter",
    properties: |_| &[Property::Color, WHEEL_WIDTH],
    paint: |dst, o, _| {
        let mut ink = paint::stroke(&o.style);
        ink.set_blend_mode(skia_safe::BlendMode::Multiply);
        dst.canvas().draw_path(&o.path()?, &ink);
        Some(())
    },
    ..contour::PEN
};
