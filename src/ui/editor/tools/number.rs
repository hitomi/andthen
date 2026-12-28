use super::*;

const MAX_NUMBER: u32 = 99_999;
const INDEX: Number = Number {
    id: "index",
    limits: (1., MAX_NUMBER as f32, 1.),
    unit: Unit::Plain,
    wheel: false,
    source: Source::Data {
        read: |state, selected| match selected.map(|o| &o.content) {
            Some(Content::Number(n)) => *n as f32,
            _ => state.next_number as f32,
        },
        write: |state, selected, value| {
            if let Some(i) = selected {
                state.layer_mut(i).content = Content::Number(value as u32);
            } else {
                state.next_number = value as u32;
            }
        },
    },
};

pub(super) const TOOL: Tool = Tool {
    id: "number",
    gesture: Gesture::Stamp,
    on_place: |object, state| {
        object.content = Content::Number(state.next_number);
        state.next_number = (state.next_number + 1).min(MAX_NUMBER);
    },
    properties: |_| &[Property::Color, WHEEL_FONT, Property::Number(INDEX)],
    paint: draw,
    bounds,
    hit: |o, p, tolerance, _| Point::distance(o.a, p) <= radius(o) + tolerance,
    ..Tool::DEFAULT
};

fn radius(object: &Object) -> f32 {
    object.style.font * 0.83
}

fn bounds(object: &Object, _: Rect) -> Rect {
    let r = radius(object);
    Rect::from_xywh(object.a.x - r, object.a.y - r, 2. * r, 2. * r)
}

// Choose whichever of black or white has greater contrast on the badge.
fn contrast([r, g, b, _]: [u8; 4]) -> [u8; 4] {
    let linear = |c: u8| {
        let v = f32::from(c) / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let luminance = 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
    if luminance > 0.179 {
        [0, 0, 0, 255]
    } else {
        [255; 4]
    }
}

fn draw(dst: &mut Surface, object: &Object, _: Rect) -> Option<()> {
    let center = object.a;
    let circle = Path::circle(center, radius(object), None);
    let Content::Number(n) = object.content else {
        return None;
    };
    let value = n.to_string();
    let font = object.style.font * (2.1 / value.len() as f32).min(1.);
    let text = paragraph::layout(&value, font, contrast(object.style.color));
    let (w, h) = text.size();
    let canvas = dst.canvas();
    paint::group(canvas, *circle.bounds(), object.style.color, |fill| {
        canvas.draw_path(&circle, fill);
        text.draw(canvas, center.x - w * 0.5, center.y - h * 0.5);
    });
    Some(())
}
