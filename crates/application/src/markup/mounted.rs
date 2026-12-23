//! Each interactive document has a single canvas and revision. The hit-test cache never owns pixels or text.
use super::*;
use crate::capture::scene::Lease;
use andthen_core::graphics::desktop::{Mask, Raster, offset, plan, project_mask};
use std::{cell::RefCell, rc::Rc};

#[derive(Default)]
struct Bounds {
    revision: Option<u64>,
    tokens: Vec<u64>,
    metrics: Rc<[Metrics]>,
}

/// Cached bounds are specific to one artwork. A same-looking new document
/// can have a different selection, revision and text composition.
pub struct PointerLayout {
    pub art: Artwork,
    pub scene: Lease,
}

impl PointerLayout {
    pub fn new(art: Artwork, scene: Lease) -> Self {
        Self { art, scene }
    }
    pub fn pixels(&self) -> Point {
        let crop = self.art.read().page().crop();
        Point::new(crop.width, crop.height)
    }
    pub fn composing(&self) -> bool {
        self.art.read().edit.is_some()
    }
}

/// The document is confined to the UI thread. Workers receive immutable snapshots.
#[derive(Clone)]
pub struct Artwork(Rc<Document>);

type Measure = dyn Fn(&str, Point, f64, bool) -> Rect;

struct Document {
    canvas: RefCell<Canvas>,
    cache: RefCell<Bounds>,
    measure: Box<Measure>,
}

impl Canvas {
    pub(super) fn unfinished(&self) -> bool {
        self.edit.is_some() || self.draft.is_some() || self.pages.editing()
    }
}

impl Artwork {
    pub fn abandon_label(&self) {
        self.change().edit = None;
    }
    pub fn editing_text(&self) -> bool {
        self.read().edit.is_some()
    }
    pub fn wheel(&self, point: Point, scale: f64, delta: i64, time: f64) -> Option<f64> {
        use gestures::{Effect, Input};
        if delta == 0
            || scale <= 0.
            || ![point.x, point.y, scale, time]
                .iter()
                .all(|v| v.is_finite())
        {
            return None;
        }
        let metrics = self.metrics()?;
        let mut canvas = self.change();
        if canvas.unfinished() {
            return None;
        }
        let revision = canvas.pages.revision();
        let input = Input {
            point,
            scale,
            steps: delta,
            time,
            tool: canvas.tools.tool,
            style: canvas.ink(),
            ..Default::default()
        };
        let (effect, value) = canvas.apply(Action::Wheel, input, &metrics, &[]);
        if canvas.pages.revision() != revision {
            canvas.changed();
        }
        matches!(effect, Effect::Wheel | Effect::NumberPreview).then_some(value)
    }
    pub fn clear_tool(&self) {
        let mut canvas = self.change();
        canvas.pages.end_style();
        canvas.pages.end_wheel();
        canvas.apply(
            Action::Clear,
            gestures::Input {
                tool: SELECT,
                ..Default::default()
            },
            &[],
            &[],
        );
    }
    pub fn nondefault_tool(&self) -> bool {
        let c = self.read();
        c.cursor_tool() != SELECT || c.has_selection()
    }
    pub(super) fn new(
        canvas: Canvas,
        measure: impl Fn(&str, Point, f64, bool) -> Rect + 'static,
    ) -> Self {
        Self(Rc::new(Document {
            canvas: RefCell::new(canvas),
            cache: RefCell::default(),
            measure: Box::new(measure),
        }))
    }
    #[cfg(test)]
    pub(super) fn testing(canvas: Canvas) -> Self {
        fn measure(_: &str, _: Point, _: f64, _: bool) -> Rect {
            Rect::default()
        }
        Self::new(canvas, measure)
    }

