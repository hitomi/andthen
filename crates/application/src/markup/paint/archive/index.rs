//! Resolve a saved frame once, including ink measured when it was drawn.
//! Untrusted clipboard input is restricted separately to sealed masks only.
use super::*;
use andthen_core::redaction::label_visible;

struct Layout {
    canvas: Canvas,
    bounds: Vec<Rect>,
    source: Point,
    projection: Projection,
}

impl Layout {
    fn read(bytes: &[u8], size: Point, original: Option<Point>) -> Option<Self> {
        let mut doc: Document<'_> = plist::from_bytes(bytes).ok()?;
        let [x, y] = doc
            .crop
            .as_ref()
            .map(|c| c.original_size)
            .or(doc.framed_source_size)
            .unwrap_or([size.x, size.y]);
        if !andthen_image_size_valid(x, y)
            || !andthen_image_size_valid(size.x, size.y)
            || original.is_some_and(|p| p != Point::new(x, y))
        {
            return None;
        }
        let bounds = std::mem::take(&mut doc.label_bounds);
        let canvas = decode_document(doc, Point::new(x, y))?;
        let page = canvas.page();
        let crop = page.crop();
        let source = Point::new(crop.width, crop.height);
        let sheet = page.sheet;
        let expected = if sheet.framed {
            andthen_canvas_size(source, sheet.style.padding, sheet.style.ratio)
        } else {
            source
        };
        if expected != size {
            return None;
        }
        let mut bounds: Vec<_> = bounds
            .into_iter()
            .map(|[[x, y], [w, h]]| Rect::new(x, y, w, h))
            .collect();
        if bounds.len()
            != page
                .marks
                .iter()
                .filter(|m| matches!(m.shape.tool, TEXT | NUMBER))
                .count()
            || bounds.iter().any(|r| {
                !(r.width > 0.
                    && r.height > 0.
                    && r.x.is_finite()
                    && r.y.is_finite()
                    && r.right().is_finite()
                    && r.top().is_finite())
            })
        {
            bounds.clear();
        }
        let projection = Projection {
            original: sheet.original,
            crop,
            canvas: size,
            offset: decoration::offset(size, source),
            layout_valid: true,
        };
        Some(Self {
            canvas,
            bounds,
            source,
            projection,
        })
    }
    fn max_regions(&self) -> Option<usize> {
        let page = self.canvas.page();
        let marks = page
            .marks
            .iter()
            .filter(|m| matches!(m.shape.tool, MASK | BLUR | MOSAIC))
            .count();
        marks
            .checked_add(page.masks.len())?
            .checked_add(self.bounds.len().max(1))
    }
    fn masks(&self, recognition: bool) -> Vec<Rect> {
        let page = self.canvas.page();
        let mut regions = Vec::with_capacity(self.max_regions().unwrap_or(0));
        regions.extend(
            page.marks
                .iter()
                .filter(|m| matches!(m.shape.tool, MASK | BLUR | MOSAIC))
                .map(|m| m.stroke().bounds(&m.path)),
        );
        let start = regions.len();
        regions.extend_from_slice(&page.masks);
        let labels = regions.len();
        let mut geometry = self.projection;
        if recognition && labels > 0 {
            if self.bounds.is_empty()
                && page
                    .marks
                    .iter()
                    .any(|m| matches!(m.shape.tool, TEXT | NUMBER))
            {
                // Missing or invalid metrics must never expose a covered label.
                regions.push(Rect::new(0., 0., self.source.x, self.source.y));
            } else {
                regions.extend_from_slice(&self.bounds);
            }
        }
        if !recognition {
            geometry.offset = Point::new(0., 0.);
        }
        let n = geometry.project(&mut regions, start, labels);
        regions.truncate(n);
        regions
    }
}

/// Only complete, legible labels on this crop belong in the search index.
pub fn catalog_labels(bytes: Option<&[u8]>, size: Point, original: Point) -> Option<Vec<String>> {
    let Some(bytes) = bytes else {
        return (size == original && andthen_image_size_valid(size.x, size.y)).then(Vec::new);
    };
    let layout = Layout::read(bytes, size, Some(original))?;
    let masks = layout.masks(false);
    Some(
        layout
            .canvas
            .page()
            .marks
            .iter()
            .filter(|m| matches!(m.shape.tool, TEXT | NUMBER))
            .zip(layout.bounds)
            .filter(|(m, b)| !m.text.is_empty() && label_visible(layout.source, &masks, *b))
            .map(|(m, _)| m.text.to_string())
            .collect(),
    )
}

/// Bottom-left pixel coordinates in the rendered image.
pub fn recognition_masks(bytes: Option<&[u8]>, width: u32, height: u32) -> Option<Vec<Rect>> {
    reserved_masks(bytes, width, height, |_| Some(())).map(|(regions, _)| regions)
}
pub(crate) fn reserved_masks<T>(
    bytes: Option<&[u8]>,
    width: u32,
    height: u32,
    reserve: impl FnOnce(usize) -> Option<T>,
) -> Option<(Vec<Rect>, T)> {
    let size = Point::new(width.into(), height.into());
    let Some(bytes) = bytes else {
        if !andthen_image_size_valid(size.x, size.y) {
            return None;
        }
        return Some((Vec::new(), reserve(0)?));
    };
    let layout = Layout::read(bytes, size, None)?;
    let ticket = reserve(
        layout
            .max_regions()?
            .checked_mul(std::mem::size_of::<Rect>())?,
    )?;
    Some((layout.masks(true), ticket))
}

/// A clipboard copy has only normalized mask rectangles, never editable layers.
pub fn flattened(bytes: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let mut regions = recognition_masks(Some(bytes), width, height)?;
    if regions.is_empty() {
        return Some(vec![]);
    }
    let (w, h) = (f64::from(width), f64::from(height));
    for r in &mut regions {
        *r = crate::input::archive::normalized_mask(
            Rect::new(r.x, h - r.top(), r.width, r.height),
            w,
            h,
        );
    }
    crate::input::archive::encode_seal(&regions).ok()
}
