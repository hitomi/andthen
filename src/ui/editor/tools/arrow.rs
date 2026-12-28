use super::*;

pub(super) const TOOL: Tool = Tool {
    id: "arrow",
    gesture: Gesture::Segment,
    properties: |_| {
        &[
            Property::Color,
            WHEEL_WIDTH,
            DASHED,
            Property::Toggle("double", IconName::ArrowLeftRight, |s| &mut s.double),
        ]
    },
    paint: |dst, o, _| draw(dst, o, o.style.double),
    bounds: |o, _| bounds(o, o.style.double),
    hit: |o, p, t, _| hit(o, p, t, o.style.double),
    ..Tool::DEFAULT
};

pub(super) fn hit(o: &Object, p: Point, tolerance: f32, double: bool) -> bool {
    line_hit(o, p, tolerance) || paths(o, double).is_some_and(|(heads, _)| heads.contains(p))
}

pub(super) fn bounds(o: &Object, double: bool) -> Rect {
    let line = rect(o.a, o.b).with_outset((o.style.width * 0.5, o.style.width * 0.5));
    paths(o, double).map_or(line, |(heads, _)| Rect::join2(line, *heads.bounds()))
}

pub(super) fn draw(dst: &mut Surface, object: &Object, double: bool) -> Option<()> {
    let Some((heads, shaft)) = paths(object, double) else {
        return Some(());
    };
    let canvas = dst.canvas();
    let half = object.style.width * 0.5;
    let bounds = Rect::join2(*heads.bounds(), shaft.bounds().with_outset((half, half)));
    paint::group(canvas, bounds, object.style.color, |fill| {
        canvas
            .draw_path(&heads, fill)
            .draw_path(&shaft, paint::stroke(&object.style).set_alpha(255));
    });
    Some(())
}

fn paths(object: &Object, double: bool) -> Option<(Path, Path)> {
    let (a, b) = (object.a, object.b);
    let mut delta = b - a;
    let length =
        (object.style.width * 4.5).min(Point::distance(a, b) * if double { 0.42 } else { 0.75 });
    if !delta.set_length(length) {
        return None;
    }
    let normal = Point::new(-delta.y * 0.46, delta.x * 0.46);
    let mut path = PathBuilder::new();
    let mut head = |tip: Point, base: Point| {
        path.move_to(tip);
        path.line_to(base + normal);
        path.line_to(base - normal);
        path.close();
    };
    head(b, b - delta);
    if double {
        head(a, a + delta);
    }
    delta.scale(0.75);
    let start = if double { a + delta } else { a };
    let end = b - delta;
    Some((path.detach(), Path::line(start, end)))
}