    pub fn read(&self) -> std::cell::Ref<'_, Canvas> {
        self.0.canvas.borrow()
    }
    pub fn change(&self) -> std::cell::RefMut<'_, Canvas> {
        self.0.canvas.borrow_mut()
    }
    /// The owning pin can checkpoint only a settled revision. Native IME
    /// composition is represented by the document's open text edit.
    pub fn edit_state(&self) -> (u64, bool) {
        let c = self.read();
        (c.pages.revision(), c.unfinished())
    }
    pub fn same(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    pub(super) fn measure(&self, mark: &Mark) -> Metrics {
        mark.metrics(|text, point, font, centered| (self.0.measure)(text, point, font, centered))
    }

    /// Never lend a document borrow across the platform's glyph layout.
    pub fn metrics(&self) -> Option<Rc<[Metrics]>> {
        let (revision, marks) = {
            let canvas = self.read();
            let cache = self.0.cache.borrow();
            let revision = canvas.pages.revision();
            if cache.revision == Some(revision) && cache.metrics.len() == canvas.page().marks.len()
            {
                return Some(cache.metrics.clone());
            }
            (revision, canvas.page().marks.clone())
        };
        let mut tokens = Vec::with_capacity(marks.len());
        let mut metrics = Vec::with_capacity(marks.len());
        for (i, mark) in marks.iter().enumerate() {
            tokens.push(mark.token);
            let existing = {
                let cache = self.0.cache.borrow();
                (cache.tokens.get(i) == Some(&mark.token)).then(|| cache.metrics[i])
            };
            // A native text layout can call into the host. Keep only the
            // immutable layer alive, no active borrow of the document/cache.
            metrics.push(existing.unwrap_or_else(|| self.measure(mark)));
        }
        if revision != self.read().pages.revision() || marks.len() != self.read().page().marks.len()
        {
            return None;
        }
        let metrics = Rc::from(metrics);
        *self.0.cache.borrow_mut() = Bounds {
            revision: Some(revision),
            tokens,
            metrics: Rc::clone(&metrics),
        };
        Some(metrics)
    }
}

/// Operations requiring a new viewport or a file picker are explicit.
#[derive(PartialEq, Eq, Debug)]
pub enum Update {
    None,
    Redraw,
    Watermark,
    RestorePixels { redo: bool },
    InvalidLayout,
}

impl PointerLayout {
    pub fn command(&self, op: &str, field: &str, value: &str, time: f64) -> Update {
        use gestures::{Effect, Input};
        let mut c = self.art.change();
        let scene = self.scene.read();
        if scene.toolbar().0
            || scene.gesture_active()
            || c.draft.is_some()
            || (op != "style" && c.edit.is_some())
        {
            return Update::None;
        }
        let mut input = Input {
            tool: c.tools.tool,
            style: c.ink(),
            ..Default::default()
        };
        let action = match op {
            "tool" | "bind" => {
                let Some(index) = tools::NAMES.iter().position(|k| *k == field) else {
                    return Update::None;
                };
                c.pages.end_style();
                c.pages.end_wheel();
                input.tool = if op == "tool" && c.tools.tool == index as u8 {
                    SELECT
                } else {
                    index as u8
                };
                Action::Clear
            }
            "style" => {
                let Some(ink) = input.style.change(field, value) else {
                    return Update::None;
                };
                if ink == input.style {
                    return Update::None;
                }
                input.style = ink;
                if field == "next" || c.edit.is_some() {
                    Action::Ink
                } else {
                    Action::Style
                }
            }
            "delete" => {
                let Some(selected) = c.toolbar().delete else {
                    return Update::None;
                };
                if scene.picking() || Uuid::parse_str(field).ok() != Some(selected) {
                    return Update::None;
                }
                Action::Delete
            }
            "correct" => {
                c.pages.end_style();
                Action::Correct
            }
            "undo" | "redo" => {
                let redo = op == "redo";
                c.pages.end_style();
                c.pages.end_wheel();
                let Some(next) = c.pages.candidate(redo) else {
                    return Update::None;
                };
                if c.page().crop() != next.crop() {
                    return Update::RestorePixels { redo };
                }
                if redo { Action::Redo } else { Action::Undo }
            }
            "canvas" => {
                // Presets may read workspace state. No scene borrow is
                // needed once the foreground action has been accepted.
                drop(scene);
                return if viewport::decorate(&mut c, field, value, time) {
                    Update::Redraw
                } else {
                    Update::InvalidLayout
                };
            }
            _ => return Update::None,
        };
        let before = c.pages.revision();
        let effect = c.apply(action, input, &[], &[]).0;
        if effect == Effect::Ignored {
            return Update::None;
        }
        if c.pages.revision() != before {
            c.changed()
        }
        if action == Action::Clear && input.tool == WATERMARK && c.watermark.is_none() {
            Update::Watermark
        } else {
            Update::Redraw
        }
    }
}

