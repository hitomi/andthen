//! One output geometry for native display, export, replay and redaction.
//! Document coordinates are bottom-left. For odd amounts of padding the
//! extra pixel is always on the left and bottom, including top-down output.
use super::*;
use andthen_core::canvas::andthen_canvas_size;

#[repr(C)]
#[derive(Default)]
pub(super) struct DecorationPlan {
    pub(super) output: Point,
    pub(super) pixels: Point,
    pub(super) image: Rect,
    pub(super) scale: f64,
    pub(super) radius: f64,
    pub(super) blur: f64,
    pub(super) drop: f64,
    pub(super) shade: f64,
    pub(super) contact: f64,
    pub(super) valid: bool,
}

pub(super) fn offset(canvas: Point, image: Point) -> Point {
    Point::new(
        ((canvas.x - image.x) * 0.5).round(),
        ((canvas.y - image.y) * 0.5).round(),
    )
}

pub(super) fn layout(sheet: Sheet, source: Point, limit: f64) -> DecorationPlan {
    let style = sheet.style;
    let output = andthen_canvas_size(source, style.padding, style.ratio);
    let origin = offset(output, source);
    let image = Rect::new(origin.x, origin.y, source.x, source.y);
    let scale = if limit > 0. {
        (limit / output.x.max(output.y)).min(1.)
    } else {
        1.
    };
    let pixels = Point::new(
        (output.x * scale).round().max(1.),
        (output.y * scale).round().max(1.),
    );
    let radius = style.radius.min(source.x.min(source.y) * 0.5);
    let blur = style.shadow;
    let (drop, shade, contact) = if sheet.window {
        ((blur * 0.4).round(), 0.22, 0.13)
    } else {
        (blur * 0.3, 0.4, 0.)
    };
    let valid = sheet.enabled
        && presets::Style::from_sheet(sheet).valid()
        && limit.is_finite()
        && limit >= 0.
        && source.x > 0.
        && source.y > 0.
        && output.x.is_finite()
        && output.y.is_finite();
    DecorationPlan {
        output,
        pixels,
        image,
        scale,
        radius,
        blur,
        drop,
        shade,
        contact,
        valid,
    }
}

#[cfg(test)]
fn andthen_art_backdrop(sheet: Sheet, limit: f64) -> DecorationPlan {
    layout(sheet, sheet.source, limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_insets_match_redaction_and_preview_reuses_export_geometry() {
        let mut sheet = Sheet {
            enabled: true,
            window: true,
            source: Point::new(101., 73.),
            ..Default::default()
        };
        sheet.style = presets::Style::default().paint;
        sheet.style.ratio = 1.;
        sheet.style.padding = 0.5;
        sheet.style.radius = 90.;
        let full = andthen_art_backdrop(sheet, 0.);
        let small = andthen_art_backdrop(sheet, 51.);
        assert!(full.valid && small.valid);
        assert_eq!(full.image, Rect::new(1., 15., 101., 73.));
        assert_eq!(full.radius, 36.5);
        assert_eq!(full.output, Point::new(102., 102.));
        assert_eq!(full.image, small.image);
        assert_eq!(small.pixels, Point::new(51., 51.));
        assert_eq!(small.scale, 0.5);
    }
}
