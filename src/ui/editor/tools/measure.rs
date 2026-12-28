use super::*;

pub(super) const TOOL: Tool = Tool {
    id: "measure",
    gesture: Gesture::Segment,
    properties: |_| &[Property::Color, Property::Number(WIDTH), DASHED, WHEEL_FONT],
    paint: draw,
    bounds,
    hit,
    ..Tool::DEFAULT
};

fn label(object: &Object, crop: Rect) -> Option<(std::rc::Rc<paragraph::Layout>, Rect)> {
    let (a, b) = (object.a, object.b);
    // Test the crop axes and the segment normal before pulling a label into view.
    let v = b - a;
    let reach = crop.width() * v.y.abs() + crop.height() * v.x.abs();
    if !rect(a, b).with_outset((0.5, 0.5)).intersects(crop)
        || 2. * v.cross(crop.center() - a).abs() > reach
    {
        return None;
    }
    let value = format!("{} px", Point::distance(a, b).round() as u32);
    let text = paragraph::layout(&value, object.style.font, object.style.color);
    let (w, h) = text.size();
    let x = (a.x + b.x - w) * 0.5;
    let y = (a.y + b.y - h) * 0.5;
    let gap = object.style.width + object.style.font * 0.2;
    // Leave clearance for the slope across the full width or height of the label.
    let (dx, dy) = ((b.x - a.x).abs(), (b.y - a.y).abs());
    let (x, y) = if dx >= dy {
        let offset = (h + w * dy / dx.max(1.)) * 0.5 + gap;
        (
            x,
            if y - offset >= crop.top {
                y - offset
            } else {
                y + offset
            },
        )
    } else {
        let offset = (w + h * dx / dy) * 0.5 + gap;
        (
            if x + offset + w <= crop.right {
                x + offset
            } else {
                x - offset
            },
            y,
        )
    };
    let x = x.round().clamp(crop.left, (crop.right - w).max(crop.left));
    let y = y.round().clamp(crop.top, (crop.bottom - h).max(crop.top));
    Some((text, Rect::from_xywh(x, y, w, h)))
}

fn bounds(object: &Object, crop: Rect) -> Rect {
    let line = arrow::bounds(object, true);
    label(object, crop).map_or(line, |(_, frame)| Rect::join2(line, frame))
}

fn hit(object: &Object, p: Point, tolerance: f32, crop: Rect) -> bool {
    arrow::hit(object, p, tolerance, true)
        || label(object, crop)
            .is_some_and(|(_, frame)| super::super::document::contains(frame, p, tolerance))
}

fn draw(dst: &mut Surface, object: &Object, crop: Rect) -> Option<()> {
    arrow::draw(dst, object, true)?;
    if let Some((text, frame)) = label(object, crop) {
        text.draw(dst.canvas(), frame.x(), frame.y());
    }
    Some(())
}
