//! The detector and OCR engine only receive the masked, opaque composite.
//! QR error correction can recover data from a partially hidden code, so also
//! reject detections whose quadrilateral bounds cross any exclusion.
use super::search::Exclusions;
use andthen_core::Rect;
use image::{
    GenericImageView, GrayImage, ImageReader, RgbaImage,
    imageops::{self, FilterType},
};
use std::io::Cursor;

pub struct Composite {
    pub pixels: GrayImage,
    masks: Exclusions,
}

impl Composite {
    pub fn load(bytes: &[u8], markup: Option<&[u8]>, max_side: u32) -> Option<Self> {
        Self::read(bytes, max_side, |w, h| {
            crate::markup::recognition_masks(markup, w, h)
        })
    }
    /// The editor already projected these exclusions into the composited
    /// image. Reject mismatched dimensions rather than scanning unprotected.
    pub fn projected(
        bytes: &[u8],
        rects: Vec<Rect>,
        size: (u32, u32),
        max_side: u32,
    ) -> Option<Self> {
        Self::read(bytes, max_side, |w, h| ((w, h) == size).then_some(rects))
    }
    fn read(
        bytes: &[u8],
        max_side: u32,
        masks: impl FnOnce(u32, u32) -> Option<Vec<Rect>>,
    ) -> Option<Self> {
        if max_side == 0 {
            return None;
        }
        let mut decoder = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .ok()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(32768);
        limits.max_image_height = Some(32768);
        limits.max_alloc = Some(400_000_000);
        decoder.limits(limits);
        let decoder = decoder.into_decoder().ok()?;
        let (w, h) = image::ImageDecoder::dimensions(&decoder);
        let masks = Exclusions::new((w, h), masks(w, h)?)?;
        let (width, height) = (f64::from(w), f64::from(h));
        let source = image::DynamicImage::from_decoder(decoder).ok()?;
        if source.dimensions() != (w, h) {
            return None;
        }
        let mut pixels = if source.color().has_alpha() {
            let gray = source.into_luma_alpha8();
            // Composite in place before resizing. Transparent RGB channels
            // must not become visible to either reader or the QR thumbnail.
            let mut raw = gray.into_raw();
            for i in 0..raw.len() / 2 {
                let l = u16::from(raw[2 * i]);
                let a = u16::from(raw[2 * i + 1]);
                raw[i] = (255 - ((255 - l) * a + 127) / 255) as u8;
            }
            raw.truncate(raw.len() / 2);
            GrayImage::from_raw(w, h, raw)?
        } else {
            source.into_luma8()
        };
        masks.redact(pixels.as_mut(), 1)?;
        if w.max(h) > max_side {
            let scale = f64::from(max_side) / f64::from(w.max(h));
            pixels = imageops::resize(
                &pixels,
                (width * scale).round().max(1.) as u32,
                (height * scale).round().max(1.) as u32,
                FilterType::Triangle,
            );
        }
        Some(Self { pixels, masks })
    }

