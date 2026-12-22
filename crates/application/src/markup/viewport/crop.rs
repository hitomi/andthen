//! A crop is local to one editing window. Moving its handles only changes
//! the GPUI mask. Publishing a new base and changing the document happen
//! together, after the platform confirms it can supply the requested pixels.
use super::*;
use andthen_core::graphics::selection::{CropDrag, andthen_crop_begin, andthen_crop_update};

#[derive(Clone, Copy)]
pub(super) struct Draft {
    full: Rect,
    pub(super) rect: Rect,
    drag: Option<CropDrag>,
    revision: u64,
    prior_zoom: f64,
    prior_offset: Point,
}

impl Screen {
    pub(super) fn start_crop(&mut self, canvas: &Canvas) -> bool {
        if self.draft.is_some() {
            return false;
        }
        self.draft = Some(Draft {
            full: canvas.page().full(),
            rect: canvas.page().crop(),
            drag: None,
            revision: canvas.pages.revision(),
            prior_zoom: self.zoom,
            prior_offset: self.offset,
        });
        // Start with every handle accessible, even after zooming and panning
        // a previous crop. The normal editor's view is restored on exit.
        self.zoom = -1.;
        self.offset = Point::default();
        true
    }
}

impl Draft {
    pub(super) fn publishable(&self, canvas: &Canvas) -> bool {
        let page = canvas.page();
        let size = Point::new(self.rect.width, self.rect.height);
        !canvas.unfinished()
            && self.revision == canvas.pages.revision()
            && self.full == page.full()
            && andthen_crop_valid(page.sheet.original, self.rect)
            && (!page.sheet.framed
                || !page.sheet.enabled
                || output(page.sheet.style, size).is_some())
    }
}

pub fn cropping(id: u64) -> bool {
    EDITORS.with_borrow(|editors| editors.get(&id).is_some_and(|s| s.draft.is_some()))
}

pub fn begin_crop(id: u64, art: &Artwork) -> bool {
    let canvas = art.read();
    !canvas.unfinished() && begin(id, &canvas)
}
fn begin(id: u64, canvas: &Canvas) -> bool {
    EDITORS.with_borrow_mut(|editors| {
        editors
            .get_mut(&id)
            .is_some_and(|screen| screen.start_crop(canvas))
    })
}

pub fn cancel_crop(id: u64) {
    EDITORS.with_borrow_mut(|editors| {
        if let Some(screen) = editors.get_mut(&id)
            && let Some(draft) = screen.draft.take()
        {
            screen.zoom = draft.prior_zoom;
            screen.offset = draft.prior_offset;
        }
    });
}

#[derive(Clone, Copy)]
pub enum Crop {
    Reset,
    Down(Point),
    Drag(Point),
    Up(Point),
}

impl Screen {
    pub(super) fn adjust_crop(&mut self, input: Crop) -> Option<bool> {
        if self.draft.is_none() && self.presented.as_ref().is_some_and(|v| v.texture.cropping) {
            return Some(false);
        }
        let draft = self.draft.as_mut()?;
        // Ignore old pointer events between the request and the actual
        // presentation of the full image. Never leak them into drawing.
        let Some(view) = self.presented.as_mut().filter(|p| p.texture.cropping) else {
            return Some(false);
        };
        let frame = view.render.geometry.image;
        let convert = |p: Point| Point::new(p.x, view.height - p.y);
        let before = draft.rect;
        match input {
            Crop::Reset => {
                draft.drag = None;
                draft.rect = draft.full;
            }
            Crop::Down(p) => {
                let drag = andthen_crop_begin(draft.full, draft.rect, frame, convert(p));
                draft.drag = (drag.mode != 0).then_some(drag);
            }
            Crop::Drag(p) | Crop::Up(p) => {
                let Some(drag) = draft.drag else {
                    return Some(false);
                };
                if matches!(input, Crop::Up(_)) {
                    draft.drag = None;
                }
                draft.rect = andthen_crop_update(drag, draft.full, frame, convert(p));
            }
        }
        if before == draft.rect {
            return Some(false);
        }
        let projected = andthen_crop_box(draft.full, draft.rect, frame);
        view.scene.crop = Some(project(projected, view.height));
        view.scene.size = format!("{} × {}", draft.rect.width as u32, draft.rect.height as u32);
        Some(true)
    }
}

pub fn adjust_crop(id: u64, input: Crop) -> Option<bool> {
    EDITORS.with_borrow_mut(|editors| editors.get_mut(&id)?.adjust_crop(input))
}

#[repr(u8)]
#[derive(PartialEq, Debug)]
pub enum CropStatus {
    Invalid,
    Unchanged,
    Committed,
    MissingPixels,
}

// Never expose history pages or hold RefCell borrows across pixel preparation.
// A nested edit invalidates both the candidate and its returned bitmap.
pub fn restore(art: &Artwork, redo: bool, prepare: impl FnOnce(Rect) -> bool) -> CropStatus {
    let (revision, prior, next, full) = {
        let c = art.read();
        if c.unfinished() {
            return CropStatus::Invalid;
        }
        let Some(candidate) = c.pages.candidate(redo) else {
            return CropStatus::Unchanged;
        };
        (
            c.pages.revision(),
            c.page().crop(),
            candidate.crop(),
            candidate.full(),
        )
    };
    if prior != next && !prepare(native_crop(full, next)) {
        return CropStatus::MissingPixels;
    }
    let mut canvas = art.change();
    if canvas.unfinished() || canvas.pages.revision() != revision {
        return CropStatus::Invalid;
    }
    let action = if redo { Action::Redo } else { Action::Undo };
    if canvas.apply(action, Default::default(), &[], &[]).0 != gestures::Effect::Redraw {
        return CropStatus::Invalid;
    }
    canvas.changed();
    CropStatus::Committed
}

