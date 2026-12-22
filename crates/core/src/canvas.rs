//! All dimensions are in source pixels, independent of display zoom.
use crate::{Point, Rect};

pub fn andthen_image_size_valid(width: f64, height: f64) -> bool {
    (1.0..=32768.0).contains(&width)
        && (1.0..=32768.0).contains(&height)
        && width * height <= 96_000_000.0
}

pub fn andthen_canvas_size(image: Point, padding: f64, ratio: f64) -> Point {
    let mut width = image.x + 2. * padding;
    let mut height = image.y + 2. * padding;
    if ratio > 0. {
        for (x, y) in [(1., 1.), (4., 3.), (16., 9.), (9., 16.)] {
            if ratio == x / y {
                let units = (width / x).max(height / y).ceil();
                return Point::new(x * units, y * units);
            }
        }
        if width / height < ratio {
            width = height * ratio
        } else {
            height = width / ratio
        }
    }
    Point::new(width.ceil(), height.ceil())
}

pub fn andthen_crop_valid(image: Point, crop: Rect) -> bool {
    [image.x, image.y, crop.x, crop.y, crop.width, crop.height]
        .iter()
        .all(|v| v.fract() == 0.)
        && crop.width >= 1.
        && crop.height >= 1.
        && Rect::new(0., 0., image.x, image.y).encloses(crop)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_fractional_pixels() {
        let image = Point::new(101., 75.);
        assert_eq!(
            andthen_canvas_size(image, 1., 16. / 9.),
            Point::new(144., 81.)
        );
        assert!(andthen_crop_valid(image, Rect::new(100., 74., 1., 1.)));
        assert!(!andthen_crop_valid(image, Rect::new(0.25, 0., 1., 1.)));
        assert!(!andthen_image_size_valid(32768., 32768.));
    }
}

/// Reversible editor crops keep off-canvas objects. The first crop of a
/// frozen desktop must discard objects outside the user's visible selection.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct LayerCrop {
    pub offset: Point,
    pub visible_only: bool,
    pub version: u8,
}

pub fn andthen_layer_crop(original: Point, current: Rect, target: Rect) -> LayerCrop {
    let full = Rect::new(0., 0., original.x, original.y);
    LayerCrop {
        offset: Point::new(current.x - target.x, current.y - target.y),
        visible_only: current == full,
        version: if target == full { 1 } else { 2 },
    }
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Composite {
    pub draw_annotations: bool,
    pub apply_frame: bool,
    pub reuse_original: bool,
    pub retain_hidden: bool,
}

pub fn andthen_composite_plan(marks: usize, cropped: bool, framed: bool, png: bool) -> Composite {
    Composite {
        draw_annotations: marks != 0,
        apply_frame: framed,
        reuse_original: png && marks == 0 && !cropped && !framed,
        retain_hidden: cropped,
    }
}

/// Inherited masks use a top-left origin and must stay unbounded until the
/// document is frozen. Resizing the selection back must recover all pixels.
pub fn reframe_masks(masks: &mut [Rect], previous: Point, size: Point, scale: f64, offset: Point) {
    let sx = previous.x * scale / size.x;
    let sy = previous.y * scale / size.y;
    for mask in masks {
        *mask = Rect::new(
            mask.x * sx + offset.x / size.x,
            1. - (1. - mask.y) * sy - offset.y / size.y,
            mask.width * sx,
            mask.height * sy,
        );
    }
}

#[cfg(test)]
mod layer_tests {
    use super::*;
    #[test]
    fn reversible_crop_retains_exclusions_outside_the_new_frame() {
        let full = Point::new(640., 480.);
        let area = Point::new(320., 240.);
        let original = Rect::new(0., 0., 640., 480.);
        let crop = Rect::new(128., 96., 320., 240.);
        let plan = andthen_layer_crop(full, original, crop);
        assert_eq!(plan.version, 2);
        assert!(plan.visible_only);
        let mut masks = [Rect::new(0., 0., 0.5, 0.5)];
        reframe_masks(&mut masks, full, area, 1., plan.offset);
        assert!(masks[0].x < 0. && masks[0].y < 0.);
        let expand = andthen_layer_crop(full, crop, original);
        assert!(!expand.visible_only);
        assert_eq!(expand.version, 1);
        reframe_masks(&mut masks, area, full, 1., expand.offset);
        assert!(masks[0].x.abs() < 1e-8 && masks[0].y.abs() < 1e-8);
        let result = andthen_composite_plan(0, true, false, true);
        assert!(result.retain_hidden && !result.reuse_original);
    }
}
