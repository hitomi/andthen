use super::{Backdrop, tools::Tool};
use skia_safe::{IRect, ISize, Image, Path, Point, Rect};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Fill {
    None,
    Solid,
    Mosaic,
    Blur,
    Spotlight,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Style {
    pub color: [u8; 4],
    pub fill_color: [u8; 4],
    pub stroke: bool,
    pub fill: Fill,
    pub width: f32,
    pub dashed: bool,
    pub double: bool,
    pub font: f32,
    pub lens_radius: f32,
    pub strength: f32,
    pub zoom: f32,
    pub opacity: f32,
}

impl Style {
    pub fn toggle_stroke(mut self) -> Self {
        self.stroke = !self.stroke;
        if !self.stroke && self.fill == Fill::None {
            self.fill = Fill::Solid;
        }
        self
    }

    pub fn toggle_fill(mut self, fill: Fill) -> Self {
        if self.fill == fill {
            self.fill = Fill::None;
            self.stroke = true;
        } else {
            self.fill = fill;
        }
        self
    }

    fn scale(&mut self, ratio: f32) {
        self.width *= ratio;
        self.font *= ratio;
        self.strength *= ratio;
        self.lens_radius *= ratio;
    }

    pub const DEFAULT: Self = Self {
        color: [255, 56, 48, 255],
        fill_color: [25, 25, 29, 255],
        stroke: true,
        fill: Fill::None,
        width: 4.,
        dashed: false,
        double: false,
        font: 30.,
        lens_radius: 70.,
        strength: 14.,
        zoom: 2.,
        opacity: 0.55,
    };
}

#[derive(Clone)]
pub(super) struct Object {
    pub tool: &'static Tool,
    pub a: Point,
    pub b: Point,
    pub points: Vec<Point>,
    pub content: Content,
    pub style: Style,
}

#[derive(Clone)]
pub(super) enum Content {
    None,
    Text(String),
    Image(Image),
    Number(u32),
}

impl PartialEq for Object {
    fn eq(&self, other: &Self) -> bool {
        // Snapshots share untouched layers. Never compare image pixels.
        std::ptr::eq(self, other)
            || (self.tool.id == other.tool.id
                && self.style == other.style
                && self.a == other.a
                && self.b == other.b
                && self.points == other.points
                && match (&self.content, &other.content) {
                    (Content::None, Content::None) => true,
                    (Content::Number(a), Content::Number(b)) => a == b,
                    (Content::Text(a), Content::Text(b)) => a == b,
                    (Content::Image(a), Content::Image(b)) => a.unique_id() == b.unique_id(),
                    _ => false,
                })
    }
}

impl Object {
    pub fn text(&self) -> &str {
        match &self.content {
            Content::Text(s) => s,
            _ => "",
        }
    }

    pub fn new(tool: &'static Tool, p: Point, style: Style) -> Self {
        Self {
            tool,
            a: p,
            b: p,
            style,
            points: vec![],
            content: Content::None,
        }
    }

    pub fn path(&self) -> Option<Path> {
        self.tool.path.map(|path| path(self))
    }

    pub fn bounds(&self, crop: Rect) -> Rect {
        (self.tool.bounds)(self, crop)
    }

    pub fn transform(&mut self, map: impl Fn(Point) -> Point) {
        self.a = map(self.a);
        self.b = map(self.b);
        for p in &mut self.points {
            *p = map(*p);
        }
    }
}

pub(super) fn contains(r: Rect, p: Point, margin: f32) -> bool {
    (r.left() - margin..=r.right() + margin).contains(&p.x)
        && (r.top() - margin..=r.bottom() + margin).contains(&p.y)
}

// One editable object per layer. History shares untouched layers.
#[derive(Clone, PartialEq)]
pub(super) struct Page {
    pub layers: Vec<Arc<Object>>,
    pub crop: IRect,
    // Map original image coordinates into the current base, including in undo snapshots.
    pub offset: Point,
    pub scale: f32,
    size: ISize,
    pub backdrop: Backdrop,
}

impl Page {
    pub fn new(base: &Image) -> Self {
        Self {
            crop: base.bounds(),
            offset: Point::default(),
            scale: 1.,
            size: base.dimensions(),
            layers: vec![],
            backdrop: Backdrop::default(),
        }
    }

    pub fn reframe(&mut self, size: ISize, offset: Point, scale: f32) {
        if self.size == size && self.offset == offset && self.scale == scale {
            return;
        }
        let ratio = scale / self.scale;
        let delta = offset - self.offset.scaled(ratio);
        let map = skia_safe::Matrix::scale_translate((ratio, ratio), delta);
        if ratio != 1. || delta != Point::default() {
            for layer in &mut self.layers {
                let o = Arc::make_mut(layer);
                o.transform(|p| map.map_point(p));
                o.style.scale(ratio);
            }
        }
        let bounds = IRect::from_size(size);
        self.crop = if self.crop == IRect::from_size(self.size) {
            bounds
        } else {
            let crop = map.map_rect(Rect::from(self.crop)).0.round();
            IRect::intersect(&bounds, &crop).unwrap_or(bounds)
        };
        self.size = size;
        self.offset = offset;
        self.scale = scale;
    }

    pub fn layout(&self) -> (ISize, i32, i32) {
        if self.backdrop.enabled {
            self.backdrop.layout(self.crop.width(), self.crop.height())
        } else {
            (self.crop.size(), 0, 0)
        }
    }
}
