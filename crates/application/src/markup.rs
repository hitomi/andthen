//! One typed document for editing a frozen region, a library image or a pin.
//! No window, native object or raster is retained by the history. Only a new
//! or modified shape allocates geometry; old revisions share all other marks.
mod commands;
pub mod label;
mod mounted;
#[cfg(test)]
mod tests;
pub use mounted::{Artwork, PointerLayout, Update};
pub(crate) mod gestures;
mod paint;
pub(crate) use paint::reserved_masks;
pub use paint::{Frozen, catalog_labels, flattened, portable, recognition_masks};
pub mod presets;
pub mod tools;
pub mod viewport;
pub(crate) use commands::Action;

use andthen_core::{
    Point, Rect,
    canvas::{andthen_layer_crop, reframe_masks},
    graphics::{
        history::Document,
        markup::*,
        style::{Backdrop, Ink},
    },
};
use std::{
    sync::Arc,
    sync::atomic::{AtomicU64, Ordering},
};
use uuid::Uuid;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Default)]
pub struct Shape {
    id: [u8; 16],
    start: Point,
    end: Point,
    style: Ink,
    origin: Rect,
    from: Point,
    to: Point,
    tool: u8,
    has_origin: bool,
}

#[derive(Clone)]
struct Mark {
    token: u64,
    shape: Shape,
    path: Arc<Vec<Point>>,
    text: Arc<str>,
    watermark: Option<Arc<[u8]>>,
}

impl PartialEq for Mark {
    fn eq(&self, other: &Self) -> bool {
        self.token == other.token
            || self.shape == other.shape
                && self.path == other.path
                && self.text == other.text
                && self.watermark == other.watermark
    }
}

