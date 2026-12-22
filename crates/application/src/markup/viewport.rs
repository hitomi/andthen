//! Each editing window owns a viewport independent of the document history.
//! GPUI clips a full-resolution texture to the presented viewport. Zoom, pan
//! and crop handles change the layout without invalidating the texture.
mod crop;
use super::*;
use andthen_core::{
    canvas::{andthen_canvas_size, andthen_crop_valid, andthen_image_size_valid},
    graphics::{keyboard::Command, layout::*, selection::andthen_crop_box, style::Color},
};
pub use crop::{
    Crop, CropStatus, adjust_crop, begin_crop, cancel_crop, cropping, finish_crop, restore,
};
use presets::Style;
use std::{cell::RefCell, collections::HashMap};

#[derive(Clone)]
pub struct Scene {
    pub selection: Option<Selection>,
    pub region: [f32; 4],
    pub output: [f32; 4],
    pub crop: Option<[f32; 4]>,
    pub scale: f32,
    pub size: String,
    pub pin: bool,
    pub inspector: bool,
    pub enabled: bool,
    pub beauty: Style,
    pub background: String,
    pub second: String,
}

/// Screen points measured from the top-left of this particular presentation.
/// Handles are separate from the texture, so exports never include them.
#[derive(Clone, Copy)]
pub struct Selection {
    pub outline: [f32; 4],
    pub handles: Option<[[f32; 2]; 2]>,
}

impl Canvas {
    fn selected_mark(&self) -> Option<&Mark> {
        let index = self.selected?;
        if let Some(d) = &self.draft {
            return (d.index == Some(index)).then_some(&d.preview);
        }
        self.page().marks.get(index).map(AsRef::as_ref)
    }
}
impl Scene {
    fn select(&mut self, mark: &Mark, metric: Metrics, size: Point, image: Rect, height: f64) {
        if self.crop.is_some() || size.x <= 0. || size.y <= 0. {
            return;
        }
        let sx = image.width / size.x;
        let sy = image.height / size.y;
        let project = |p: Point| {
            [
                (image.x + p.x * sx) as f32,
                (height - image.y - p.y * sy) as f32,
            ]
        };
        let b = metric.content;
        let [x, y] = project(Point::new(b.x, b.top()));
        self.selection = Some(Selection {
            outline: [x, y, (b.width * sx) as f32, (b.height * sy) as f32],
            handles: (!matches!(mark.shape.tool, TEXT | NUMBER | PEN))
                .then(|| [project(mark.shape.start), project(mark.shape.end)]),
        });
    }
}

