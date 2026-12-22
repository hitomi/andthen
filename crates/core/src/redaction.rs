//! Project editable and inherited masks into rendered image pixels. Never pass
//! original pixels, OCR strings or annotation text across this interface.
use crate::{Point, Rect};

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Projection {
    /// Full source image size before any crop.
    pub original: Point,
    /// Current selection in original bottom-left pixel coordinates.
    pub crop: Rect,
    /// Rendered canvas size, including any surrounding frame.
    pub canvas: Point,
    /// Cropped image origin in the rendered canvas.
    pub offset: Point,
    pub layout_valid: bool,
}

impl Projection {
    /// Input groups are editable rectangles, inherited masks, and (only for
    /// recognition) label extents. Return the length of the compacted prefix.
    /// Each input contributes at most one output. Writes never overtake reads.
    pub fn project(self, rects: &mut [Rect], inherited_start: usize, labels_start: usize) -> usize {
        if rects.is_empty() {
            return 0;
        }
        let cover = |rects: &mut [Rect]| {
            rects[0] = Rect::new(0.0, 0.0, self.canvas.x, self.canvas.y);
            1
        };
        if inherited_start > labels_start || labels_start > rects.len() {
            return cover(rects);
        }
        let frame = Rect::new(0.0, 0.0, self.crop.width, self.crop.height);
        let mut count = 0;
        for i in 0..labels_start {
            let mut rect = rects[i];
            if i >= inherited_start {
                // Flattened copies store normalized top-left rectangles. Expand
                // against the entire original before translating into the crop.
                rect = Rect::new(
                    rect.x * self.original.x - self.crop.x,
                    (1.0 - rect.top()) * self.original.y - self.crop.y,
                    rect.width * self.original.x,
                    rect.height * self.original.y,
                );
            }
            if let Some(mask) = outward(rect).intersection(frame) {
                rects[count] = mask;
                count += 1;
            }
        }
        if count == 0 {
            return 0;
        }
        if !self.layout_valid {
            return cover(rects);
        }

        // A partially hidden label can be read as several OCR fragments. Only
        // original masks expand labels, so overlaps cannot chain across text.
        let mask_count = count;
        for i in labels_start..rects.len() {
            let Some(label) = outward(rects[i]).intersection(frame) else {
                continue;
            };
            if rects[..mask_count]
                .iter()
                .any(|mask| mask.intersection(label).is_some())
            {
                rects[count] = label;
                count += 1;
            }
        }
        for rect in &mut rects[..count] {
            rect.x += self.offset.x;
            rect.y += self.offset.y;
        }
        count
    }
}

fn outward(rect: Rect) -> Rect {
    let x = rect.x.floor();
    let y = rect.y.floor();
    Rect::new(x, y, rect.right().ceil() - x, rect.top().ceil() - y)
}

#[cfg(test)]
/// Geometry of an editable image as declared by its sidecar and decoded by
/// the native bitmap codec. Old unframed presets use the bitmap as source.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct CatalogImage {
    pub bitmap: Point,
    pub source: Point,
    pub layout: Point,
    pub original: Point,
    pub declared_original: Point,
    pub crop: Rect,
    pub cropped: bool,
    pub has_original: bool,
}

#[cfg(test)]
pub fn andthen_catalog_image(image: CatalogImage) -> bool {
    let valid = |size: Point| {
        crate::canvas::andthen_image_size_valid(size.x, size.y)
            && size.x.fract() == 0.
            && size.y.fract() == 0.
    };
    valid(image.bitmap)
        && valid(image.source)
        && image.bitmap == image.layout
        && (!image.cropped
            || (crate::canvas::andthen_crop_valid(image.declared_original, image.crop)
                && image.source == Point::new(image.crop.width, image.crop.height)
                && (!image.has_original || image.original == image.declared_original)))
}

pub fn label_visible(source: Point, masks: &[Rect], label: Rect) -> bool {
    label.width > 0.
        && label.height > 0.
        && Rect::new(0., 0., source.x, source.y).encloses(label)
        && !masks.iter().any(|mask| mask.intersection(label).is_some())
}

/// Keep prior masks in place, then append only distinct additions.
pub fn merge_masks(rects: &mut [Rect], existing: usize) -> usize {
    let count = rects.len();
    let existing = existing.min(count);
    let mut written = existing;
    for i in existing..count {
        if !rects[..written].contains(&rects[i]) {
            rects[written] = rects[i];
            written += 1;
        }
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    const GEOMETRY: Projection = Projection {
        original: Point { x: 256.0, y: 128.0 },
        crop: Rect {
            x: 40.0,
            y: 20.0,
            width: 100.0,
            height: 64.0,
        },
        canvas: Point { x: 120.0, y: 84.0 },
        offset: Point { x: 10.0, y: 10.0 },
        layout_valid: true,
    };

    #[test]
    fn labels_must_be_fully_visible_in_unframed_crop_space() {
        let label = Rect::new(5., 10., 50., 18.);
        let source = Point::new(100., 64.);
        assert!(label_visible(source, &[], label));
        assert!(!label_visible(
            source,
            &[Rect::new(54., 18., 1., 1.)],
            label
        ));
        assert!(!label_visible(source, &[], Rect { x: 51., ..label }));
        let image = CatalogImage {
            bitmap: GEOMETRY.canvas,
            source,
            layout: GEOMETRY.canvas,
            original: GEOMETRY.original,
            declared_original: GEOMETRY.original,
            crop: GEOMETRY.crop,
            cropped: true,
            has_original: true,
        };
        assert!(andthen_catalog_image(image));
        assert!(!andthen_catalog_image(CatalogImage {
            bitmap: source,
            ..image
        }));
        assert!(!andthen_catalog_image(CatalogImage {
            original: source,
            ..image
        }));
        assert!(!andthen_catalog_image(CatalogImage {
            source: GEOMETRY.canvas,
            ..image
        }));
    }

    #[test]
    fn inherited_masks_use_full_source_before_crop_and_frame() {
        let mut rects = [
            Rect::new(-1.5, 4.8, 8.0, 6.5),
            Rect::new(0.25, 0.5, 0.0625, 0.25),
            Rect::new(0.75, 0.0, 0.25, 0.25),
        ];
        assert_eq!(GEOMETRY.project(&mut rects, 1, 3), 2);
        assert_eq!(rects[0], Rect::new(10.0, 14.0, 7.0, 8.0));
        assert_eq!(rects[1], Rect::new(34.0, 22.0, 16.0, 32.0));
    }

    #[test]
    fn expands_partial_labels_without_chaining_and_covers_ambiguous_frame() {
        let mut rects = [
            Rect::new(10.0, 10.0, 5.0, 5.0),
            Rect::new(14.0, 13.0, 30.0, 8.0),
            Rect::new(40.0, 13.0, 25.0, 8.0),
        ];
        let invalid = Projection {
            layout_valid: false,
            ..GEOMETRY
        };
        let mut fallback = rects;
        assert_eq!(invalid.project(&mut fallback, 1, 1), 1);
        assert_eq!(fallback[0], Rect::new(0.0, 0.0, 120.0, 84.0));
        assert_eq!(GEOMETRY.project(&mut rects, 1, 1), 2);
        assert_eq!(rects[1], Rect::new(24.0, 23.0, 30.0, 8.0));
        assert_eq!(GEOMETRY.project(&mut rects, 0, 0), 0);
    }
}