fn token() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Mark {
    fn new(tool: u8, start: Point, style: Ink) -> Self {
        Self {
            token: token(),
            shape: Shape {
                id: *Uuid::new_v4().as_bytes(),
                start,
                end: start,
                style,
                tool,
                ..Default::default()
            },
            path: Arc::default(),
            text: Arc::default(),
            watermark: None,
        }
    }
    // Text layout is platform-specific. All other handles and hit bounds
    // are determined by the document geometry, including the number halo.
    fn metrics(&self, glyphs: impl FnOnce(&str, Point, f64, bool) -> Rect) -> Metrics {
        let stroke = self.stroke();
        let mut measurement = Rect::default();
        let content = match stroke.tool {
            TEXT => glyphs(&self.text, stroke.start, stroke.font_size, false),
            NUMBER => self.number_bounds(),
            MEASURE => {
                let (text, center) = self.measurement();
                measurement = glyphs(&text, center, stroke.font_size, true);
                stroke.bounds(&self.path)
            }
            _ => stroke.bounds(&self.path),
        };
        Metrics {
            content,
            measurement,
        }
    }

    fn number_bounds(&self) -> Rect {
        let p = self.shape.start;
        let r = self.shape.style.font * 0.9;
        Rect::new(p.x - r, p.y - r, r * 2., r * 2.)
    }

    fn measurement(&self) -> (String, Point) {
        let a = self.shape.start;
        let b = self.shape.end;
        let length = (b.x - a.x).hypot(b.y - a.y);
        (
            format!("{} px", length.round() as u32),
            Point::new(
                (a.x + b.x) * 0.5,
                (a.y + b.y) * 0.5 + self.shape.style.font * 0.75,
            ),
        )
    }

    fn stroke(&self) -> Stroke {
        let Shape {
            start,
            end,
            tool,
            style,
            ..
        } = self.shape;
        Stroke {
            start,
            end,
            tool,
            width: style.width,
            font_size: style.font,
            strength: style.strength,
            magnification: style.magnification,
        }
    }
    fn transformed(&self, scale: f64, offset: Point) -> Self {
        let mut m = self.clone();
        m.token = token();
        let s = m
            .stroke()
            .transformed(Arc::make_mut(&mut m.path).as_mut_slice(), scale, offset);
        m.shape.start = s.start;
        m.shape.end = s.end;
        m.shape.style.width = s.width;
        m.shape.style.font = s.font_size;
        m.shape.style.strength = s.strength;
        m
    }
    fn reaches(&self, metrics: Metrics, frame: Rect) -> bool {
        andthen_stroke_reaches(self.stroke(), metrics.content, frame)
    }
    fn corrected(&self) -> Option<Self> {
        let tool = self.stroke().correction(&self.path)?;
        let mut m = self.clone();
        m.token = token();
        if tool != LINE {
            let r = self.stroke().bounds(&self.path);
            m.shape.start = r.origin();
            m.shape.end = Point::new(r.right(), r.top());
        }
        m.shape.tool = tool;
        m.path = Arc::default();
        Some(m)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Sheet {
    style: Backdrop,
    source: Point,
    original: Point,
    crop: Rect,
    enabled: bool,
    window: bool,
    framed: bool,
    cropped: bool,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Metrics {
    content: Rect,
    measurement: Rect,
}

#[derive(Clone, Default, PartialEq)]
struct Page {
    sheet: Sheet,
    marks: Vec<Arc<Mark>>,
    masks: Vec<Rect>,
}

impl Page {
    fn full(&self) -> Rect {
        Rect::new(0., 0., self.sheet.original.x, self.sheet.original.y)
    }
    fn crop(&self) -> Rect {
        if self.sheet.cropped {
            self.sheet.crop
        } else {
            self.full()
        }
    }
    fn crop_to(&self, rect: Rect, metrics: &[Metrics]) -> Self {
        let plan = andthen_layer_crop(self.sheet.original, self.crop(), rect);
        let mut result = self.clone();
        if plan.visible_only {
            let frame = self.full();
            result.marks = self
                .marks
                .iter()
                .zip(metrics)
                .filter(|(mark, m)| mark.reaches(**m, frame))
                .map(|(m, _)| m.clone())
                .collect();
            result.masks = self
                .masks
                .iter()
                .filter_map(|r| r.intersection(Rect::new(0., 0., 1., 1.)))
                .collect();
        }
        result.sheet.cropped = plan.version == 2;
        result.sheet.crop = rect;
        if result.sheet.framed {
            result.sheet.source = Point::new(rect.width, rect.height);
        }
        for mark in &mut result.marks {
            *mark = Arc::new(mark.transformed(1., plan.offset));
        }
        result
    }
}

pub struct Canvas {
    tools: tools::Tools,
    pages: Document<Page>,
    masks: Option<(u64, Vec<Rect>)>,
    selected: Option<usize>,
    draft: Option<gestures::Drag>,
    number_hint: Option<Mark>,
    edit: Option<(Option<usize>, Mark)>,
    watermark: Option<Arc<[u8]>>,
    next: u32,
}

impl Canvas {
    #[cfg(test)]
    pub(crate) fn test_canvas(tool: u8) -> Self {
        let mut canvas = Self::new(Page::default());
        canvas.tools.tool = tool;
        canvas
    }

    fn new(page: Page) -> Self {
        Self {
            tools: tools::Tools::default(),
            pages: Document::new(page),
            masks: None,
            selected: None,
            draft: None,
            number_hint: None,
            edit: None,
            watermark: None,
            next: 1,
        }
    }
    fn page(&self) -> &Page {
        self.pages.layers()
    }
    fn import(&mut self, mark: Mark) {
        self.masks = None;
        if let Some(page) = self.pages.initial() {
            if mark.shape.tool == NUMBER
                && let Ok(n) = mark.text.parse::<u32>()
                && n <= 99999
            {
                self.next = self.next.max((n + 1).min(99999));
            }
            page.marks.push(Arc::new(mark));
        }
    }
    fn write(&mut self, index: Option<usize>, mut mark: Mark, key: u64, time: f64) -> bool {
        let mut page = self.page().clone();
        mark.token = token();
        if let Some(index) = index {
            let Some(old) = page.marks.get_mut(index) else {
                return false;
            };
            if old.shape.id != mark.shape.id || **old == mark {
                return false;
            }
            *old = Arc::new(mark);
        } else {
            page.marks.push(Arc::new(mark));
        }
        self.pages.replace(page, key, time);
        true
    }
    fn reframe(
        &mut self,
        size: Point,
        scale: f64,
        offset: Point,
        mut remap: impl FnMut(Shape, Shape) -> Shape,
    ) {
        self.draft = None;
        self.number_hint = None;
        let mut masks = self.page().masks.clone();
        reframe_masks(&mut masks, self.page().sheet.original, size, scale, offset);
        self.pages.reframe(|p| {
            let mut page = p.clone();
            page.sheet.original = size;
            if page.sheet.framed {
                page.sheet.source = size;
            }
            page.masks.clone_from(&masks);
            for old in &mut page.marks {
                let mut next = old.transformed(scale, offset);
                if matches!(old.shape.tool, MASK | MOSAIC | BLUR) {
                    next.shape = remap(old.shape, next.shape);
                }
                *old = Arc::new(next);
            }
            page
        });
    }
}