fn native_crop(full: Rect, rect: Rect) -> Rect {
    Rect::new(rect.x, full.height - rect.top(), rect.width, rect.height)
}

pub fn finish_crop(id: u64, art: &Artwork, prepare: impl FnOnce(Rect) -> bool) -> CropStatus {
    let Some(draft) = EDITORS.with_borrow(|editors| editors.get(&id)?.draft) else {
        return CropStatus::Invalid;
    };
    let canvas = art.read();
    if !draft.publishable(&canvas) {
        return CropStatus::Invalid;
    }
    if canvas.page().crop() == draft.rect {
        cancel_crop(id);
        return CropStatus::Unchanged;
    }
    drop(canvas);
    let Some(metrics) = art.metrics() else {
        return CropStatus::Invalid;
    };
    if !prepare(native_crop(draft.full, draft.rect)) {
        return CropStatus::MissingPixels;
    }
    // The callback only crops a CGImage. It cannot access the canvas and
    // cannot commit a draft that was cancelled/replaced while it ran.
    if !draft.publishable(&art.read())
        || !EDITORS.with_borrow(|editors| {
            editors
                .get(&id)
                .and_then(|s| s.draft)
                .is_some_and(|current| {
                    current.revision == draft.revision && current.rect == draft.rect
                })
        })
    {
        return CropStatus::Invalid;
    }
    if !commands::commit_crop(&mut art.change(), draft.rect, &metrics) {
        return CropStatus::Invalid;
    }
    cancel_crop(id);
    CropStatus::Committed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(canvas: &Canvas) -> (u64, Rect) {
        let id = token();
        let request = Request {
            size: Point::new(970., 700.),
            backing: 2.,
            generation: 0,
            pin: false,
        };
        EDITORS.with_borrow_mut(|m| m.insert(id, Screen::default()));
        assert!(begin(id, canvas));
        let plan =
            EDITORS.with_borrow_mut(|m| m.get_mut(&id).unwrap().prepare(canvas, request).unwrap());
        assert!(displayed(id, plan.ticket));
        let g = plan.geometry.image;
        (
            id,
            Rect::new(g.x, request.size.y - g.top(), g.width, g.height),
        )
    }

    #[test]
    fn invalidated_draft_does_not_publish_prepared_pixels() {
        let art = Artwork::testing(Canvas::new(Page {
            sheet: Sheet {
                original: Point::new(420., 330.),
                ..Default::default()
            },
            ..Default::default()
        }));
        let (id, frame) = start(&art.read());
        let at = |delta| Point::new(frame.x + delta, frame.y + delta);
        adjust_crop(id, Crop::Down(at(30.)));
        assert_eq!(adjust_crop(id, Crop::Up(at(60.))), Some(true));
        let status = finish_crop(id, &art, |_| {
            cancel_crop(id);
            true
        });
        assert_eq!(status, CropStatus::Invalid);
        assert_eq!(art.read().pages.revision(), 0);
        assert!(!cropping(id));
        release(id);
    }

    #[test]
    fn native_crop_failure_keeps_the_mask_and_retry_is_a_single_undo_step() {
        let canvas = Artwork::testing(Canvas::new(Page {
            sheet: Sheet {
                original: Point::new(420., 330.),
                ..Default::default()
            },
            masks: vec![Rect::new(0., 0., 0.05, 0.05)],
            ..Default::default()
        }));
        assert_eq!(canvas.visible_masks(), 1);
        let (first, frame) = start(&canvas.read());
        let (other, _) = start(&canvas.read());
        let at = |x: f64, y: f64| Point::new(frame.x + x, frame.y + y);
        assert_eq!(adjust_crop(first, Crop::Down(at(25., 30.))), Some(false));
        assert_eq!(adjust_crop(first, Crop::Drag(at(125., 75.))), Some(true));
        assert_eq!(adjust_crop(first, Crop::Up(at(132., 82.))), Some(true));
        assert_eq!(snapshot(first).unwrap().size, "214 × 104");
        assert_eq!(snapshot(other).unwrap().size, "420 × 330");
        assert_eq!(
            finish_crop(first, &canvas, |_| false),
            CropStatus::MissingPixels
        );
        assert_eq!(canvas.read().pages.revision(), 0);
        let mut out = Rect::default();
        assert_eq!(
            finish_crop(first, &canvas, |r| {
                out = r;
                true
            }),
            CropStatus::Committed
        );
        assert_eq!(out, Rect::new(50., 60., 214., 104.));
        assert_eq!(
            canvas.read().page().crop(),
            Rect::new(50., 166., 214., 104.)
        );
        assert_eq!(canvas.visible_masks(), 0);
        assert_eq!(
            finish_crop(other, &canvas, |_| panic!("stale draft requested pixels")),
            CropStatus::Invalid
        );
        assert_eq!(
            restore(&canvas, false, |_| false),
            CropStatus::MissingPixels
        );
        assert_eq!(canvas.read().pages.revision(), 1);
        assert_eq!(
            restore(&canvas, false, |r| {
                out = r;
                true
            }),
            CropStatus::Committed
        );
        assert_eq!(out, canvas.read().page().full());
        assert_eq!(canvas.visible_masks(), 1);
        assert_eq!(canvas.read().page().crop(), canvas.read().page().full());
        assert_eq!(
            restore(&canvas, true, |r| {
                out = r;
                true
            }),
            CropStatus::Committed
        );
        assert_eq!(out, Rect::new(50., 60., 214., 104.));
        release(first);
        release(other);
    }
}
