//! A revision is frozen once before dispatching an encode/recognition job.
//! Geometry, text and watermark bytes share immutable storage with history.
//! The drawing target is premultiplied RGBA, top row first. Document geometry
//! stays in integral backing pixels with its origin at the bottom left.
mod archive;
mod decoration;
pub mod portable;
pub(crate) use archive::reserved_masks;
pub use archive::{catalog_labels, flattened, recognition_masks};
mod effects;
use super::*;
use andthen_core::{
    graphics::{paint, style::Color},
    redaction::Projection,
};
use image::RgbaImage;
use portable::{Label, StampFn};
use tiny_skia as sk;

pub struct Frozen {
    layers: Vec<Arc<Mark>>,
    pass: paint::Order,
    publication: Option<Box<archive::Publication>>,
    exclusions: Vec<Rect>,
}

impl Frozen {
    pub(super) fn new(page: &Page, metrics: &[Metrics], frame: Rect) -> Option<Self> {
        if !metrics.is_empty() && metrics.len() != page.marks.len() {
            return None;
        }
        let mut marks = Vec::with_capacity(page.marks.len());
        let mut tools = Vec::with_capacity(page.marks.len());
        for (i, m) in page.marks.iter().enumerate() {
            if !m
                .stroke()
                .valid(&m.path, m.shape.style.opacity, m.watermark.is_some())
            {
                return None;
            }
            if metrics.get(i).is_some_and(|b| !m.reaches(*b, frame)) {
                continue;
            }
            tools.push(m.shape.tool);
            marks.push(m);
        }
        let mut indices = vec![0; marks.len()];
        let pass = paint::order(&tools, &mut indices);
        let layers: Vec<_> = indices.into_iter().map(|i| marks[i].clone()).collect();
        let mut exclusions = Vec::new();
        if pass.protect_lens {
            exclusions.extend(
                layers[pass.ordinary..]
                    .iter()
                    .map(|m| m.stroke().bounds(&m.path)),
            );
            let first = exclusions.len();
            exclusions.extend_from_slice(&page.masks);
            let end = exclusions.len();
            let n = Projection {
                original: page.sheet.original,
                crop: page.crop(),
                canvas: Point::new(frame.width, frame.height),
                offset: Point::default(),
                layout_valid: page.crop().width == frame.width
                    && page.crop().height == frame.height,
            }
            .project(&mut exclusions, first, end);
            exclusions.truncate(n);
        }
        Some(Self {
            layers,
            pass,
            publication: None,
            exclusions,
        })
    }

    fn paint(&self, out: &mut Surface<'_>) -> Option<()> {
        let stride = out.width as usize * 4;
        let (ordinary, overlays) = self.layers.split_at(self.pass.ordinary);
        let (filters, solids) = overlays.split_at(self.pass.filters);
        let protected = if self.pass.protect_lens {
            let mut pixels = out.pixels().to_vec();
            for rect in &self.exclusions {
                if let Some(clip) = out.clip(*rect) {
                    clip.fill(&mut pixels, stride, [41, 41, 41, 255]);
                }
            }
            Some(pixels)
        } else {
            None
        };
        for mark in ordinary {
            out.annotation(mark, protected.as_deref())?;
        }
        // A filter must never read the pixels under a solid exclusion, and
        // a later filter must not feather its opaque edge.
        if !filters.is_empty() {
            out.solids(solids)?;
            for mark in filters {
                if let Some(clip) = out.clip(mark.stroke().bounds(&mark.path)) {
                    clip.filter(out.pixels(), stride, &mark.shape);
                }
            }
        }
        out.solids(solids)
    }
}

enum Target<'a> {
    Bitmap(&'a mut RgbaImage, StampFn),
}
struct Surface<'a> {
    target: Target<'a>,
    width: u32,
    height: u32,
    origin: Point,
}

type Pixel = [u8; 4];
#[derive(Clone, Copy)]
struct Clip {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}
impl Clip {
    fn fill(self, pixels: &mut [u8], stride: usize, color: Pixel) {
        for y in self.y..self.y + self.h {
            let i = y * stride + self.x * 4;
            pixels[i..i + self.w * 4].as_chunks_mut::<4>().0.fill(color);
        }
    }
}
fn channel(v: f64) -> u8 {
    (v * 255.).round() as u8
}

