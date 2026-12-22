//! The document and its rendered pixels share Core Text's glyph fallback,
//! baseline spacing and rounding. All positions are in original image pixels.
use andthen_application::markup::portable::Label;
use andthen_core::{Point, Rect};
use image::RgbaImage;
use objc2_core_foundation::{
    CFAttributedString, CFDictionary, CFString, CFType, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGAffineTransformIdentity, CGBitmapContextCreate, CGColor, CGColorSpace, CGContext,
    CGImageAlphaInfo, CGRectInset, CGRectIntegral, CGRectNull, CGRectOffset, CGRectUnion,
    kCGColorSpaceSRGB,
};
use objc2_core_text::{
    CTFont, CTLine, CTLineBoundsOptions, kCTFontAttributeName, kCTForegroundColorAttributeName,
};
use std::ptr;

pub(crate) fn measure(text: &str, point: Point, size: f64, centered: bool) -> Rect {
    layout(text, point, size, centered, None).unwrap_or_default()
}

/// Core Graphics borrows tightly packed, premultiplied sRGB only during this
/// call. No image, context, or borrowed data crosses a thread boundary.
pub(crate) fn stamp(target: &mut RgbaImage, label: Label<'_>) -> bool {
    let Ok(text) = std::str::from_utf8(label.bytes) else {
        return false;
    };
    // SAFETY: immutable system color space constant.
    let Some(space) = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })) else {
        return false;
    };
    let (w, h) = (target.width() as usize, target.height() as usize);
    // SAFETY: the owned RgbaImage includes at least w*h*4 bytes; the context
    // is dropped before the caller can next access the image.
    let Some(context) = (unsafe {
        CGBitmapContextCreate(
            target.as_mut_ptr().cast(),
            w,
            h,
            8,
            w * 4,
            Some(&space),
            CGImageAlphaInfo::PremultipliedLast.0,
        )
    }) else {
        return false;
    };
    if label.shadow > 0. {
        let shadow = CGColor::new_generic_gray(0., label.opacity);
        CGContext::set_shadow_with_color(
            Some(&context),
            CGSize::new(0., 0.),
            label.shadow,
            Some(&shadow),
        );
    }
    let c = label.color;
    let color = CGColor::new_srgb(c.red, c.green, c.blue, 1.);
    let origin = Point::new(label.frame.x.round(), label.frame.y.round());
    layout(
        text,
        origin,
        label.font,
        label.centered,
        Some((&context, &color)),
    )
    .is_some()
}

