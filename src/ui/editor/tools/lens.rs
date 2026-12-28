use super::*;
const WHEEL_RADIUS: Property =
    Number::new("radius_lens", (10., 500., 5.), |s| &mut s.lens_radius).wheel();
const ZOOM: Number = Number {
    unit: Unit::Zoom,
    ..Number::new("zoom", (1., 8., 0.1), |s| &mut s.zoom)
};
pub(super) const TOOL: Tool = Tool {
    id: "lens",
    gesture: Gesture::Segment,
    properties: |_| {
        &[
            Property::Color,
            Property::Number(WIDTH),
            DASHED,
            WHEEL_RADIUS,
            Property::Number(ZOOM),
        ]
    },
    paint: draw,
    bounds,
    hit,
    ..Tool::DEFAULT
};

fn radii(object: &Object) -> (f32, f32) {
    let radius = object.style.lens_radius;
    (radius / object.style.zoom, radius)
}

fn bounds(object: &Object, _: Rect) -> Rect {
    let (src, dst) = radii(object);
    let circle = |p: Point, r: f32| Rect::from_xywh(p.x - r, p.y - r, 2. * r, 2. * r);
    Rect::join2(circle(object.a, src), circle(object.b, dst))
}

fn hit(object: &Object, p: Point, tolerance: f32, _: Rect) -> bool {
    let (src, dst) = radii(object);
    Point::distance(object.a, p) <= src + tolerance
        || Point::distance(object.b, p) <= dst + tolerance
        || line_hit(object, p, tolerance)
}

fn draw(dst: &mut Surface, object: &Object, _: Rect) -> Option<()> {
    let (a, b) = (object.a, object.b);
    let (src, radius) = radii(object);
    let zoom = object.style.zoom;

    let snapshot = dst.image_snapshot_with_bounds(dst.image_info().bounds())?;
    // Clamp at the source edge so no unrelated destination pixels show through.
    let shader = snapshot.to_shader(None, skia_safe::FilterMode::Nearest, None)?;
    let circle = skia_safe::Rect::from_xywh(b.x - radius, b.y - radius, 2. * radius, 2. * radius);
    let canvas = dst.canvas();
    canvas.save();
    canvas.clip_rrect(skia_safe::RRect::new_oval(circle), None, true);
    canvas.translate((b.x, b.y)).scale((zoom, zoom));
    let mut ink = skia_safe::Paint::default();
    ink.set_blend_mode(skia_safe::BlendMode::Src)
        .set_shader(shader);
    canvas.translate((-a.x, -a.y)).draw_paint(&ink);
    canvas.restore();
    let border = Style {
        stroke: true,
        fill: Fill::None,
        ..object.style
    };
    let mut guide = PathBuilder::new();
    guide.add_circle(a, src, None);
    let distance = Point::distance(a, b);
    if distance > src + radius {
        let direction = (b - a).scaled(1. / distance);
        guide.move_to(a + direction.scaled(src));
        guide.line_to(b - direction.scaled(radius));
    }
    paint::shape(dst, &guide.detach(), &border)?;
    let lens = Path::circle(b, radius, None);
    paint::shape(dst, &lens, &border)
}
