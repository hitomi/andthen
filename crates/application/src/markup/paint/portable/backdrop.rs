//! Full-resolution canvas rendering for hosts without a native backdrop
//! painter. The same frame dimensions and rounded offset drive the archive.
use super::*;
use andthen_core::canvas::andthen_image_size_valid;

pub(super) fn render(source: &RgbaImage, sheet: Sheet) -> Option<RgbaImage> {
    let style = sheet.style;
    let (w, h) = source.dimensions();
    let plan = decoration::layout(sheet, Point::new(w.into(), h.into()), 0.);
    let size = plan.output;
    if !plan.valid || !andthen_image_size_valid(size.x, size.y) {
        return None;
    }
    let (width, height) = (size.x as u32, size.y as u32);
    let left = plan.image.x as u32;
    let top = height.checked_sub(plan.image.top() as u32)?;
    let (fw, fh) = (w as f32 * 0.5, h as f32 * 0.5);
    let radius = plan.radius as f32;
    let shadow = plan.blur as f32;
    let drop = plan.drop as f32;
    let rgb = |c: Color| [c.red as f32, c.green as f32, c.blue as f32];
    let start = rgb(style.background);
    let end = rgb(style.second);
    let dx = width as f32;
    let dy = height as f32;
    let gradient = if style.gradient {
        1. / (dx * dx + dy * dy)
    } else {
        0.
    };
    Some(RgbaImage::from_fn(width, height, |x, y| {
        let u = x as f32 + 0.5;
        let v = y as f32 + 0.5;
        let xdist = (u - left as f32 - fw).abs() - fw + radius;
        let ydist = v - top as f32 - fh;
        let distance = |y: f32| {
            let ydist = y.abs() - fh + radius;
            let a = xdist.max(0.);
            let b = ydist.max(0.);
            (a * a + b * b).sqrt() + xdist.max(ydist).min(0.) - radius
        };
        let edge = distance(ydist);
        let pixel = source.get_pixel_checked(x.wrapping_sub(left), y.wrapping_sub(top));
        let src = pixel.map_or([0; 4], |v| v.0);
        if edge <= -0.5 && src[3] == 255 {
            return image::Rgba(src);
        }
        let coverage = (0.5 - edge).clamp(0., 1.);
        let opacity = coverage * f32::from(src[3]) / 255.;
        // No shadow within transparent gaps or underneath translucent windows.
        let shade = if shadow > 0. && coverage < 1. {
            let d = distance(ydist - drop).max(0.) / shadow;
            let contact = plan.contact as f32 * (1.5 - edge).clamp(0., 1.);
            let strength = plan.shade as f32;
            1. - (1. - coverage) * (contact + strength * (-2. * d * d).exp())
        } else {
            1.
        };
        let t = (u * dx + v * dy) * gradient;
        let mut result = [255; 4];
        for i in 0..3 {
            let background = (start[i] + (end[i] - start[i]) * t) * 255. * shade;
            result[i] = (f32::from(src[i]) * opacity + background * (1. - opacity)).round() as u8;
        }
        image::Rgba(result)
    }))
}
