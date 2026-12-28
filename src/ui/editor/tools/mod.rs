mod arrow;
mod checkmark;
mod contour;
mod crop;
pub(super) use crop::Crop;
mod geometry;
mod highlighter;
mod label;
mod lens;
mod line;
mod measure;
mod number;
mod watermark;

use super::{
    Content, Fill, Object, Snapshot, Style,
    render::{self as paint, paragraph},
};
use gpui_kit_assets::IconName;
use skia_safe::{Image, Path, PathBuilder, Point, Rect, Surface};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Gesture {
    Select,
    Segment,
    Shape,
    Freehand,
    Polygon,
    Text,
    Stamp,
    Crop,
}

pub(super) mod preset;
pub(super) mod properties;
use properties::*;

pub(super) struct Tool {
    pub(super) on_place: fn(&mut Object, &mut Snapshot),
    pub(super) on_image: Option<fn(Image, skia_safe::IRect, Style) -> Object>,
    pub(super) id: &'static str,
    pub(super) gesture: Gesture,
    pub(super) properties: fn(Style) -> &'static [Property],
    pub(super) path: Option<fn(&Object) -> Path>,
    pub(super) paint: fn(&mut Surface, &Object, Rect) -> Option<()>,
    pub(super) bounds: fn(&Object, Rect) -> Rect,
    pub(super) hit: fn(&Object, Point, f32, Rect) -> bool,
}

impl Tool {
    const DEFAULT: Self = Self {
        on_place: |_, _| {},
        on_image: None,
        id: "select",
        gesture: Gesture::Select,
        properties: |_| &[],
        path: None,
        paint: |dst, object, _| paint::shape(dst, &object.path()?, &object.style),
        bounds: |object, _| rect(object.a, object.b),
        hit: shape_hit,
    };
}

pub(super) fn rect(a: Point, b: Point) -> Rect {
    Rect::new(a.x, a.y, b.x, b.y).sorted()
}

// Each handle carries its fixed opposite point for the duration of a drag.
pub(super) fn corners(r: Rect) -> [(Point, Point); 4] {
    [
        (r.tl(), r.br()),
        (r.tr(), r.bl()),
        (r.bl(), r.tr()),
        (r.br(), r.tl()),
    ]
}

pub(super) fn nearest(
    handles: impl IntoIterator<Item = (Point, Point)>,
    p: Point,
    tolerance: f32,
) -> Option<(Point, Point)> {
    handles
        .into_iter()
        .map(|pair| (Point::distance(pair.0, p), pair))
        .filter(|(d, (h, anchor))| {
            // Leave room to move a tiny shape, without shrinking the outer grab area.
            *d < tolerance && *d < Point::distance(*anchor, p) * 0.75 && h != anchor
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, pair)| pair)
}

const SHAPE: Tool = Tool {
    gesture: Gesture::Shape,
    properties: |s| {
        use Property::{Number, Shape};
        match (s.stroke, matches!(s.fill, Fill::Blur | Fill::Mosaic)) {
            (true, true) => &[Shape, Number(WIDTH), DASHED, WHEEL_STRENGTH],
            (true, false) => &[Shape, WHEEL_WIDTH, DASHED],
            (false, true) => &[Shape, WHEEL_STRENGTH],
            (false, false) => &[Shape],
        }
    },
    ..Tool::DEFAULT
};

fn shape_hit(object: &Object, p: Point, tolerance: f32, crop: Rect) -> bool {
    let Some(path) = object.path() else {
        return super::document::contains(object.bounds(crop), p, tolerance);
    };
    if object.style.fill != Fill::None && path.contains(p) {
        return true;
    }
    if !object.style.stroke {
        return false;
    }
    // Dashed lines remain selectable in the gaps.
    let ink = paint::stroke(&Style {
        width: object.style.width + 2. * tolerance,
        dashed: false,
        ..object.style
    });
    let mut outline = PathBuilder::new();
    skia_safe::path_utils::fill_path_with_paint(&path, &ink, &mut outline, None, None)
        && outline.contains(p)
}

fn line_hit(object: &Object, p: Point, tolerance: f32) -> bool {
    let v = object.b - object.a;
    let u = p - object.a;
    let t = (u.dot(v) / v.dot(v).max(0.001)).clamp(0., 1.);
    Point::distance(p, object.a + v.scaled(t)) <= tolerance + object.style.width / 2.
}

pub(super) use contour::correct;