impl<'a> Surface<'a> {
    fn new(image: &'a mut RgbaImage, origin: Point, stamp: StampFn) -> Self {
        Self {
            width: image.width(),
            height: image.height(),
            origin,
            target: Target::Bitmap(image, stamp),
        }
    }
    fn pixels(&mut self) -> &mut [u8] {
        match &mut self.target {
            Target::Bitmap(image, _) => image.as_mut(),
        }
    }
    fn label(&mut self, mut label: Label<'_>) -> Option<()> {
        match &mut self.target {
            Target::Bitmap(image, draw) => {
                label.frame.x -= self.origin.x;
                label.frame.y -= self.origin.y;
                if label.image {
                    portable::watermark(image, label)
                } else {
                    draw(image, label).then_some(())
                }
            }
        }
    }
    fn pixmap(&mut self) -> Option<sk::PixmapMut<'_>> {
        let (w, h) = (self.width, self.height);
        sk::PixmapMut::from_bytes(self.pixels(), w, h)
    }
    fn transform(&self) -> sk::Transform {
        sk::Transform::from_row(
            1.,
            0.,
            0.,
            -1.,
            -self.origin.x as f32,
            (self.origin.y + f64::from(self.height)) as f32,
        )
    }
    fn clip(&self, r: Rect) -> Option<Clip> {
        let l = (r.x - self.origin.x)
            .floor()
            .clamp(0., f64::from(self.width)) as usize;
        let t = (self.origin.y + f64::from(self.height) - r.top())
            .floor()
            .clamp(0., f64::from(self.height)) as usize;
        let right = (r.right() - self.origin.x)
            .ceil()
            .clamp(0., f64::from(self.width)) as usize;
        let bottom = (self.origin.y + f64::from(self.height) - r.y)
            .ceil()
            .clamp(0., f64::from(self.height)) as usize;
        if right <= l || bottom <= t {
            return None;
        }
        Some(Clip {
            x: l,
            y: t,
            w: right - l,
            h: bottom - t,
        })
    }
    fn color(&self, c: Color) -> Option<Pixel> {
        let v = match &self.target {
            Target::Bitmap(..) => c,
        };
        [v.red, v.green, v.blue]
            .iter()
            .all(|x| x.is_finite())
            .then(|| [channel(v.red), channel(v.green), channel(v.blue), 255])
    }
    fn solids(&mut self, marks: &[Arc<Mark>]) -> Option<()> {
        let stride = self.width as usize * 4;
        for m in marks {
            if let Some(r) = self.clip(m.stroke().bounds(&m.path)) {
                let ink = self.color(m.shape.style.color)?;
                r.fill(self.pixels(), stride, ink);
            }
        }
        Some(())
    }

    fn annotation(&mut self, m: &Mark, source: Option<&[u8]>) -> Option<()> {
        let Shape {
            start: a,
            end: b,
            style: s,
            tool,
            ..
        } = m.shape;
        let bounds = m.stroke().bounds(&m.path);
        let rect = || {
            sk::Rect::from_xywh(
                bounds.x as f32,
                bounds.y as f32,
                bounds.width as f32,
                bounds.height as f32,
            )
        };
        let transform = self.transform();
        let mut paint = sk::Paint::default();
        let [r, g, blue, alpha] = self.color(s.color)?;
        paint.set_color_rgba8(r, g, blue, alpha);
        let width = s.width.max(0.5) as f32;
        let stroke = sk::Stroke {
            width,
            line_cap: sk::LineCap::Round,
            line_join: sk::LineJoin::Round,
            dash: if s.dashed {
                sk::StrokeDash::new(vec![width * 3., width * 2.5], 0.)
            } else {
                None
            },
            ..Default::default()
        };
        let mut stamp = Label {
            bytes: m.text.as_bytes(),
            frame: Rect::new(a.x, a.y, 0., 0.),
            color: s.color,
            font: s.font,
            shadow: f64::from(width),
            opacity: 0.45,
            centered: false,
            image: false,
        };
        let mut path = sk::PathBuilder::new();
        let circle =
            |p: Point, r: f64| sk::PathBuilder::from_circle(p.x as f32, p.y as f32, r as f32);
        match tool {
            SELECT => {}
            RECTANGLE | OVAL => {
                if let Some(r) = rect() {
                    let line = if tool == RECTANGLE {
                        sk::PathBuilder::from_rect(r)
                    } else {
                        sk::PathBuilder::from_oval(r)?
                    };
                    self.pixmap()?
                        .stroke_path(&line, &paint, &stroke, transform, None);
                }
            }
            SPOTLIGHT => {
                path.push_rect(sk::Rect::from_xywh(
                    0.,
                    0.,
                    self.width as f32,
                    self.height as f32,
                )?);
                if let Some(r) = rect() {
                    path.push_rect(r);
                }
                paint.set_color_rgba8(0, 0, 0, channel(s.opacity));
                self.pixmap()?.fill_path(
                    &path.finish()?,
                    &paint,
                    sk::FillRule::EvenOdd,
                    transform,
                    None,
                );
            }
            PEN | LINE | ARROW | MEASURE | LENS => {
                path.move_to(a.x as f32, a.y as f32);
                for p in m.path.iter() {
                    path.line_to(p.x as f32, p.y as f32);
                }
                path.line_to(b.x as f32, b.y as f32);
                let mut output = self.pixmap()?;
                output.stroke_path(&path.finish()?, &paint, &stroke, transform, None);
                if tool == LENS {
                    let radius = s.strength * 5.;
                    for (p, r) in [(a, radius / s.magnification), (b, radius)] {
                        output.stroke_path(&circle(p, r)?, &paint, &stroke, transform, None);
                    }
                    self.lens(source?, a, b, radius, s.magnification)?;
                } else if matches!(tool, ARROW | MEASURE) {
                    let mut arrow = sk::PathBuilder::new();
                    let distance = (a.x - b.x).hypot(a.y - b.y);
                    let len = (distance * 0.45).min(f64::from(width) * 5.);
                    let mut head = |tip: Point, tail: Point| {
                        let angle = (tail.y - tip.y).atan2(tail.x - tip.x);
                        for theta in [angle - 0.48, angle + 0.48] {
                            arrow.move_to(tip.x as f32, tip.y as f32);
                            arrow.line_to(
                                (tip.x + theta.cos() * len) as f32,
                                (tip.y + theta.sin() * len) as f32,
                            );
                        }
                    };
                    head(b, a);
                    if tool == MEASURE || s.double_arrow {
                        head(a, b);
                    }
                    output.stroke_path(
                        &arrow.finish()?,
                        &paint,
                        &sk::Stroke {
                            dash: None,
                            ..stroke
                        },
                        transform,
                        None,
                    );
                    if tool == MEASURE {
                        let (label, center) = m.measurement();
                        stamp.bytes = label.as_bytes();
                        stamp.frame.x = center.x;
                        stamp.frame.y = center.y;
                        stamp.centered = true;
                        stamp.opacity = 0.7;
                        self.label(stamp)?;
                    }
                }
            }
            NUMBER | TEXT | WATERMARK => {
                if tool == NUMBER {
                    self.pixmap()?.fill_path(
                        &circle(a, s.font * 0.83)?,
                        &paint,
                        sk::FillRule::Winding,
                        transform,
                        None,
                    );
                    stamp.centered = true;
                    stamp.shadow = 0.;
                    stamp.font *= (2.1 / m.text.chars().count().max(1) as f64).min(1.);
                    stamp.color = number_ink(s.color);
                } else if tool == WATERMARK {
                    let bytes = m.watermark.as_deref()?;
                    stamp.image = true;
                    stamp.bytes = bytes;
                    stamp.frame = bounds;
                    stamp.opacity = s.opacity;
                }
                self.label(stamp)?;
            }
            _ => return None,
        }
        Some(())
    }
}
fn number_ink(c: Color) -> Color {
    let linear = |v: f64| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let lum = 0.2126 * linear(c.red) + 0.7152 * linear(c.green) + 0.0722 * linear(c.blue);
    let n = if lum > 0.179 { 0. } else { 1. };
    Color {
        red: n,
        green: n,
        blue: n,
    }
}