/// Re-project from the last actual mask edit, not from prior outward
/// rounding. This keeps all covered pixels hidden on mixed-scale displays
/// without letting repeated resizing grow a mask across the source.
pub(super) fn region(
    canvas: &mut Canvas,
    displays: &[Raster],
    old: Rect,
    next: Rect,
    size: Point,
) -> bool {
    let prior = plan(displays, old, None);
    let after = plan(displays, next, None);
    let sheet = &canvas.page().sheet;
    if canvas.unfinished()
        || sheet.framed
        || sheet.cropped
        || sheet.original != prior.size
        || !andthen_core::canvas::andthen_image_size_valid(size.x, size.y)
        || prior.count == 0
        || after.count == 0
        || after.size != size
        || prior.scale <= 0.
        || after.scale <= 0.
    {
        return false;
    }
    let shift = offset(displays, old, next, after.scale);
    let mut cache = std::collections::HashMap::new();
    canvas.reframe(
        size,
        after.scale / prior.scale,
        shift,
        |mark, mut result| {
            let (origin, from, to) = if mark.has_origin {
                (mark.origin, mark.from, mark.to)
            } else {
                (old, mark.start, mark.end)
            };
            if origin == next {
                result.has_origin = false;
                result.start = from;
                result.end = to;
                return result;
            }
            let key = (origin, from, to);
            let (start, end) = match cache.get(&mark.id) {
                Some((k, value)) if *k == key => *value,
                _ => {
                    let mapped = project_mask(
                        displays,
                        origin,
                        next,
                        Mask {
                            start: from,
                            end: to,
                        },
                    );
                    let value = (mapped.start, mapped.end);
                    cache.insert(mark.id, (key, value));
                    value
                }
            };
            result.has_origin = true;
            result.origin = origin;
            result.from = from;
            result.to = to;
            result.start = start;
            result.end = end;
            result
        },
    );
    canvas.changed();
    true
}

