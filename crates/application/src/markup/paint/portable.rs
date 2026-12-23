//! Immutable paint tasks for editing, recognition and export.
mod backdrop;
use super::*;
use andthen_core::canvas::andthen_image_size_valid;
use gestures::{Effect, Input};
use std::io::Cursor;

pub struct Label<'a> {
    pub bytes: &'a [u8],
    pub frame: Rect,
    pub font: f64,
    pub color: Color,
    pub centered: bool,
    pub image: bool,
    pub opacity: f64,
    pub shadow: f64,
}
pub type StampFn = fn(&mut RgbaImage, Label<'_>) -> bool;
pub struct Snapshot {
    frozen: Frozen,
    original: Point,
    crop: Rect,
    frame: Option<Sheet>,
    tile: Option<(Rect, f64)>,
}
#[cfg_attr(test, derive(Clone))]
pub struct Picture {
    pub(crate) source_size: Point,
    pub png: Arc<[u8]>,
    pub original: Option<Arc<[u8]>>,
    pub markup: Option<Arc<[u8]>>,
    pub thumbnail: Arc<[u8]>,
    pub width: u32,
    pub height: u32,
}
/// Decode layers on the worker, then create the undo stack on the UI thread.
pub struct Restored {
    page: Page,
    next: u32,
}
impl Restored {
    pub fn decode(width: u32, height: u32, archive: Option<&[u8]>) -> Option<Self> {
        let size = Point::new(width.into(), height.into());
        if !andthen_image_size_valid(size.x, size.y) {
            return None;
        }
        let canvas = match archive {
            Some(bytes) => archive::decode(bytes, size)?,
            None => Canvas::new(Page {
                sheet: Sheet {
                    original: size,
                    ..Default::default()
                },
                ..Default::default()
            }),
        };
        Some(Self {
            page: canvas.page().clone(),
            next: canvas.next,
        })
    }
    fn into_canvas(self) -> Canvas {
        let mut canvas = Canvas::new(self.page);
        canvas.next = self.next;
        canvas
    }
    pub fn artwork(self, measure: fn(&str, Point, f64, bool) -> Rect) -> Artwork {
        Artwork::new(self.into_canvas(), measure)
    }
}
impl Artwork {
    pub fn tool_name(shape: u8) -> Option<&'static str> {
        tools::NAMES.get(usize::from(shape)).copied()
    }
    pub fn watermark(&self, png: &[u8]) -> bool {
        if watermark_decoder(png).is_none() {
            return false;
        }
        let mut c = self.change();
        if c.unfinished() {
            return false;
        }
        let revision = c.pages.revision();
        c.apply(Action::Watermark, Input::default(), &[], png);
        if c.pages.revision() != revision {
            c.changed();
        }
        true
    }
    pub fn end_wheel(&self) -> bool {
        self.change()
            .apply(Action::EndWheel, Input::default(), &[], &[])
            .0
            == Effect::Redraw
    }
    pub fn annotated(&self) -> bool {
        !self.read().page().marks.is_empty()
    }
    pub fn previewing(&self) -> bool {
        let c = self.read();
        c.draft.is_some() || c.number_hint.is_some() || !c.page().marks.is_empty()
    }
    /// A mutable document never escapes the UI thread. Native measurement
    /// may re-enter, so verify the draft and revision after consulting it.
    pub fn snapshot(&self, preview: bool, cropping: bool) -> Option<Snapshot> {
        let metrics = self.metrics()?;
        let (revision, draft) = {
            let c = self.read();
            (
                c.pages.revision(),
                c.draft.as_ref().map(|d| d.preview.clone()),
            )
        };
        let measured = draft.as_ref().map(|m| self.measure(m));
        let c = self.read();
        if c.pages.revision() != revision
            || !match (draft.as_ref(), &c.draft) {
                (None, None) => true,
                (Some(before), Some(after)) => {
                    before.shape == after.preview.shape
                        && before.token == after.preview.token
                        && Arc::ptr_eq(&before.path, &after.preview.path)
                }
                _ => false,
            }
        {
            return None;
        }
        Snapshot::freeze(&c, &metrics, measured, preview, cropping)
    }
    /// Transparent addition to a cached, committed crop. Moving an existing
    /// layer or applying an effect requires replaying the original instead.
    pub fn preview_tile(&self) -> Option<(Snapshot, Rect)> {
        let (original, crop) = {
            let c = self.read();
            (c.page().sheet.original, c.page().crop())
        };
        let plan = overlay::plan(self, Rect::new(0., 0., crop.width, crop.height))?;
        let tile = plan.tile;
        if !andthen_image_size_valid(tile.width, tile.height) {
            return None;
        }
        Some((
            Snapshot {
                frozen: plan.image?,
                original,
                crop,
                frame: None,
                tile: Some((tile, plan.opacity)),
            },
            tile,
        ))
    }
}
impl Snapshot {
    fn freeze(
        canvas: &Canvas,
        metrics: &[Metrics],
        draft: Option<Metrics>,
        preview: bool,
        cropping: bool,
    ) -> Option<Self> {
        let page = canvas.page();
        let original = page.sheet.original;
        let crop = if cropping { page.full() } else { page.crop() };
        let frame = Rect::new(0., 0., crop.width, crop.height);
        let frozen = if !preview {
            if cropping || canvas.unfinished() {
                return None;
            }
            archive::export(page, metrics, Point::new(crop.width, crop.height), true)?.0
        } else if cropping {
            let full = page.crop_to(crop, metrics);
            Frozen::new(&full, &[], frame)?
        } else if canvas.edit.as_ref().is_some_and(|(i, _)| i.is_some()) {
            text_backdrop(canvas, metrics, frame)?
        } else if let Some(d) = &canvas.draft {
            let mut next = page.clone();
            let mut bounds = metrics.to_vec();
            let mark = Arc::new(d.preview.clone());
            if let Some(k) = d.index {
                let old = next.marks.get_mut(k)?;
                if old.shape.id != mark.shape.id {
                    return None;
                }
                *old = mark;
                *bounds.get_mut(k)? = draft?;
            } else {
                next.marks.push(mark);
                bounds.push(draft?);
            }
            Frozen::new(&next, &bounds, frame)?
        } else if let Some(hint) = &canvas.number_hint {
            let mut next = page.clone();
            next.marks.push(Arc::new(hint.clone()));
            Frozen::new(&next, &[], frame)?
        } else {
            Frozen::new(page, metrics, frame)?
        };
        Some(Self {
            frozen,
            original,
            crop,
            frame: (!cropping && page.sheet.framed && page.sheet.enabled).then_some(page.sheet),
            tile: None,
        })
    }