fn text_backdrop(canvas: &Canvas, metrics: &[Metrics], frame: Rect) -> Option<Frozen> {
    let (index, mark) = canvas.edit.as_ref()?;
    let index = (*index)?;
    let original = canvas.page().marks.get(index)?;
    if !matches!(original.shape.tool, TEXT | NUMBER)
        || original.token != mark.token
        || index >= metrics.len()
    {
        return None;
    }
    let mut page = canvas.page().clone();
    let mut other = metrics.to_vec();
    page.marks.remove(index);
    other.remove(index);
    Frozen::new(&page, &other, frame)
}

impl Canvas {
    // Sampling and capture use the same visible, crop-local exclusion set.
    fn visible_regions(&mut self) -> &[Rect] {
        let revision = self.pages.revision();
        if self.masks.as_ref().is_none_or(|(r, _)| *r != revision) {
            let page = self.page();
            let crop = page.crop();
            let mut rects: Vec<_> = page
                .marks
                .iter()
                .filter(|m| matches!(m.shape.tool, MASK | BLUR | MOSAIC))
                .map(|m| m.stroke().bounds(&m.path))
                .collect();
            let first = rects.len();
            rects.extend_from_slice(&page.masks);
            let end = rects.len();
            let n = Projection {
                original: page.sheet.original,
                crop,
                canvas: Point::new(crop.width, crop.height),
                offset: Point::default(),
                layout_valid: true,
            }
            .project(&mut rects, first, end);
            rects.truncate(n);
            self.masks = Some((revision, rects));
        }
        &self.masks.as_ref().unwrap().1
    }
}