// Measurement, hit testing and publication share the same typeface,
// fallback runs, line advances and glyph placement.
fn layout(
    text: &str,
    point: Point,
    size: f64,
    centered: bool,
    draw: Option<(&CGContext, &CGColor)>,
) -> Option<Rect> {
    let name = CFString::from_static_str("HelveticaNeue-Medium");
    // SAFETY: null selects the identity transform. The exported keys and null
    // rectangle are immutable framework constants.
    let (font, key, foreground, mut rect) = unsafe {
        (
            CTFont::with_name(&name, size, ptr::null()),
            kCTFontAttributeName,
            kCTForegroundColorAttributeName,
            CGRectNull,
        )
    };
    let attributes = if let Some((_, color)) = draw {
        CFDictionary::<CFString, CFType>::from_slices(&[key, foreground], &[&font, color])
    } else {
        CFDictionary::<CFString, CFType>::from_slices(&[key], &[&font])
    };
    let mut baseline = point.y - if centered { size * 0.35 } else { size };
    // Include empty lines, even the one following a final newline.
    for row in text.split('\n') {
        let string = CFString::from_str(row);
        // SAFETY: the default allocator accepts null. The dictionary contains
        // the font and optional foreground color for the lifetime of the line.
        let attributed =
            unsafe { CFAttributedString::new(None, Some(&string), Some(attributes.as_opaque())) }?;
        let (mut ascent, mut descent) = (0., 0.);
        // SAFETY: the line is created from the attributed string above, and
        // the two output pointers are distinct. Leading is optional.
        let (line, width) = unsafe {
            let line = CTLine::with_attributed_string(&attributed);
            let width = line.typographic_bounds(&mut ascent, &mut descent, ptr::null_mut());
            (line, width)
        };
        if let Some((context, _)) = draw {
            let x = point.x - if centered { width / 2. } else { 0. };
            // SAFETY: the matrix is an immutable framework constant. The
            // attributed string, line and bitmap outlive this draw.
            unsafe {
                CGContext::set_text_matrix(Some(context), CGAffineTransformIdentity);
                CGContext::set_text_position(Some(context), x, baseline);
                line.draw(context);
            }
        }
        if centered {
            return Some(Rect::new(
                point.x - width / 2.,
                point.y - size / 2.,
                width,
                size,
            ));
        }
        let typography = CGRect::new(
            CGPoint::new(0., -descent),
            CGSize::new(width, ascent + descent),
        );
        // SAFETY: this option measures outlines in the line's own coordinate system.
        let glyphs = unsafe { line.bounds_with_options(CTLineBoundsOptions::UseGlyphPathBounds) };
        let row = CGRectOffset(CGRectUnion(typography, glyphs), point.x, baseline);
        rect = CGRectUnion(rect, row);
        baseline -= size * 1.25;
    }
    let padded = CGRectInset(CGRectIntegral(rect), -1., -1.);
    Some(Rect::new(
        padded.origin.x,
        padded.origin.y,
        padded.size.width,
        padded.size.height,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_text_draws_fallback_runs_within_measured_lines_on_a_worker() {
        std::thread::spawn(|| {
            let mut target = RgbaImage::new(256, 100);
            let text = "中文 Latin\n下一行";
            let p = Point::new(12., 87.);
            let glyphs = measure(text, p, 22., false);
            let stamp = Label {
                bytes: text.as_bytes(),
                frame: Rect::new(p.x, p.y, 0., 0.),
                font: 22.,
                color: andthen_core::graphics::style::Color {
                    red: 1.,
                    green: 0.,
                    blue: 0.,
                },
                centered: false,
                image: false,
                opacity: 1.,
                shadow: 0.,
            };
            assert!(super::stamp(&mut target, stamp));
            let mut lines = [false; 2];
            for (x, y, pixel) in target.enumerate_pixels() {
                if pixel[3] < 64 {
                    continue;
                }
                let row = 99. - f64::from(y);
                assert!(glyphs.contains(Point::new(x.into(), row)));
                assert!(pixel[0] > pixel[1]);
                lines[usize::from(row < 58.)] = true;
            }
            assert_eq!(lines, [true, true]);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn empty_lines_keep_their_baselines_before_integral_padding() {
        let origin = Point::new(-12.75, 87.25);
        assert_eq!(
            measure("", origin, 28., false),
            Rect::new(-14., 58., 3., 3.)
        );
        assert_eq!(
            measure("\n", origin, 28., false),
            Rect::new(-14., 23., 3., 38.)
        );
    }

    #[test]
    fn centered_labels_use_only_the_first_line_and_text_counts_every_line() {
        let origin = Point::new(-12.75, 87.25);
        let row = "图文 e\u{301} 🎨";
        let pair = format!("{row}\n\n{row}");
        let label = measure(row, origin, 28., true);
        assert_eq!(label, measure(&pair, origin, 28., true));
        assert_eq!(label.height, 28.);
        assert_eq!(label.y, 73.25);
        assert!(label.width > 0.);
        assert!((label.x + label.width / 2. - origin.x).abs() < 1e-9);
        let single = measure(row, origin, 28., false);
        assert_eq!(
            measure(&pair, origin, 28., false),
            Rect::new(single.x, single.y - 70., single.width, single.height + 70.)
        );
    }
}
