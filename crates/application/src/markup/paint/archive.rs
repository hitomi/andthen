//! One immutable export lease supplies pixels, the editable archive and Vision's
//! exclusion geometry. Borrow original paths, strings and watermark bytes until
//! the background worker actually needs to encode them. Detection never does.
use super::*;
use andthen_core::canvas::{
    Composite, andthen_canvas_size, andthen_composite_plan, andthen_image_size_valid,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
use std::sync::OnceLock;

pub(super) struct Publication {
    editable: Page,
    labels: Vec<Rect>,
    pub(super) exclusions: Vec<Rect>,
    encoded: OnceLock<Option<Vec<u8>>>,
}

impl Publication {
    fn build(page: &Page, metrics: &[Metrics], frame: Rect, plan: Composite) -> Self {
        let mut editable = Page {
            sheet: page.sheet,
            ..Default::default()
        };
        let mut exclusions = Vec::new();
        let mut labels = Vec::new();
        for (mark, bounds) in page.marks.iter().zip(metrics) {
            if !plan.retain_hidden && !mark.reaches(*bounds, frame) {
                continue;
            }
            editable.marks.push(mark.clone());
            match mark.shape.tool {
                MASK | BLUR | MOSAIC => exclusions.push(mark.stroke().bounds(&mark.path)),
                TEXT | NUMBER => labels.push(bounds.content),
                _ => {}
            }
        }
        // A temporary desktop resize can move inherited rectangles outside
        // [0,1]. Never export stale screen coordinates. A reversible crop
        // keeps the entire original's normalized exclusions for expansion.
        let unit = Rect::new(0., 0., 1., 1.);
        editable.masks = page
            .masks
            .iter()
            .filter_map(|r| {
                if plan.retain_hidden {
                    Some(*r)
                } else {
                    r.intersection(unit)
                }
            })
            .collect();
        let first = exclusions.len();
        exclusions.extend_from_slice(&editable.masks);
        if !exclusions.is_empty() {
            let end = exclusions.len();
            exclusions.extend_from_slice(&labels);
            let sheet = page.sheet;
            let size = Point::new(frame.width, frame.height);
            let canvas = if plan.apply_frame {
                andthen_canvas_size(size, sheet.style.padding, sheet.style.ratio)
            } else {
                size
            };
            let n = Projection {
                original: sheet.original,
                crop: page.crop(),
                canvas,
                offset: decoration::offset(canvas, size),
                layout_valid: true,
            }
            .project(&mut exclusions, first, end);
            exclusions.truncate(n);
        }
        Self {
            editable,
            labels,
            exclusions,
            encoded: OnceLock::new(),
        }
    }

    pub(super) fn archive(&self) -> Option<&[u8]> {
        self.encoded
            .get_or_init(|| encode(&self.editable, &self.labels))
            .as_deref()
    }
}

// Existing archives use Foundation's nested arrays for CGPoint, CGSize and
// CGRect, and binary Data for PNG. Coding keys deliberately omit mask origins,
// gesture state, transient identifiers and host coordinates.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Document<'a> {
    version: u8,
    marks: Vec<Layer<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    beauty: Option<Decoration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    framed_source_size: Option<[f64; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    crop: Option<Crop>,
    sealed_masks: Vec<[[f64; 2]; 2]>,
    // Crop-local ink extents from the same frame that painted each label.
    // Never guess the width of fallback glyphs on another platform.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    label_bounds: Vec<[[f64; 2]; 2]>,
}
// Do not flatten a serde map here. PropertyListEncoder models optional
// dictionary entries as absent or unwrapped values, not tagged variants.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Decoration {
    background: Color,
    gradient: bool,
    second: Color,
    radius: f64,
    padding: f64,
    shadow: f64,
    ratio: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    edge_style: Option<String>,
}
impl From<Sheet> for Decoration {
    fn from(sheet: Sheet) -> Self {
        let Backdrop {
            background,
            gradient,
            second,
            radius,
            padding,
            shadow,
            ratio,
        } = sheet.style;
        Self {
            background,
            gradient,
            second,
            radius,
            padding,
            shadow,
            ratio,
            edge_style: sheet.window.then(|| String::from("window")),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Crop {
    original_size: [f64; 2],
    rect: [[f64; 2]; 2],
}
#[derive(Serialize, Deserialize)]
struct Layer<'a> {
    id: String,
    tool: Cow<'a, str>,
    start: [f64; 2],
    end: [f64; 2],
    #[serde(serialize_with = "path", deserialize_with = "load_path")]
    points: Cow<'a, [Point]>,
    text: Cow<'a, str>,
    style: StrokeStyle,
    #[serde(skip_serializing_if = "Option::is_none")]
    watermark: Option<Cow<'a, serde_bytes::Bytes>>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StrokeStyle {
    color: Color,
    width: f64,
    font_size: f64,
    strength: f64,
    magnification: f64,
    opacity: f64,
    dashed: bool,
    double_arrow: bool,
}

fn rect(r: Rect) -> [[f64; 2]; 2] {
    [[r.x, r.y], [r.width, r.height]]
}
fn point(p: Point) -> [f64; 2] {
    [p.x, p.y]
}
fn path<S: Serializer>(data: &[Point], s: S) -> Result<S::Ok, S::Error> {
    s.collect_seq(data.iter().copied().map(point))
}

use super::super::tools::NAMES as TOOLS;

fn load_path<'de, 'a, D: Deserializer<'de>>(de: D) -> Result<Cow<'a, [Point]>, D::Error> {
    let p = Vec::<[f64; 2]>::deserialize(de)?;
    Ok(Cow::Owned(
        p.into_iter().map(|[x, y]| Point::new(x, y)).collect(),
    ))
}

pub(super) fn decode(bytes: &[u8], original: Point) -> Option<Canvas> {
    decode_document(plist::from_bytes(bytes).ok()?, original)
}

mod index;
pub(crate) use index::reserved_masks;
pub use index::{catalog_labels, flattened, recognition_masks};
fn decode_document(document: Document<'_>, original: Point) -> Option<Canvas> {
    use andthen_core::canvas::andthen_crop_valid;
    let Document {
        version,
        marks,
        beauty,
        framed_source_size,
        crop,
        sealed_masks,
        label_bounds: _,
    } = document;
    let mut sheet = Sheet {
        original,
        ..Default::default()
    };
    let bounds = |[[x, y], [w, h]]: [[f64; 2]; 2]| Rect::new(x, y, w, h);
    if version != if crop.is_some() { 2 } else { 1 } {
        return None;
    }
    if let Some(crop) = crop {
        sheet.crop = bounds(crop.rect);
        if crop.original_size != point(original) || !andthen_crop_valid(original, sheet.crop) {
            return None;
        }
        sheet.cropped = true;
    }
    if let Some(Decoration {
        background,
        gradient,
        second,
        radius,
        padding,
        shadow,
        ratio,
        edge_style,
    }) = beauty
    {
        sheet.enabled = true;
        sheet.window = match edge_style.as_deref() {
            None => false,
            Some("window") => true,
            _ => return None,
        };
        sheet.style = Backdrop {
            background,
            gradient,
            second,
            radius,
            padding,
            shadow,
            ratio,
        };
        if !presets::Style::from_sheet(sheet).valid() {
            return None;
        }
    }
    if let Some([x, y]) = framed_source_size {
        sheet.source = Point::new(x, y);
        let source = if sheet.cropped {
            Point::new(sheet.crop.width, sheet.crop.height)
        } else {
            original
        };
        let size = andthen_canvas_size(source, sheet.style.padding, sheet.style.ratio);
        if !sheet.enabled || sheet.source != source || !andthen_image_size_valid(size.x, size.y) {
            return None;
        }
        sheet.framed = true;
    }
    let mut masks = Vec::with_capacity(sealed_masks.len());
    for entry in sealed_masks {
        let r = bounds(entry);
        if !(r.width > 0.
            && r.height > 0.
            && r.x >= -1e-9
            && r.y >= -1e-9
            && r.right() <= 1. + 1e-9
            && r.top() <= 1. + 1e-9)
        {
            return None;
        }
        masks.push(r);
    }
    let mut canvas = Canvas::new(Page {
        sheet,
        masks,
        marks: Vec::with_capacity(marks.len()),
    });
    for m in marks {
        let s = m.style;
        if ![s.color.red, s.color.green, s.color.blue]
            .iter()
            .all(|x| x.is_finite())
        {
            return None;
        }
        let next = Mark {
            token: token(),
            shape: Shape {
                id: *Uuid::parse_str(&m.id).ok()?.as_bytes(),
                tool: TOOLS.iter().position(|tool| *tool == m.tool)? as u8,
                start: Point::new(m.start[0], m.start[1]),
                end: Point::new(m.end[0], m.end[1]),
                style: Ink {
                    color: s.color,
                    width: s.width,
                    font: s.font_size,
                    strength: s.strength,
                    magnification: s.magnification,
                    opacity: s.opacity,
                    dashed: s.dashed,
                    double_arrow: s.double_arrow,
                    ..Default::default()
                },
                ..Default::default()
            },
            path: Arc::new(m.points.into_owned()),
            text: m.text.into_owned().into(),
            watermark: m.watermark.map(|v| v.into_owned().into_vec().into()),
        };
        if !next
            .stroke()
            .valid(&next.path, s.opacity, next.watermark.is_some())
        {
            return None;
        }
        canvas.import(next);
    }
    Some(canvas)
}

impl Artwork {
    /// Restore one editable document against a validated full-size source.
    pub fn restore(
        original: Point,
        bytes: Option<&[u8]>,
        measure: impl Fn(&str, Point, f64, bool) -> Rect + 'static,
    ) -> Option<Self> {
        if !andthen_image_size_valid(original.x, original.y) {
            return None;
        }
        let canvas = match bytes {
            Some(bytes) => decode(bytes, original)?,
            None => Canvas::new(Page {
                sheet: Sheet {
                    original,
                    ..Default::default()
                },
                ..Default::default()
            }),
        };
        Some(Artwork::new(canvas, measure))
    }
}

fn encode(doc: &Page, labels: &[Rect]) -> Option<Vec<u8>> {
    let sheet = doc.sheet;
    if doc.marks.is_empty() && !sheet.enabled && !sheet.cropped && doc.masks.is_empty() {
        return Some(Vec::new());
    }
    let mut marks = Vec::with_capacity(doc.marks.len());
    for m in &doc.marks {
        let s = m.shape.style;
        marks.push(Layer {
            id: Uuid::from_bytes(m.shape.id)
                .to_string()
                .to_ascii_uppercase(),
            tool: Cow::Borrowed(*TOOLS.get(m.shape.tool as usize)?),
            start: point(m.shape.start),
            end: point(m.shape.end),
            points: Cow::Borrowed(&m.path),
            text: Cow::Borrowed(&m.text),
            style: StrokeStyle {
                color: s.color,
                width: s.width,
                font_size: s.font,
                strength: s.strength,
                magnification: s.magnification,
                opacity: s.opacity,
                dashed: s.dashed,
                double_arrow: s.double_arrow,
            },
            watermark: m
                .watermark
                .as_deref()
                .map(|b| Cow::Borrowed(serde_bytes::Bytes::new(b))),
        });
    }
    let wire = Document {
        version: if sheet.cropped { 2 } else { 1 },
        marks,
        beauty: sheet.enabled.then(|| Decoration::from(sheet)),
        framed_source_size: sheet.framed.then(|| point(sheet.source)),
        crop: sheet.cropped.then(|| Crop {
            original_size: point(sheet.original),
            rect: rect(sheet.crop),
        }),
        label_bounds: labels.iter().copied().map(rect).collect(),
        sealed_masks: doc.masks.iter().copied().map(rect).collect(),
    };
    let mut bytes = Vec::new();
    plist::to_writer_binary(&mut bytes, &wire).ok()?;
    Some(bytes)
}

pub(super) fn export(
    page: &Page,
    metrics: &[Metrics],
    size: Point,
    png: bool,
) -> Option<(Frozen, Composite)> {
    let crop = page.crop();
    let sheet = page.sheet;
    if metrics.len() != page.marks.len()
        || !andthen_image_size_valid(size.x, size.y)
        || crop.width != size.x
        || crop.height != size.y
        || (sheet.framed && (!sheet.enabled || sheet.source != size))
    {
        return None;
    }
    let frame = Rect::new(0., 0., size.x, size.y);
    let mut paint = Frozen::new(page, metrics, frame)?;
    let composite = andthen_composite_plan(paint.layers.len(), sheet.cropped, sheet.framed, png);
    let publication = Publication::build(page, metrics, frame, composite);
    paint.publication = Some(Box::new(publication));
    Some((paint, composite))
}

impl Frozen {
    /// Only the export worker can prepare an editable archive. Synchronous
    /// publication never serializes large paths or substitutes missing masks
    /// if sealing failed. A valid unedited original has a zero-length archive.
    pub fn sealed_markup(&self) -> Option<&[u8]> {
        self.publication.as_ref()?.encoded.get()?.as_deref()
    }
}

#[cfg(test)]
fn seal(frame: &Frozen) -> bool {
    frame
        .publication
        .as_deref()
        .and_then(Publication::archive)
        .is_some()
}

#[cfg(test)]
mod tests {
    use super::super::tests::{doc, mark};
    use super::*;
    use plist::Dictionary;

    #[test]
    fn publication_requires_a_sealed_export_and_keeps_empty_distinct_from_failure() {
        let mut page = doc(Vec::new());
        let size = Point::new(80., 50.);
        page.sheet.original = size;
        let preview = Frozen::new(&page, &[], Rect::new(0., 0., size.x, size.y)).unwrap();
        assert!(!seal(&preview));
        assert!(preview.sealed_markup().is_none());
        // An unsupported mark must not become the same output as a valid
        // unedited frame when serialization fails.
        let (mut invalid, _) = export(&page, &[], size, true).unwrap();
        invalid
            .publication
            .as_mut()
            .unwrap()
            .editable
            .marks
            .push(mark(u8::MAX, (0., 0.), (1., 1.)));
        assert!(!seal(&invalid));
        assert!(invalid.sealed_markup().is_none());
        assert!(crate::capture::delivery::Rendered::sealed(&[1], &[2], &invalid).is_none());
        let (plain, _) = export(&page, &[], size, true).unwrap();
        assert!(plain.sealed_markup().is_none());
        assert!(seal(&plain));
        assert_eq!(plain.sealed_markup(), Some(&[][..]));
        page.masks.push(Rect::new(0., 0., 0.5, 0.5));
        let (frozen, _) = export(&page, &[], size, true).unwrap();
        page.masks.clear();
        let sealed = std::thread::spawn(move || {
            assert!(seal(&frozen));
            frozen
        })
        .join()
        .unwrap();
        let bytes = sealed.sealed_markup().unwrap();
        assert!(!bytes.is_empty());
        assert_eq!(recognition_masks(Some(bytes), 80, 50).unwrap().len(), 1);
        assert!(seal(&sealed));
        assert_eq!(sealed.sealed_markup().unwrap().as_ptr(), bytes.as_ptr());
    }

    #[test]
    fn recognition_exclusions_follow_the_stored_crop_and_reject_wrong_dimensions() {
        let mut page = doc(vec![mark(BLUR, (12., 4.), (23., 11.))]);
        page.sheet.original = Point::new(160., 120.);
        page.sheet.cropped = true;
        page.sheet.crop = Rect::new(8., 15., 100., 60.);
        page.masks.push(Rect::new(0.25, 0.5, 0.25, 0.25));
        let bytes = encode(&page, &[]).unwrap();
        assert_eq!(
            recognition_masks(Some(&bytes), 100, 60),
            Some(vec![
                Rect::new(12., 4., 11., 7.),
                Rect::new(32., 15., 40., 30.)
            ])
        );
        assert_eq!(recognition_masks(Some(&bytes), 160, 120), None);
        assert_eq!(recognition_masks(Some(b"bad"), 100, 60), None);
        assert_eq!(recognition_masks(None, 100, 60), Some(vec![]));
    }
    #[test]
    fn index_and_copy_use_the_same_glyph_extents_as_the_saved_frame() {
        let text = |x, label: &str| {
            let mut layer = mark(TEXT, (x, 25.), (x, 25.));
            Arc::make_mut(&mut layer).text = label.into();
            layer
        };
        let mut page = doc(vec![text(4., "保密"), text(42., "可见"), text(93., "越界")]);
        page.sheet.original = Point::new(160., 120.);
        page.sheet.cropped = true;
        page.sheet.crop = Rect::new(10., 20., 100., 60.);
        // Inherited mask crosses the right edge of the first label.
        page.masks.push(Rect::new(0.1875, 0.625, 0.1, 0.125));
        let metrics = [4., 42., 93.].map(|x| Metrics {
            content: Rect::new(x, 10., 21., 16.),
            ..Default::default()
        });
        let size = Point::new(100., 60.);
        let (frame, _) = export(&page, &metrics, size, true).unwrap();
        let doc = frame.publication.unwrap();
        let bytes = doc.archive().unwrap();
        assert_eq!(
            catalog_labels(Some(bytes), size, page.sheet.original).unwrap(),
            ["可见"]
        );
        assert_eq!(catalog_labels(Some(bytes), size, size), None);
        let pixels = recognition_masks(Some(bytes), 100, 60).unwrap();
        assert_eq!(pixels, doc.exclusions);
        assert_eq!(pixels.last(), Some(&metrics[0].content));
        let seal = flattened(bytes, 100, 60).unwrap();
        crate::input::archive::validate_seal(&seal).unwrap();
        assert!(catalog_labels(Some(&seal), size, size).unwrap().is_empty());
        assert!(
            recognition_masks(Some(&seal), 100, 60)
                .unwrap()
                .iter()
                .any(|m| m.encloses(metrics[0].content))
        );
        let no_metrics = encode(&page, &[]).unwrap();
        assert!(
            catalog_labels(Some(&no_metrics), size, page.sheet.original)
                .unwrap()
                .is_empty()
        );
        assert!(
            recognition_masks(Some(&no_metrics), 100, 60)
                .unwrap()
                .contains(&Rect::new(0., 0., 100., 60.))
        );
    }

    #[test]
    fn unframed_selection_discards_displaced_marks_and_clips_inherited_masks() {
        let mut hidden = mark(TEXT, (180., 12.), (180., 12.));
        Arc::make_mut(&mut hidden).text = "Hidden".into();
        let mut page = doc(vec![hidden]);
        page.masks.push(Rect::new(0.95, -0.1, 0.25, 0.5));
        let metrics = [Metrics {
            content: Rect::new(160., 3., 20., 18.),
            ..Default::default()
        }];
        let (frame, plan) = export(&page, &metrics, page.sheet.original, true).unwrap();
        assert!(plan.reuse_original);
        assert!(!plan.draw_annotations);
        let data = frame.publication.unwrap();
        assert!(data.encoded.get().is_none());
        assert!(data.editable.marks.is_empty());
        assert_eq!(data.editable.masks[0].top(), 0.4);
        assert_eq!(data.editable.masks[0].right(), 1.);
        let plist: Dictionary = plist::from_bytes(data.archive().unwrap()).unwrap();
        assert_eq!(plist["version"].as_unsigned_integer(), Some(1));
        assert!(plist["marks"].as_array().unwrap().is_empty());
        assert!(!plist.contains_key("crop"));
    }

    #[test]
    fn editable_crop_keeps_watermark_and_order_but_ocr_only_gets_visible_exclusions() {
        let mut logo = mark(WATERMARK, (120., 12.), (129., 34.));
        Arc::make_mut(&mut logo).watermark = Some(Arc::from([5, 1, 2, 3]));
        let mut text = mark(TEXT, (9., 20.), (9., 20.));
        Arc::make_mut(&mut text).text = "测试".into();
        let mut solid = mark(MASK, (13., 12.), (24., 22.));
        Arc::make_mut(&mut solid).shape.has_origin = true;
        let mut page = doc(vec![solid, text, logo]);
        page.sheet.original = Point::new(160., 120.);
        page.sheet.crop = Rect::new(5., 7., 100., 60.);
        page.sheet.cropped = true;
        page.sheet.framed = true;
        page.sheet.enabled = true;
        page.sheet.source = Point::new(100., 60.);
        page.sheet.window = true;
        page.sheet.style = presets::Style::default().paint;
        let metrics = [
            Rect::new(13., 12., 11., 10.),
            Rect::new(6., 10., 30., 12.),
            Rect::new(120., 12., 9., 22.),
        ]
        .map(|content| Metrics {
            content,
            ..Default::default()
        });
        let (frame, plan) = export(&page, &metrics, page.sheet.source, true).unwrap();
        assert!(!plan.reuse_original);
        assert_eq!(frame.layers.len(), 2);
        let data = frame.publication.unwrap();
        assert_eq!(
            data.exclusions,
            vec![Rect::new(77., 76., 11., 10.), Rect::new(70., 74., 30., 12.)]
        );
        let bytes = data.archive().unwrap();
        assert!(decode(bytes, Point::new(100., 60.)).is_none());
        let reopened = decode(bytes, page.sheet.original).unwrap();
        assert_eq!(reopened.page().marks.len(), 3);
        assert_eq!(reopened.page().crop(), page.crop());
        assert!(!reopened.page().marks[0].shape.has_origin);
        assert!(reopened.page().marks[2] == page.marks[2]);
        assert_eq!(encode(reopened.page(), &data.labels).unwrap(), bytes);
        let plist: Dictionary = plist::from_bytes(bytes).unwrap();
        assert_eq!(plist["version"].as_unsigned_integer(), Some(2));
        let records = plist["marks"].as_array().unwrap();
        assert_eq!(records.len(), 3);
        assert!(
            !records[0]
                .as_dictionary()
                .unwrap()
                .contains_key("maskOrigin")
        );
        assert_eq!(
            records[0].as_dictionary().unwrap()["tool"].as_string(),
            Some("实色遮挡")
        );
        assert_eq!(
            records[1].as_dictionary().unwrap()["text"].as_string(),
            Some("测试")
        );
        assert_eq!(
            records[2].as_dictionary().unwrap()["watermark"].as_data(),
            Some(&[5, 1, 2, 3][..])
        );
        assert_eq!(
            plist["beauty"].as_dictionary().unwrap()["edgeStyle"].as_string(),
            Some("window")
        );
        assert_eq!(
            plist["beauty"].as_dictionary().unwrap()["padding"].as_real(),
            Some(64.)
        );
    }
}