impl Artwork {
    pub fn visible_masks(&self) -> usize {
        self.change().visible_regions().len()
    }
}

// No borrowed slice survives a mutation of the document.

// New marks only need a transparent dirty tile over the cached revision.
// An edit of an existing layer, a pixel effect or contact with a filter
// requires replay against the unedited source, in the original paint order.
fn preview(
    canvas: &Canvas,
    metrics: &[Metrics],
    mut bounds: Metrics,
    frame: Rect,
) -> Option<(Frozen, Rect)> {
    let drag = canvas.draft.as_ref()?;
    let page = canvas.page();
    let next = Arc::new(drag.preview.clone());
    let stroke = next.stroke();
    if metrics.len() != page.marks.len() {
        return None;
    }
    if drag.index.is_none() {
        bounds.content = stroke.bounds(&next.path);
        if !matches!(
            stroke.tool,
            MASK | MOSAIC | BLUR | LENS | MEASURE | SPOTLIGHT
        ) {
            let r = bounds.content;
            if let Some(tile) = overlay::dirty(r, stroke.width, frame)
                && !page.marks.iter().any(|other| {
                    matches!(other.shape.tool, BLUR | MOSAIC)
                        && other
                            .stroke()
                            .bounds(&other.path)
                            .intersection(tile)
                            .is_some()
                })
            {
                let mut layer = Page {
                    sheet: page.sheet,
                    marks: vec![next],
                    ..Default::default()
                };
                layer.marks.extend(
                    page.marks
                        .iter()
                        .filter(|mark| {
                            mark.shape.tool == MASK
                                && mark
                                    .stroke()
                                    .bounds(&mark.path)
                                    .intersection(tile)
                                    .is_some()
                        })
                        .cloned(),
                );
                return Some((Frozen::new(&layer, &[], frame)?, tile));
            }
        }
    }
    let mut scene = page.clone();
    let mut all = metrics.to_vec();
    if let Some(index) = drag.index {
        let previous = scene.marks.get_mut(index)?;
        if previous.shape.id != next.shape.id {
            return None;
        }
        *previous = next;
        all[index] = bounds;
    } else {
        scene.marks.push(next);
        all.push(bounds);
    }
    Some((Frozen::new(&scene, &all, frame)?, Rect::default()))
}

mod overlay;

#[cfg(test)]
mod tests;