#[repr(C)]
pub struct Placement {
    pub frame: Rect,
    pub minimum: Point,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Request {
    size: Point,
    backing: f64,
    generation: u64,
    pin: bool,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Render {
    geometry: EditorViewport,
    area: Rect,
    output: Point,
    ticket: u64,
    framed: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct Raster {
    area: Rect,
    target: Rect,
    source: Rect,
    backing: f64,
    generation: u64,
    revision: u64,
    cropping: bool,
}
pub const ZOOM: u8 = 32;
pub const PINCH: u8 = 33;
pub const PAN: u8 = 34;
pub const PRECISE: u8 = 35;
pub const INSPECTOR: u8 = 36;

struct Screen {
    zoom: f64,
    offset: Point,
    inspector: bool,
    draft: Option<crop::Draft>,
    presented: Option<Presentation>,
    pending: Option<Presentation>,
}
struct Presentation {
    scene: Scene,
    height: f64,
    render: Render,
    texture: Raster,
}
impl Default for Screen {
    fn default() -> Self {
        Self {
            zoom: -1.,
            offset: Point::default(),
            inspector: true,
            draft: None,
            presented: None,
            pending: None,
        }
    }
}
thread_local! {
    static EDITORS:RefCell<HashMap<u64, Screen>> = RefCell::default();
}

/// Coordinate conversion always uses the last accepted frame. A queued
/// resize cannot move the pointer relative to pixels that are still visible.
pub fn local_point(token: u64, pointer: Point) -> Option<Point> {
    EDITORS.with_borrow(|editors| {
        let screen = editors.get(&token)?;
        let frame = screen.presented.as_ref()?;
        screen
            .draft
            .is_none()
            .then(|| Point::new(pointer.x, frame.height - pointer.y))
    })
}

/// Bottom-left logical points in the active editor, excluding title and inspector.
pub fn content_area(token: u64) -> Option<Rect> {
    EDITORS.with_borrow(|map| {
        Some(
            map.get(&token)?
                .presented
                .as_ref()?
                .render
                .geometry
                .viewport,
        )
    })
}

/// Both rectangles belong to the same presented raster and are expressed
/// in bottom-left logical points. A pending resize must not move the IME.
pub fn label_geometry(token: u64) -> Option<(Rect, Rect)> {
    EDITORS.with_borrow(|map| {
        let screen = map.get(&token)?;
        let g = &screen.presented.as_ref()?.render.geometry;
        screen.draft.is_none().then_some((g.image, g.viewport))
    })
}

pub fn snapshot(token: u64) -> Option<Scene> {
    EDITORS.with_borrow(|map| map.get(&token)?.presented.as_ref().map(|p| p.scene.clone()))
}

fn pixels(page: &Page) -> Point {
    let r = page.crop();
    Point::new(r.width, r.height)
}

fn output(style: Backdrop, size: Point) -> Option<Point> {
    let p = andthen_canvas_size(size, style.padding, style.ratio);
    andthen_image_size_valid(p.x, p.y).then_some(p)
}

pub fn hex(color: Color) -> String {
    let [r, g, b] = [color.red, color.green, color.blue].map(|v| (v * 255.).round() as u8);
    format!("#{r:02X}{g:02X}{b:02X}")
}

pub fn placement(canvas: &Canvas, screen: Rect, prior: Rect, backing: f64) -> Placement {
    let page = canvas.page();
    let size = pixels(page);
    let p = if page.sheet.framed {
        output(page.sheet.style, size).unwrap_or(size)
    } else {
        size
    };
    let w = screen
        .width
        .min(((p.x / backing.max(1.)).ceil() + 390.).max(912.));
    let h = screen
        .height
        .min(((p.y / backing.max(1.)).ceil() + 100.).max(638.));
    let mut frame = Rect::new(prior.x + 24., prior.y - 24., w, h);
    if prior.width <= 0. || !screen.encloses(frame) {
        frame.x = (screen.x + (screen.width - w) / 2.).floor();
        frame.y = (screen.y + (screen.height - h) / 2.).floor();
    }
    Placement {
        frame,
        minimum: Point::new(w.min(820.), h.min(438.)),
    }
}

fn project(r: Rect, height: f64) -> [f32; 4] {
    [
        r.x as f32,
        (height - r.top()) as f32,
        r.width as f32,
        r.height as f32,
    ]
}

impl Screen {
    fn prepare(&mut self, canvas: &Canvas, input: Request) -> Option<Render> {
        self.pending = None;
        let Request {
            size,
            backing,
            generation,
            pin,
        } = input;
        let cropping = self.draft.is_some();
        let crop = self.draft.map_or(Rect::default(), |d| d.rect);
        let pixels = if cropping {
            canvas.page().sheet.original
        } else {
            pixels(canvas.page())
        };
        if ![size.x, size.y, backing]
            .iter()
            .all(|v| v.is_finite() && *v > 0.)
            || !andthen_image_size_valid(pixels.x, pixels.y)
            || (cropping && !andthen_crop_valid(pixels, crop))
        {
            return None;
        }
        let sheet = canvas.page().sheet;
        let beauty = Style::from_sheet(sheet);
        let framed = !cropping && sheet.framed && sheet.enabled;
        let shown = if framed {
            output(beauty.paint, pixels)?
        } else {
            pixels
        };
        let source = Rect::new(
            ((shown.x - pixels.x) * 0.5).round(),
            ((shown.y - pixels.y) * 0.5).round(),
            pixels.x,
            pixels.y,
        );
        let inspector = self.inspector && !cropping && size.x >= 820.;
        let g = andthen_editor_viewport(
            size,
            shown,
            source,
            backing,
            self.zoom,
            self.offset,
            inspector,
        );
        let area = g.viewport.intersection(g.output)?;
        let texture = Raster {
            area,
            target: g.output,
            source: g.image,
            backing,
            generation,
            revision: canvas.pages.revision(),
            cropping,
        };
        let redraw = self
            .presented
            .as_ref()
            .is_none_or(|prior| prior.texture != texture);
        let render = Render {
            geometry: g,
            area,
            output: shown,
            ticket: if redraw { token() } else { 0 },
            framed,
        };
        let dimensions = if cropping {
            Point::new(crop.width, crop.height)
        } else {
            shown
        };
        let scene = Scene {
            selection: None,
            region: project(area, size.y),
            output: project(g.output, size.y),
            crop: cropping.then(|| project(andthen_crop_box(source, crop, g.image), size.y)),
            size: format!("{} × {}", dimensions.x as u32, dimensions.y as u32),
            scale: g.scale as f32,
            pin,
            inspector,
            enabled: framed,
            background: hex(beauty.paint.background),
            second: hex(beauty.paint.second),
            beauty,
        };
        self.pending = Some(Presentation {
            scene,
            height: size.y,
            render,
            texture,
        });
        if !redraw {
            self.present(0);
        }
        Some(render)
    }
    fn present(&mut self, ticket: u64) -> bool {
        let Some(next) = self.pending.take_if(|v| v.render.ticket == ticket) else {
            return false;
        };
        self.offset = next.render.geometry.offset;
        self.presented = Some(next);
        true
    }
    fn control(&mut self, command: u8, value: f64, pointer: Point) -> bool {
        let Some(g) = self.presented.as_ref().map(|p| p.render.geometry) else {
            return false;
        };
        if ![pointer.x, pointer.y, value].iter().all(|v| v.is_finite()) {
            return false;
        }
        let scale = match command {
            INSPECTOR => {
                self.inspector = !self.inspector;
                return true;
            }
            PAN | PRECISE => {
                self.offset = andthen_editor_pan(self.offset, pointer, command == PRECISE);
                return true;
            }
            ZOOM => value,
            PINCH => g.scale * (1. + value).max(0.01),
            n if n == Command::Fit as u8 => 0.,
            n if n == Command::Actual as u8 => 1.,
            n if n == Command::ZoomIn as u8 => g.scale * 1.25,
            n if n == Command::ZoomOut as u8 => g.scale / 1.25,
            _ => return false,
        };
        if !scale.is_finite() || scale < 0. {
            return false;
        }
        self.offset = andthen_editor_zoom(g, scale, pointer, command == PINCH);
        self.zoom = scale;
        true
    }
}

/// Prepare a replacement texture only when the source or visible layers have
/// changed. Geometry is promoted only after painting the matching revision.
/// Lend neither the editor registry nor its canvas across a glyph callback.
pub fn prepare(
    art: &Artwork,
    id: u64,
    size: Point,
    backing: f64,
    generation: u64,
    pin: bool,
) -> Option<u64> {
    if id == 0 {
        return None;
    }
    let input = Request {
        size,
        backing,
        generation,
        pin,
    };
    let selected = art.read().selected_mark().cloned();
    let metrics = selected.as_ref().map(|m| art.measure(m));
    EDITORS.with_borrow_mut(|map| {
        let screen = map.entry(id).or_default();
        let canvas = art.read();
        let plan = screen.prepare(&canvas, input)?;
        if let (Some(mark), Some(metric)) = (selected, metrics)
            && canvas
                .selected_mark()
                .is_some_and(|m| m.token == mark.token && m.shape == mark.shape)
        {
            let frame = if plan.ticket == 0 {
                screen.presented.as_mut()?
            } else {
                screen.pending.as_mut()?
            };
            frame.scene.select(
                &mark,
                metric,
                pixels(canvas.page()),
                plan.geometry.image,
                size.y,
            );
        }
        let reused = screen
            .presented
            .as_ref()
            .zip(screen.pending.as_ref())
            .is_some_and(|(a, b)| {
                a.texture.generation == b.texture.generation
                    && a.texture.revision == b.texture.revision
                    && a.texture.cropping == b.texture.cropping
            });
        if reused && screen.present(plan.ticket) {
            Some(0)
        } else {
            Some(plan.ticket)
        }
    })
}

pub fn displayed(id: u64, ticket: u64) -> bool {
    EDITORS.with_borrow_mut(|map| map.get_mut(&id).is_some_and(|v| v.present(ticket)))
}
pub fn release(id: u64) {
    EDITORS.with_borrow_mut(|map| {
        map.remove(&id);
    });
}
pub fn control(id: u64, command: u8, value: f64, pointer: Point) -> bool {
    EDITORS.with_borrow_mut(|map| {
        map.get_mut(&id)
            .is_some_and(|s| s.control(command, value, pointer))
    })
}
pub fn sample(id: u64, p: Point) -> Point {
    EDITORS.with_borrow(|map| {
        map.get(&id)
            .and_then(|s| s.presented.as_ref())
            .map_or(Point::new(-1., -1.), |v| {
                andthen_editor_sample(v.render.geometry, v.render.output, p)
            })
    })
}

pub(super) fn decorate(canvas: &mut Canvas, field: &str, value: &str, time: f64) -> bool {
    let page = canvas.page();
    let mut style = Style::from_sheet(page.sheet);
    let enabled = match field {
        "enabled" => !page.sheet.framed,
        "reset" => {
            style = Style::default();
            true
        }
        "preset" => {
            let Some(next) = crate::workspace::DesktopWorkspace::application()
                .and_then(|app| app.presets.get(value))
            else {
                return false;
            };
            style = next;
            true
        }
        _ => {
            let Some(next) = style.paint.change(field, value) else {
                return false;
            };
            style.paint = next;
            true
        }
    };
    let source = pixels(page);
    if enabled && output(style.paint, source).is_none() {
        return false;
    }
    let group = match field {
        "padding" => 1,
        "radius" => 2,
        "shadow" => 3,
        _ => 0,
    };
    let sheet = Sheet {
        style: style.paint,
        window: style.window(),
        enabled,
        source: if enabled { source } else { Point::default() },
        ..Default::default()
    };
    commands::backdrop(canvas, sheet, group, time);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor() -> (Canvas, Request) {
        let pixels = Point::new(810., 411.);
        (
            Canvas::new(Page {
                sheet: Sheet {
                    original: pixels,
                    ..Default::default()
                },
                ..Default::default()
            }),
            Request {
                size: Point::new(1100., 780.),
                backing: 2.,
                generation: 1,
                pin: false,
            },
        )
    }

    #[test]
    fn retains_last_committed_layout_until_its_replacement_is_displayed() {
        let (canvas, mut req) = editor();
        let id = token();
        let stage = |request| {
            EDITORS.with_borrow_mut(|m| m.entry(id).or_default().prepare(&canvas, request).unwrap())
        };
        let r = stage(req);
        assert_eq!(r.geometry.scale, 1.);
        assert_eq!(r.geometry.image.height * req.backing, 411.);
        assert!(snapshot(id).is_none());
        assert!(displayed(id, r.ticket));
        assert_eq!(stage(req).ticket, 0);
        assert!(control(id, Command::ZoomIn as u8, 0., Point::default()));
        let first = stage(req);
        req.backing = 1.;
        let next = stage(req);
        assert!(!displayed(id, first.ticket));
        assert_eq!(snapshot(id).unwrap().scale, 1.);
        assert!(displayed(id, next.ticket));
        assert_eq!(snapshot(id).unwrap().scale, 1.25);
        release(id);
        assert!(snapshot(id).is_none());
        assert!(!displayed(id, next.ticket));
    }

    #[test]
    fn gpui_zoom_reuses_the_uploaded_texture_and_rejects_late_draws() {
        let (canvas, req) = editor();
        let art = Artwork::testing(canvas);
        let id = token();
        let layout =
            |generation| prepare(&art, id, req.size, req.backing, generation, false).unwrap();
        let stale = layout(1);
        let next = layout(2);
        assert!(!displayed(id, stale));
        assert!(displayed(id, next));
        assert!(control(id, ZOOM, 2., Point::default()));
        assert_eq!(layout(2), 0);
        assert_eq!(snapshot(id).unwrap().scale, 2.);
        assert!(control(id, ZOOM, 8., Point::default()));
        assert!(control(id, PRECISE, 0., Point::new(70., 40.)));
        assert_eq!(layout(2), 0);
        let zoomed = snapshot(id).unwrap();
        assert_ne!(zoomed.region, zoomed.output);
        assert!(begin_crop(id, &art));
        let crop = layout(2);
        assert_ne!(crop, 0);
        assert!(displayed(id, crop));
        let full = snapshot(id).unwrap();
        assert_eq!(full.crop, Some(full.output));
        assert_eq!(full.region, full.output);
        cancel_crop(id);
        assert!(displayed(id, layout(2)));
        assert_eq!(snapshot(id).unwrap().output, zoomed.output);
        let late = layout(3);
        release(id);
        assert!(!displayed(id, late));
    }

    #[test]
    fn crop_drag_reuses_full_image_even_while_dimensions_change() {
        let (mut canvas, request) = editor();
        let mut s = Screen::default();
        assert!(decorate(&mut canvas, "padding", "100", 1.));
        let plan = s.prepare(&canvas, request).unwrap();
        assert!(s.present(plan.ticket));
        assert!(plan.framed);
        assert_eq!(plan.output, Point::new(1010., 611.));
        assert!(s.start_crop(&canvas));
        s.draft.as_mut().unwrap().rect = Rect::new(5., 7., 312., 201.);
        let plan = s.prepare(&canvas, request).unwrap();
        assert!(!plan.framed);
        assert!(s.present(plan.ticket));
        s.draft.as_mut().unwrap().rect.width += 3.;
        assert_eq!(s.prepare(&canvas, request).unwrap().ticket, 0);
        let scene = &s.presented.as_ref().unwrap().scene;
        assert_eq!(scene.size, "315 × 201");
        assert!(!scene.inspector);
        assert_eq!(scene.crop.unwrap()[2], 157.5);
        assert_eq!(scene.background, "#EBF0F5");
        assert!(decorate(&mut canvas, "enabled", "", 2.));
        assert!(!canvas.page().sheet.framed);
        assert!(decorate(&mut canvas, "enabled", "", 3.));
        assert_eq!(canvas.page().sheet.style.padding, 100.);
        let prior = canvas.pages.revision();
        assert!(!decorate(&mut canvas, "ratio", "0.01", 4.));
        assert_eq!(canvas.pages.revision(), prior);
    }
}