    pub fn allowed(&self, b: Rect) -> bool {
        self.masks.allows_text(b)
    }
    pub fn thumbnail(self) -> RgbaImage {
        image::DynamicImage::ImageLuma8(self.pixels)
            .thumbnail(760, 760)
            .into_rgba8()
    }
    pub fn codes(&self, attempt: u32) -> Vec<(String, Rect)> {
        let (w, h) = self.pixels.dimensions();
        if w < 15 || h < 15 {
            return Vec::new();
        }
        let search = super::search::Search::new(w, h, !self.masks.is_empty(), attempt);
        let mut result = super::observations::Symbols::default();
        self.detect(&self.pixels, &search, 0, &mut result);
        if result.is_empty()
            && let Some(retry) = search.retry
            && (retry.invert || retry.magnify)
        {
            let mut pixels = if retry.magnify {
                imageops::resize(&self.pixels, w * 2, h * 2, FilterType::Nearest)
            } else {
                self.pixels.clone()
            };
            if retry.invert {
                imageops::invert(&mut pixels);
            }
            self.detect(&pixels, &search, 0, &mut result);
        }
        for (index, tile) in search.tiles.iter().enumerate() {
            let crop = imageops::crop_imm(
                &self.pixels,
                tile.x as u32,
                tile.y as u32,
                tile.width as u32,
                tile.height as u32,
            )
            .to_image();
            self.detect(&crop, &search, index + 1, &mut result);
        }
        result.finish()
    }
    fn detect(
        &self,
        image: &GrayImage,
        search: &super::search::Search,
        tile_id: usize,
        result: &mut super::observations::Symbols,
    ) {
        let (w, h) = image.dimensions();
        let mut prepared =
            rqrr::PreparedImage::prepare_from_greyscale(w as usize, h as usize, |x, y| {
                image.as_raw()[y * w as usize + x]
            });
        for grid in prepared.detect_grids() {
            let p = grid.bounds;
            let x0 = p.iter().map(|p| p.x).min().unwrap_or(0);
            let y0 = p.iter().map(|p| p.y).min().unwrap_or(0);
            let x1 = p.iter().map(|p| p.x).max().unwrap_or(0);
            let y1 = p.iter().map(|p| p.y).max().unwrap_or(0);
            let (w, h) = (f64::from(w), f64::from(h));
            let b = Rect::new(
                f64::from(x0) / w,
                f64::from(y0) / h,
                (f64::from(x1) - f64::from(x0)) / w,
                (f64::from(y1) - f64::from(y0)) / h,
            );
            let (w, h) = (
                f64::from(self.pixels.width()),
                f64::from(self.pixels.height()),
            );
            let b = if tile_id == 0 {
                b
            } else {
                let tile = search.tiles[tile_id - 1];
                Rect::new(
                    (tile.x + b.x * tile.width) / w,
                    (tile.y + b.y * tile.height) / h,
                    b.width * tile.width / w,
                    b.height * tile.height / h,
                )
            };
            if !search.accepts(tile_id, b) {
                continue;
            }
            if self.masks.allows_code(b, self.pixels.dimensions()) {
                result.add(b, grid.decode().ok().map(|(_, value)| value));
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn encode(image: &RgbaImage) -> Vec<u8> {
        let mut png = Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        png.into_inner()
    }
    #[test]
    fn multi_code_preserves_payload_and_screen_position() {
        let text = "图像 混排\nAndThen";
        let code = crate::qr::Artwork::encode(text, 256).unwrap().preview(8);
        let mut canvas =
            RgbaImage::from_pixel(code.width() * 2, code.height(), image::Rgba([255; 4]));
        imageops::overlay(&mut canvas, &code, 0, 0);
        imageops::overlay(&mut canvas, &code, code.width().into(), 0);
        let mut composite = Composite::load(&encode(&canvas), None, 1024).unwrap();
        let codes = composite.codes(0);
        assert_eq!(codes.len(), 2);
        assert!(codes.iter().all(|(value, _)| value == text));
        assert!(codes[0].1.right() < 0.5 && codes[1].1.x > 0.5);
        // Simulate a tiny redaction which a decoder could otherwise correct.
        composite.masks = Exclusions::new((100, 100), vec![Rect::new(25., 50., 1., 1.)]).unwrap();
        assert_eq!(composite.codes(1), vec![codes[1].clone()]);
        assert!(Composite::load(&encode(&canvas), Some(&[7]), 256).is_none());
    }
    #[test]
    fn tile_seam_deduplicates_and_checks_the_original_mask() {
        let code = crate::qr::Artwork::encode("seam", 256).unwrap().preview(3);
        let mut canvas = RgbaImage::from_pixel(3072, 250, image::Rgba([255; 4]));
        imageops::overlay(
            &mut canvas,
            &code,
            1536 - i64::from(code.width() / 2),
            125 - i64::from(code.height() / 2),
        );
        let mut input = Composite::load(&encode(&canvas), None, 3200).unwrap();
        let hits = input.codes(0);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, "seam");
        input.masks = Exclusions::new((1000, 100), vec![Rect::new(500., 50., 1., 1.)]).unwrap();
        assert!(input.codes(0).is_empty());
    }

    #[test]
    fn never_scans_transparent_channels() {
        let mut hidden = crate::qr::Artwork::encode("invisible", 512)
            .unwrap()
            .preview(8);
        for p in hidden.pixels_mut() {
            p.0[3] = 0
        }
        let sample = Composite::load(&encode(&hidden), None, 100).unwrap();
        assert!(sample.pixels.as_raw().iter().all(|&v| v == 255));
        assert!(sample.codes(0).is_empty());
    }
}