    pub fn masks(&self) -> &[Rect] {
        self.frozen
            .publication
            .as_deref()
            .map_or(&[], |p| &p.exclusions)
    }

    pub fn paint_tile(&self, draw: StampFn) -> Option<RgbaImage> {
        let (tile, opacity) = self.tile?;
        let mut image = RgbaImage::new(tile.width as u32, tile.height as u32);
        self.frozen
            .paint(&mut Surface::new(&mut image, tile.origin(), draw))?;
        straight(&mut image);
        if opacity < 1. {
            for p in image.pixels_mut() {
                p[3] = (f64::from(p[3]) * opacity).round() as u8;
            }
        }
        Some(image)
    }
}
fn encode(image: &RgbaImage) -> Option<Vec<u8>> {
    let mut buf = Cursor::new(Vec::new());
    image.write_to(&mut buf, image::ImageFormat::Png).ok()?;
    Some(buf.into_inner())
}

/// Encode only straight, visible pixels, without source metadata or layers.
pub fn visible_png(image: &mut RgbaImage) -> Option<Vec<u8>> {
    clear_hidden_rgb(image);
    encode(image)
}

// Keep partial alpha exact in the full-size PNG. Only the thumbnail needs
// premultiplication, and opaque screenshots can skip that pass entirely.
fn clear_hidden_rgb(image: &mut RgbaImage) -> bool {
    let mut has_alpha = false;
    for pixel in image.pixels_mut() {
        has_alpha |= pixel[3] != 255;
        if pixel[3] == 0 {
            pixel.0 = [0; 4];
        }
    }
    has_alpha
}
fn premultiply(image: &mut RgbaImage) {
    for p in image.pixels_mut() {
        let a = u16::from(p[3]);
        if a != 255 {
            for c in &mut p.0[..3] {
                *c = ((u16::from(*c) * a + 127) / 255) as u8;
            }
        }
    }
}
fn straight(image: &mut RgbaImage) {
    for p in image.pixels_mut() {
        let a = u16::from(p[3]);
        if a == 0 {
            p.0 = [0; 4];
        } else if a != 255 {
            for c in &mut p.0[..3] {
                *c = ((u16::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}

fn watermark_decoder(png: &[u8]) -> Option<impl image::ImageDecoder + '_> {
    let mut reader = image::ImageReader::with_format(Cursor::new(png), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(32768);
    limits.max_image_height = Some(32768);
    limits.max_alloc = Some(400_000_000);
    reader.limits(limits);
    let decoder = reader.into_decoder().ok()?;
    let (w, h) = image::ImageDecoder::dimensions(&decoder);
    andthen_image_size_valid(w.into(), h.into()).then_some(decoder)
}

// The shared painter scales the premultiplied watermark directly into the
// target. A large, partially clipped stamp never allocates a second canvas.
pub(super) fn watermark(image: &mut RgbaImage, label: Label<'_>) -> Option<()> {
    let mut source = image::DynamicImage::from_decoder(watermark_decoder(label.bytes)?)
        .ok()?
        .into_rgba8();
    premultiply(&mut source);
    let (w, h) = source.dimensions();
    let (width, height) = image.dimensions();
    let r = label.frame;
    if r.width <= 0. || r.height <= 0. {
        return Some(());
    }
    let transform = sk::Transform::from_row(
        (r.width / f64::from(w)) as f32,
        0.,
        0.,
        (r.height / f64::from(h)) as f32,
        r.x as f32,
        (f64::from(height) - r.top()) as f32,
    );
    let paint = sk::PixmapPaint {
        opacity: label.opacity as f32,
        quality: sk::FilterQuality::Bilinear,
        ..Default::default()
    };
    sk::PixmapMut::from_bytes(image.as_mut(), width, height)?.draw_pixmap(
        0,
        0,
        sk::PixmapRef::from_bytes(source.as_ref(), w, h)?,
        &paint,
        transform,
        None,
    );
    Some(())
}
impl Snapshot {
    pub fn paint(&self, image: &mut RgbaImage, draw: StampFn) -> bool {
        if self.tile.is_some()
            || !andthen_image_size_valid(self.original.x, self.original.y)
            || self.original != Point::new(image.width().into(), image.height().into())
            || !andthen_core::canvas::andthen_crop_valid(self.original, self.crop)
        {
            return false;
        }
        if self.original.x != self.crop.width || self.original.y != self.crop.height {
            *image = image::imageops::crop_imm(
                &*image,
                self.crop.x as u32,
                (self.original.y - self.crop.top()) as u32,
                self.crop.width as u32,
                self.crop.height as u32,
            )
            .to_image();
        }
        if !self.frozen.layers.is_empty() {
            let alpha = image.pixels().any(|p| p[3] != 255);
            if alpha {
                premultiply(image);
            }
            let painted = self
                .frozen
                .paint(&mut Surface::new(image, Point::default(), draw));
            if alpha {
                straight(image);
            }
            if painted.is_none() {
                return false;
            }
        }
        if let Some(style) = self.frame {
            let Some(out) = backdrop::render(image, style) else {
                return false;
            };
            *image = out;
        }
        true
    }
    /// Pin updates need neither a second encoded original nor a thumbnail.
    pub fn composite(
        &self,
        mut image: RgbaImage,
        draw: StampFn,
    ) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
        let archive = self.frozen.publication.as_deref()?.archive()?;
        if !self.paint(&mut image, draw) {
            return None;
        }
        Some((
            visible_png(&mut image)?,
            (!archive.is_empty()).then(|| archive.to_vec()),
        ))
    }
    pub fn export(&self, mut image: RgbaImage, draw: StampFn) -> Option<Picture> {
        let archive = self.frozen.publication.as_deref()?.archive()?;
        let markup = (!archive.is_empty()).then(|| Arc::from(archive));
        let original = if markup.is_some() {
            Some(encode(&image)?.into())
        } else {
            None
        };
        if !self.paint(&mut image, draw) {
            return None;
        }
        let (width, height) = image.dimensions();
        let has_alpha = clear_hidden_rgb(&mut image);
        let png: Arc<[u8]> = encode(&image)?.into();
        let thumbnail = if width.max(height) <= 440 {
            png.clone()
        } else {
            let scale = 440. / f64::from(width.max(height));
            let dim = |v: u32| ((f64::from(v) * scale).round() as u32).max(1);
            if has_alpha {
                premultiply(&mut image);
            }
            let mut thumb = image::imageops::thumbnail(&image, dim(width), dim(height));
            if has_alpha {
                straight(&mut thumb);
            }
            encode(&thumb)?.into()
        };
        Some(Picture {
            source_size: self.original,
            png,
            original,
            markup,
            thumbnail,
            width,
            height,
        })
    }
}
impl Picture {
    pub(crate) fn labels(&self) -> Option<Vec<String>> {
        let size = Point::new(self.width.into(), self.height.into());
        catalog_labels(self.markup.as_deref(), size, self.source_size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measured(_: &str, p: Point, _: f64, _: bool) -> Rect {
        Rect::new(p.x, p.y - 18., 42., 18.)
    }
    fn artwork() -> Artwork {
        Restored::decode(160, 90, None).unwrap().artwork(measured)
    }
    fn command(doc: &Artwork, op: &str, field: &str) {
        let input = crate::markup::PointerLayout::new(doc.clone(), Default::default());
        assert_eq!(
            input.command(op, field, "", 0.),
            crate::markup::Update::Redraw
        );
    }
    fn gesture(doc: &Artwork, action: Action, point: Point, time: f64) -> Effect {
        let metrics = doc.metrics().unwrap();
        let mut c = doc.change();
        let input = Input {
            tool: c.tools.tool,
            style: c.ink(),
            point,
            time,
            clicks: 1,
            scale: 1.,
            ..Default::default()
        };
        c.pointer_event(action, input, &metrics)
    }
    fn layout(doc: &Artwork, id: u64, size: Point) -> viewport::Scene {
        let ticket = viewport::prepare(doc, id, size, 1., 1, false).unwrap();
        if ticket != 0 {
            assert!(viewport::displayed(id, ticket));
        }
        viewport::snapshot(id).unwrap()
    }
    fn crop(doc: &Artwork, id: u64, size: Point) {
        use viewport::Crop;
        layout(doc, id, size);
        assert!(viewport::begin_crop(id, doc));
        let scene = layout(doc, id, size);
        let [x, y, _, _] = scene.output;
        let at = |a, b| Point::new(f64::from(x) + a, f64::from(y) + b);
        viewport::adjust_crop(id, Crop::Down(at(20., 18.)));
        assert_eq!(
            viewport::adjust_crop(id, Crop::Up(at(130., 70.))),
            Some(true)
        );
        assert!(matches!(
            viewport::finish_crop(id, doc, |_| true),
            viewport::CropStatus::Committed
        ));
    }

    fn blank() -> RgbaImage {
        RgbaImage::from_pixel(160, 90, image::Rgba([0, 210, 78, 255]))
    }

    #[test]
    fn only_committed_frames_export_a_thumbnail_within_the_catalog_size() {
        let doc = Restored::decode(300, 600, None).unwrap().artwork(measured);
        let image = RgbaImage::new(300, 600);
        let preview = doc.snapshot(true, false).unwrap();
        assert!(preview.export(image.clone(), |_, _| false).is_none());
        let picture = doc
            .snapshot(false, false)
            .unwrap()
            .export(image, |_, _| false)
            .unwrap();
        let thumb = image::load_from_memory(&picture.thumbnail).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (220, 440));
        assert!(picture.original.is_none() && picture.markup.is_none());
        assert!(picture.labels().unwrap().is_empty());
    }

    #[test]
    fn visible_png_discards_embedded_source_metadata_and_hidden_rgb() {
        let mut source = Vec::new();
        let mut encoder = png::Encoder::new(&mut source, 2, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder
            .add_text_chunk("Source".into(), "private-origin".into())
            .unwrap();
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[91, 72, 3, 0, 99, 111, 205, 1])
            .unwrap();
        let mut pixels = image::load_from_memory(&source).unwrap().into_rgba8();
        let png = visible_png(&mut pixels).unwrap();
        let marker = b"private-origin";
        assert!(source.windows(marker.len()).any(|w| w == marker));
        assert!(!png.windows(marker.len()).any(|w| w == marker));
        let visible = image::load_from_memory(&png).unwrap().into_rgba8();
        assert_eq!(visible.as_raw(), &[0, 0, 0, 0, 99, 111, 205, 1]);
    }

    #[test]
    fn only_the_editable_original_keeps_hidden_rgb() {
        let seal = crate::input::archive::encode_seal(&[Rect::new(0.5, 0., 0.5, 1.)]).unwrap();
        let frame = Restored::decode(880, 4, Some(&seal))
            .unwrap()
            .artwork(measured)
            .snapshot(false, false)
            .unwrap();
        let mut raw = RgbaImage::from_pixel(880, 4, image::Rgba([91, 52, 108, 0]));
        raw.put_pixel(0, 0, image::Rgba([255, 127, 83, 1]));
        raw.put_pixel(2, 0, image::Rgba([255; 4]));
        let picture = frame.export(raw.clone(), |_, _| false).unwrap();
        let decode = |png: &[u8]| image::load_from_memory(png).unwrap().to_rgba8();
        assert_eq!(decode(picture.original.as_deref().unwrap()), raw);
        let full = decode(&picture.png);
        assert_eq!(full.get_pixel(0, 0), raw.get_pixel(0, 0));
        assert_eq!(full.get_pixel(1, 0).0, [0; 4]);
        assert_eq!(decode(&frame.composite(raw, |_, _| false).unwrap().0), full);
        let thumb = decode(&picture.thumbnail);
        assert_eq!(thumb.get_pixel(0, 0).0, [0; 4]);
        assert_eq!(thumb.get_pixel(1, 0).0, [255, 255, 255, 64]);
        assert_eq!(thumb.get_pixel(2, 0).0, [0; 4]);
    }

    #[test]
    fn portable_capture_preserves_its_original_and_burns_in_the_mask() {
        let document = artwork();
        command(&document, "tool", "实色遮挡");
        gesture(&document, Action::Press, Point::new(12., 12.), 0.);
        gesture(&document, Action::Move, Point::new(70., 45.), 0.05);
        assert!(document.snapshot(false, false).is_none());
        gesture(&document, Action::End, Point::new(70., 45.), 0.1);

        let frame = document.snapshot(false, false).unwrap();
        command(&document, "undo", "");
        assert!(!document.annotated());
        let picture = frame.export(blank(), |_, _| false).unwrap();
        assert!(Arc::ptr_eq(&picture.thumbnail, &picture.png));
        let original = image::load_from_memory(&picture.original.unwrap())
            .unwrap()
            .to_rgba8();
        assert_eq!(original, blank());
        let output = image::load_from_memory(&picture.png).unwrap().to_rgba8();
        assert_ne!(output.get_pixel(24, 60), original.get_pixel(24, 60));
        assert_eq!(output.get_pixel(24, 10), original.get_pixel(24, 10));
        let masks = crate::markup::recognition_masks(picture.markup.as_deref(), 160, 90).unwrap();
        assert_eq!(masks.len(), 1);
        command(&document, "redo", "");
        assert!(document.annotated());
    }

    #[test]
    fn resizing_a_frozen_region_projects_mask_history_and_pixels_together() {
        use andthen_core::graphics::desktop::Raster;
        let screen = [Raster {
            frame: Rect::new(-300., -180., 300., 180.),
            width: 300.,
            height: 180.,
            scale: 1.,
        }];
        let old = Rect::new(-200., -150., 160., 90.);
        let next = Rect::new(-180., -140., 120., 64.);
        let size = Point::new(120., 64.);
        let doc = artwork();
        command(&doc, "tool", "实色遮挡");
        gesture(&doc, Action::Press, Point::new(50., 30.), 0.);
        gesture(&doc, Action::Move, Point::new(70., 45.), 0.05);
        assert!(!crate::markup::mounted::region(
            &mut doc.change(),
            &screen,
            old,
            next,
            size
        ));
        gesture(&doc, Action::End, Point::new(70., 45.), 0.1);
        let before = doc.edit_state().0;
        assert!(!crate::markup::mounted::region(
            &mut doc.change(),
            &screen,
            old,
            next,
            Point::new(119., 64.)
        ));
        assert_eq!(doc.edit_state().0, before);
        command(&doc, "undo", "");
        assert!(!doc.annotated());
        assert!(crate::markup::mounted::region(
            &mut doc.change(),
            &screen,
            old,
            next,
            size
        ));
        command(&doc, "redo", "");
        let input = image::imageops::crop_imm(&blank(), 20, 16, 120, 64).to_image();
        let picture = doc
            .snapshot(false, false)
            .unwrap()
            .export(input.clone(), |_, _| false)
            .unwrap();
        let output = image::load_from_memory(&picture.png).unwrap().to_rgba8();
        assert_ne!(output.get_pixel(40, 37), input.get_pixel(40, 37));
        assert_eq!(output.get_pixel(60, 27), input.get_pixel(60, 27));
        let masks = crate::markup::recognition_masks(picture.markup.as_deref(), 120, 64).unwrap();
        assert_eq!(masks.len(), 1);
        assert!(crate::markup::mounted::region(
            &mut doc.change(),
            &screen,
            next,
            old,
            Point::new(160., 90.)
        ));
        let mut restored = blank();
        assert!(
            doc.snapshot(false, false)
                .unwrap()
                .paint(&mut restored, |_, _| false)
        );
        assert_ne!(restored.get_pixel(60, 52), blank().get_pixel(60, 52));
        command(&doc, "undo", "");
        assert!(!doc.annotated());
    }

    #[test]
    fn reopening_and_recropping_maintains_both_editable_and_flattened_mask_coordinates() {
        use crate::pages::delivery::media::Output;
        let flatten =
            |p: &Picture| Output::flattened(p.png.to_vec(), p.markup.as_deref(), p.width, p.height);
        let document = artwork();
        command(&document, "tool", "实色遮挡");
        gesture(&document, Action::Press, Point::new(50., 30.), 0.);
        gesture(&document, Action::Move, Point::new(70., 45.), 0.05);
        gesture(&document, Action::End, Point::new(70., 45.), 0.1);
        let layer = document
            .snapshot(false, false)
            .unwrap()
            .export(blank(), |_, _| false)
            .unwrap();
        let copy = flatten(&layer).unwrap();
        assert!(copy.base.is_none());
        assert!(copy.original.is_none() && copy.revision.is_none());
        crate::input::archive::validate_seal(copy.markup.as_deref().unwrap()).unwrap();
        let flat = image::load_from_memory(&copy.composite).unwrap().to_rgba8();
        for (marks, source) in [
            (layer.markup.as_deref(), blank()),
            (copy.markup.as_deref(), flat),
        ] {
            let doc = Restored::decode(160, 90, marks).unwrap().artwork(measured);
            crop(&doc, 51, Point::new(970., 540.));
            viewport::release(51);
            let mut picture = doc
                .snapshot(false, false)
                .unwrap()
                .export(source.clone(), |_, _| false)
                .unwrap();
            assert_eq!((picture.width, picture.height), (110, 52));
            assert_eq!(
                image::load_from_memory(picture.original.as_ref().unwrap())
                    .unwrap()
                    .to_rgba8(),
                source
            );
            let output = image::load_from_memory(&picture.png).unwrap().to_rgba8();
            assert_ne!(output.get_pixel(40, 34), blank().get_pixel(40, 34));
            let masks =
                crate::markup::recognition_masks(picture.markup.as_deref(), 110, 52).unwrap();
            assert_eq!(masks.len(), 1);
            assert!(masks[0].contains(Point::new(40., 18.)), "{:?}", masks[0]);
            assert!(!masks[0].contains(Point::new(60., 38.)));
            picture.markup = Some(Arc::from(&b"not an archive"[..]));
            assert!(picture.labels().is_none());
            assert!(flatten(&picture).is_none());
        }
    }

    #[test]
    fn inline_draft_cannot_publish_until_the_editor_commits_the_label() {
        let document = artwork();
        command(&document, "tool", "文字");
        assert!(matches!(
            gesture(&document, Action::Press, Point::new(152., 8.), 0.),
            Effect::Text
        ));
        assert!(document.snapshot(false, false).is_none());
        let (label, _) = crate::markup::label::Label::open(&document).unwrap();
        let start = label.fitted_anchor(Point::new(42., 18.));
        assert_eq!(start, Point::new(118., 18.));
        assert_eq!(
            label.resolve(Some(("中文", start))),
            crate::markup::label::Resolution::Closed
        );
        let picture = document
            .snapshot(false, false)
            .unwrap()
            .export(blank(), |_, label| label.bytes == "中文".as_bytes())
            .unwrap();
        assert_eq!(picture.labels().unwrap(), ["中文"]);
    }

    #[test]
    fn cropped_canvas_uses_original_pixels_and_same_archive_projection_after_zoom() {
        let document = artwork();
        let size = Point::new(970., 540.);
        crop(&document, 52, size);
        assert!(viewport::decorate(
            &mut document.change(),
            "padding",
            "24",
            0.
        ));
        assert_eq!(layout(&document, 52, size).size, "158 × 100");
        assert!(viewport::control(52, viewport::ZOOM, 1.5, Point::default()));
        assert_eq!(layout(&document, 52, size).scale, 1.5);
        viewport::release(52);
        let frame = document.snapshot(false, false).unwrap();
        let picture = frame.export(blank(), |_, _| false).unwrap();
        assert_eq!((picture.width, picture.height), (158, 100));
        assert!(picture.labels().is_some());
        assert_eq!(
            image::load_from_memory(&picture.original.unwrap())
                .unwrap()
                .to_rgba8(),
            blank()
        );
        command(&document, "undo", "");
        let picture = document
            .snapshot(false, false)
            .unwrap()
            .export(blank(), |_, _| false)
            .unwrap();
        assert_eq!((picture.width, picture.height), (110, 52));
    }
}
