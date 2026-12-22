//! The editable document uses bottom-left pixel coordinates. Readers and
//! previews use top-left coordinates. Round outwards before sending any pixels.
use andthen_core::Rect;

pub struct Exclusions {
    size: (u32, u32),
    areas: Vec<Rect>,
}

impl Exclusions {
    pub fn new(size: (u32, u32), rects: Vec<Rect>) -> Option<Self> {
        let (w, h) = (f64::from(size.0), f64::from(size.1));
        if !andthen_core::canvas::andthen_image_size_valid(w, h) {
            return None;
        }
        let mut areas = Vec::with_capacity(rects.len());
        for rect in rects {
            if !(rect.width > 0.
                && rect.height > 0.
                && rect.x.is_finite()
                && rect.y.is_finite()
                && rect.right().is_finite()
                && rect.top().is_finite())
            {
                return None;
            }
            let left = rect.x.floor().clamp(0., w);
            let right = rect.right().ceil().clamp(0., w);
            let top = (h - rect.top()).floor().clamp(0., h);
            let bottom = (h - rect.y).ceil().clamp(0., h);
            if left < right && top < bottom {
                areas.push(Rect::new(left, top, right - left, bottom - top));
            }
        }
        Some(Self { size, areas })
    }

    pub fn is_empty(&self) -> bool {
        self.areas.is_empty()
    }

    pub fn redact(&self, pixels: &mut [u8], channels: usize) -> Option<()> {
        let stride = (self.size.0 as usize).checked_mul(channels)?;
        if channels == 0 || stride.checked_mul(self.size.1 as usize)? != pixels.len() {
            return None;
        }
        for area in &self.areas {
            let start = area.x as usize * channels;
            let end = area.right() as usize * channels;
            for y in area.y as usize..area.top() as usize {
                pixels[y * stride + start..y * stride + end].fill(255);
            }
        }
        Some(())
    }

    pub fn allows_text(&self, bounds: Rect) -> bool {
        self.allows(bounds, 0., 0.)
    }

    // A QR finder estimate can be off by two pixels or half a module.
    // Error correction can recover a partially redacted code.
    pub fn allows_code(&self, bounds: Rect, (width, height): (u32, u32)) -> bool {
        let dx = (2. / f64::from(width)).max(bounds.width / 42.);
        let dy = (2. / f64::from(height)).max(bounds.height / 42.);
        self.allows(bounds, dx, dy)
    }

    fn allows(&self, b: Rect, dx: f64, dy: f64) -> bool {
        if self.areas.is_empty() {
            return true;
        }
        if !(b.width > 0.
            && b.height > 0.
            && b.x >= 0.
            && b.y >= 0.
            && b.right() <= 1.
            && b.top() <= 1.)
        {
            return false;
        }
        let (w, h) = (f64::from(self.size.0), f64::from(self.size.1));
        let expanded = Rect::new(
            (b.x - dx) * w,
            (b.y - dy) * h,
            (b.width + dx * 2.) * w,
            (b.height + dy * 2.) * h,
        );
        self.areas
            .iter()
            .all(|area| area.intersection(expanded).is_none())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_outwards_before_recognition_and_check_code_finder_margin() {
        let masks = Exclusions::new((100, 100), vec![Rect::new(10.5, 89.5, 0.25, 0.25)]).unwrap();
        let mut pixels = vec![0; 100 * 100 * 4];
        masks.redact(&mut pixels, 4).unwrap();
        let start = (10 * 100 + 10) * 4;
        assert_eq!(&pixels[start..start + 4], &[255; 4]);
        assert_eq!(pixels.iter().filter(|v| **v == 255).count(), 4);
        assert!(!masks.allows_text(Rect::new(0.10, 0.10, 0.02, 0.02)));
        let adjacent = Rect::new(0.12, 0.10, 0.02, 0.02);
        assert!(masks.allows_text(adjacent));
        assert!(!masks.allows_code(adjacent, (100, 100)));
        assert!(masks.redact(&mut pixels, 1).is_none());
        assert!(Exclusions::new((1, 1), vec![Rect::new(f64::NAN, 0., 1., 1.)]).is_none());
    }
}
