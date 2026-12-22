//! GDI font fallback handles the same Unicode string for hit testing and
//! painting. The offscreen DIB supplies grayscale coverage only, never RGB.
use andthen_application::markup::portable::Label;
use andthen_core::Point;
use image::RgbaImage;
use std::ptr::null_mut;
use windows_sys::Win32::{Foundation::RECT, Graphics::Gdi::*};

struct Fonts {
    dc: HDC,
    font: HFONT,
    old: HGDIOBJ,
    text: Vec<u16>,
    bounds: RECT,
}
impl Fonts {
    fn new(text: &str, font: f64) -> Option<Self> {
        if text.is_empty() || text.len() > 1_048_576 || !font.is_finite() {
            return None;
        }
        let text: Vec<_> = text.encode_utf16().collect();
        let face = windows_sys::w!("Segoe UI");
        // SAFETY: the memory DC and font are exclusively owned until Drop.
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return None;
            }
            let font = CreateFontW(
                -(font.round() as i32).clamp(1, 1024),
                0,
                0,
                0,
                500,
                0,
                0,
                0,
                DEFAULT_CHARSET.into(),
                OUT_DEFAULT_PRECIS.into(),
                CLIP_DEFAULT_PRECIS.into(),
                ANTIALIASED_QUALITY.into(),
                0,
                face,
            );
            if font.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, font);
            let mut data = Self {
                dc,
                font,
                old,
                text,
                bounds: RECT::default(),
            };
            if old.is_null()
                || DrawTextW(
                    dc,
                    data.text.as_ptr(),
                    data.text.len() as i32,
                    &mut data.bounds,
                    DT_CALCRECT | DT_NOPREFIX | DT_EXPANDTABS,
                ) == 0
            {
                return None;
            }
            Some(data)
        }
    }
    fn draw(&self, target: &mut RgbaImage, label: Label<'_>) -> bool {
        let (w, h) = (self.bounds.right, self.bounds.bottom);
        if w < 1 || h < 1 || i64::from(w) * i64::from(h) > 16_777_216 {
            return false;
        }
        let x = label.frame.x.round() as i64 - if label.centered { i64::from(w) / 2 } else { 0 };
        let y = i64::from(target.height())
            - label.frame.y.round() as i64
            - if label.centered { i64::from(h) / 2 } else { 0 };
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as _,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bytes = null_mut();
        // SAFETY: a successful top-down 32-bit DIB contains w*h DWORDs.
        // Restore the old bitmap and flush GDI before reading the buffer.
        unsafe {
            let bitmap =
                CreateDIBSection(self.dc, &info, DIB_RGB_COLORS, &mut bytes, null_mut(), 0);
            if bitmap.is_null() {
                return false;
            }
            let old = SelectObject(self.dc, bitmap);
            if old.is_null() || bytes.is_null() {
                DeleteObject(bitmap);
                return false;
            }
            let len = w as usize * h as usize;
            bytes.write_bytes(0, len * 4);
            SetTextColor(self.dc, 0xffffff);
            SetBkMode(self.dc, TRANSPARENT as i32);
            let mut bounds = self.bounds;
            let painted = DrawTextW(
                self.dc,
                self.text.as_ptr(),
                self.text.len() as i32,
                &mut bounds,
                DT_NOPREFIX | DT_EXPANDTABS,
            ) != 0;
            SelectObject(self.dc, old);
            GdiFlush();
            if painted {
                let pixels = std::slice::from_raw_parts(bytes.cast::<u32>(), len);
                let color = label.color;
                let rgb = [color.red, color.green, color.blue].map(|v| (v * 255.).round() as u8);
                for (row, line) in pixels.chunks_exact(w as usize).enumerate() {
                    let yy = y + row as i64;
                    if yy < 0 || yy >= i64::from(target.height()) {
                        continue;
                    }
                    for (column, &coverage) in line.iter().enumerate() {
                        let xx = x + column as i64;
                        if coverage == 0 || xx < 0 || xx >= i64::from(target.width()) {
                            continue;
                        }
                        // Shared paint surfaces store premultiplied RGBA.
                        // GDI's grayscale byte is glyph coverage, not opacity
                        // already applied to the destination.
                        let alpha = u16::from(coverage as u8);
                        let dst = target.get_pixel_mut(xx as _, yy as _);
                        for (out, channel) in dst.0.iter_mut().zip([rgb[0], rgb[1], rgb[2], 255]) {
                            *out = ((u16::from(channel) * alpha
                                + u16::from(*out) * (255 - alpha)
                                + 127)
                                / 255) as u8;
                        }
                    }
                }
            }
            DeleteObject(bitmap);
            painted
        }
    }
}
impl Drop for Fonts {
    fn drop(&mut self) {
        // SAFETY: restore the original font before deleting the owned GDI objects.
        unsafe {
            if !self.old.is_null() {
                SelectObject(self.dc, self.old);
            }
            DeleteObject(self.font);
            DeleteDC(self.dc);
        }
    }
}
fn dimensions(text: &str, font: f64) -> Point {
    Fonts::new(text, font).map_or(Point::new(0., font), |face| {
        Point::new(face.bounds.right.into(), face.bounds.bottom.into())
    })
}
pub fn paint(target: &mut RgbaImage, label: Label<'_>) -> bool {
    std::str::from_utf8(label.bytes)
        .ok()
        .and_then(|text| Fonts::new(text, label.font))
        .is_some_and(|font| font.draw(target, label))
}

pub fn measure(text: &str, point: Point, font: f64, centered: bool) -> andthen_core::Rect {
    let size = dimensions(text, font);
    let (x, y) = if centered {
        (point.x - size.x / 2., point.y - size.y / 2.)
    } else {
        (point.x, point.y - size.y)
    };
    andthen_core::Rect::new(x, y, size.x, size.y)
}