impl Artwork {
    pub(crate) fn remap_region(&self, lease: &Lease, next: Rect, size: Point) -> bool {
        let scene = lease.read();
        region(
            &mut self.change(),
            scene.rasters(),
            scene.selection(),
            next,
            size,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn canvas() -> Canvas {
        Canvas::new(Page {
            sheet: Sheet {
                original: Point::new(120., 90.),
                ..Default::default()
            },
            ..Default::default()
        })
    }

    #[test]
    fn measuring_a_press_cannot_retarget_it_to_a_replacement_using_the_same_artwork() {
        let scene = Lease::default();
        assert!(scene.activate_editor());
        let weak = scene.downgrade();
        let mut c = canvas();
        c.import(Mark::new(TEXT, Point::new(8., 8.), c.ink()));
        let art = Artwork::new(c, move |_, _, _, _| {
            let scene = weak.upgrade().unwrap();
            let old = scene.editor().unwrap();
            scene.install_document(old.art.clone(), old.base.clone());
            Rect::default()
        });
        scene.install_document(
            art.clone(),
            std::sync::Arc::new(image::RgbaImage::new(120, 90)),
        );
        assert!(scene.press_metrics(&art).is_none());
        assert_eq!(scene.press_metrics(&art).unwrap().len(), 1);
        scene.release_editor();
        assert!(scene.press_metrics(&art).is_none());
    }

    #[test]
    fn native_measurement_is_shared_by_hosts_and_only_reissued_for_changed_glyphs() {
        use std::cell::Cell;
        thread_local! { static CALLS: Cell<usize> = const { Cell::new(0) }; }
        fn measure(_: &str, _: Point, _: f64, _: bool) -> Rect {
            CALLS.set(CALLS.get() + 1);
            Rect::default()
        }
        let mut c = canvas();
        let letter = Mark::new(TEXT, Point::new(8., 8.), c.ink());
        let line = Mark::new(LINE, Point::new(16., 16.), c.ink());
        c.import(letter.clone());
        c.import(line);
        let art = Artwork::new(c, measure);
        let host = PointerLayout::new(art.clone(), Lease::default());
        let initial = art.metrics().unwrap();
        assert!(Rc::ptr_eq(&initial, &host.art.metrics().unwrap()));
        assert_eq!(CALLS.get(), 1);

        // Hydrating a second label doesn't advance the edit revision.
        let mut next = Mark::new(TEXT, Point::new(60., 60.), letter.shape.style);
        next.text = "1".into();
        art.change().import(next);
        assert_eq!(host.art.metrics().unwrap().len(), 3);
        assert_eq!(CALLS.get(), 2);

        let mut edited = letter;
        edited.text = "标注".into();
        assert!(host.art.change().write(Some(0), edited, 0, 0.));
        assert_eq!(art.metrics().unwrap().len(), 3);
        assert_eq!(CALLS.get(), 3);
    }

    #[test]
    fn active_composition_and_stale_menu_cannot_replace_or_remove_a_mark() {
        let mut c = canvas();
        let mark = Mark::new(TEXT, Point::new(12., 25.), c.ink());
        let id = Uuid::from_bytes(mark.shape.id);
        c.import(mark.clone());
        c.selected = Some(0);
        c.edit = Some((Some(0), mark));
        let art = Artwork::testing(c);
        let tools = PointerLayout::new(art.clone(), Lease::default());
        let command = |op: &str, key: &str, value: &str| tools.command(op, key, value, 0.);
        assert_eq!(command("tool", "椭圆", ""), Update::None);
        assert_eq!(command("delete", &id.to_string(), ""), Update::None);
        assert_eq!(command("style", "fontSize", "41"), Update::Redraw);
        assert_eq!(art.read().pages.revision(), 0);
        assert!(tools.composing());
        assert!(art.nondefault_tool());
        assert_eq!(art.edit_state(), (0, true));
        art.change().edit = None;
        art.change().pages.begin_style();
        assert_eq!(art.edit_state(), (0, true));
        art.change().pages.end_style();
        assert_eq!(art.edit_state(), (0, false));
        assert_eq!(
            command("delete", &Uuid::nil().to_string(), ""),
            Update::None
        );
        assert_eq!(command("delete", &id.to_string(), ""), Update::Redraw);
        assert!(art.read().page().marks.is_empty());
        assert_eq!(command("undo", "", ""), Update::Redraw);
        assert_eq!(art.read().page().marks[0].shape.id, *id.as_bytes());
        assert_eq!(command("tool", "椭圆", ""), Update::Redraw);
        assert_eq!(command("bind", "椭圆", ""), Update::Redraw);
        assert_eq!(art.read().cursor_tool(), OVAL);
        assert!(art.nondefault_tool());
        assert_eq!(command("tool", "椭圆", ""), Update::Redraw);
        assert_eq!(art.read().cursor_tool(), SELECT);
        assert!(!art.nondefault_tool());
    }

    #[test]
    fn undo_crop_waits_for_native_image_before_moving_the_stack() {
        let art = Artwork::testing(canvas());
        let tools = PointerLayout::new(art.clone(), Lease::default());
        let crop = Rect::new(22., 10., 45., 18.);
        assert!(commands::commit_crop(&mut art.change(), crop, &[]));
        assert_eq!(
            tools.command("undo", "", "", 0.),
            Update::RestorePixels { redo: false }
        );
        assert_eq!(art.read().page().crop(), crop);
        assert!(art.read().pages.candidate(false).is_some());
    }

    #[test]
    fn mixed_scale_round_trip_restores_mask_endpoints_and_rejects_wrong_pixels() {
        let mut c = canvas();
        let mut mark = Mark::new(MOSAIC, Point::new(33., 18.), c.ink());
        mark.shape.end = Point::new(50., 53.);
        let initial = mark.shape;
        c.import(mark);
        let old = Rect::new(-120., 0., 120., 90.);
        let next = Rect::new(-111., 0., 141., 90.);
        let screens = [
            Raster {
                frame: old,
                scale: 1.,
                width: 120.,
                height: 90.,
            },
            Raster {
                frame: Rect::new(0., 0., 120., 90.),
                scale: 2.,
                width: 240.,
                height: 180.,
            },
        ];
        assert!(!region(&mut c, &screens, old, next, Point::new(140., 90.)));
        assert!(!c.page().marks[0].shape.has_origin);
        assert!(region(
            &mut c,
            &screens,
            old,
            next,
            plan(&screens, next, None).size
        ));
        let changed = c.page().marks[0].shape;
        assert!(changed.has_origin);
        assert_eq!(changed.origin, old);
        assert!(region(&mut c, &screens, next, old, Point::new(120., 90.)));
        let restored = c.page().marks[0].shape;
        assert!(!restored.has_origin);
        assert_eq!(restored.start, initial.start);
        assert_eq!(restored.end, initial.end);
    }
}
