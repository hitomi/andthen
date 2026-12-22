//! One GPUI input session borrows only the native view geometry. Its text,
//! marked range and fitted anchor never pass through the window host.
use super::*;
use crate::capture::inline::Input;
use andthen_application::markup::{
    Artwork,
    label::{Label, Resolution},
};
use gpui::{FontWeight, SharedString, px};

#[derive(Clone, Copy, PartialEq)]
struct Metrics {
    image: Rect,
    bounds: Rect,
    pixels: Point,
    anchor: Point,
    font: f64,
    color: u32,
    number: bool,
    existing: bool,
}
impl Metrics {
    fn new(label: &Label, image: Rect, bounds: Rect) -> Self {
        let ink = label.ink();
        let component = |channel: f64| (channel.clamp(0., 1.) * 255.).round() as u32;
        let color = (component(ink.color.red) << 16)
            | (component(ink.color.green) << 8)
            | component(ink.color.blue);
        Self {
            image,
            bounds,
            pixels: label.pixels,
            anchor: label.anchor,
            font: ink.font,
            color,
            number: label.number,
            existing: label.existing,
        }
    }
}

pub(in crate::capture) enum AfterComposition {
    Deliver(andthen_application::capture::delivery::Destination),
    Record,
}

pub(super) struct Draft {
    pending: Option<AfterComposition>,
    pub(super) parent: Option<Panel>,
    owner: u64,
    label: Label,
    metrics: Metrics,
    start: Point,
    text: SharedString,
    marked: bool,
    fit: bool,
}
impl Draft {
    pub(super) fn notify(&self) {
        crate::capture::host::label_changed(self.owner, &self.label)
    }
    pub(super) fn abort(&self) {
        self.label.resolve(None);
    }
    fn size(&self) -> f64 {
        (self.metrics.font * self.metrics.image.height / self.metrics.pixels.y).max(1.)
    }
    pub(super) fn projection(&self) -> State {
        State {
            mode: "input".into(),
            input: Some(Input {
                text: self.text.clone(),
                color: self.metrics.color,
                size: self.size() as f32,
                number: self.metrics.number,
            }),
            ..State::default()
        }
    }
    fn layout(&mut self, width: f64, lines: usize) -> Option<Rect> {
        let Metrics {
            image,
            bounds,
            pixels,
            anchor,
            number,
            existing,
            ..
        } = self.metrics;
        let bounds = image.intersection(bounds)?;
        let sx = image.width / pixels.x;
        let sy = image.height / pixels.y;
        let size = self.size();
        let h = lines as f64 * size * 1.25;
        let width_needed = (width + size + 16.)
            .max(if number { 52. } else { 110. })
            .ceil()
            .min(bounds.width);
        let height = (h + 12.).max(36.).ceil().min(bounds.height);
        let point = if self.fit { anchor } else { self.start };
        let mut x = image.x + point.x * sx;
        let mut y = image.y + point.y * sy;
        if !existing && self.fit {
            x = x.min(bounds.right() - width.max(size) - 4.).max(bounds.x);
            y = y.max(bounds.y + h + 4.).min(bounds.top());
            self.start = if bounds == image {
                self.label
                    .fitted_anchor(Point::new((width.max(size) + 4.) / sx, (h + 4.) / sy))
            } else {
                Point::new((x - image.x) / sx, (y - image.y) / sy)
            };
        }
        self.fit = false;
        let x = (x - if number { width_needed * 0.5 } else { 4. })
            .min(bounds.right() - width_needed)
            .max(bounds.x);
        let y = (y - if number { height * 0.5 } else { height - 4. })
            .min(bounds.top() - height)
            .max(bounds.y);
        let frame = Rect::new(x, y, width_needed, height);
        let parent = self.parent.as_ref()?;
        Some(parent.screen_rect(andthen_capture_align(bounds, parent.scale(), frame)))
    }
}

pub(in crate::capture) fn measure(token: u64, w: &Window) {
    let Some((text, size)) = STAGES.with_borrow(|m| {
        let Content::Input(field) = &m.get(&token)?.content else {
            return None;
        };
        Some((field.text.clone(), field.size() as f32))
    }) else {
        return;
    };
    let mut style = w.text_style();
    style.font_weight = FontWeight::MEDIUM;
    let mut lines = 0;
    let mut width = 0f32;
    for line in text.split('\n') {
        lines += 1;
        if !line.is_empty() {
            let run = style.to_run(line.len());
            let shape = w
                .text_system()
                .shape_line(line.to_owned().into(), px(size), &[run], None);
            width = width.max(f32::from(shape.width));
        }
    }
    STAGES.with_borrow_mut(|m| {
        let Some(stage) = m.get_mut(&token) else {
            return;
        };
        let Content::Input(field) = &mut stage.content else {
            return;
        };
        let rect = field.layout(width.into(), lines);
        stage.hidden = rect.is_none();
        if let Some(frame) = rect {
            stage.frame = frame;
        }
    });
    overlay::defer_stage(Action::Fit(token));
}

pub(in crate::capture) fn changed(token: u64, text: SharedString, marked: bool, w: &Window) {
    STAGES.with_borrow_mut(|m| {
        if let Some(Stage {
            content: Content::Input(field),
            ..
        }) = m.get_mut(&token)
        {
            field.text = text;
            field.marked = marked;
            field.fit = true;
        }
    });
    measure(token, w);
    if !marked {
        overlay::defer_stage(Action::ResumeText(token));
    }
}

// Queue at most one explicit intent on this exact input session. Dropping
// the draft cancels the intent. A fresh owner is looked up after remount.
pub(in crate::capture) fn wait_for_ime(art: &Artwork, action: AfterComposition) -> bool {
    let Some(id) = token_for(art) else {
        return false;
    };
    let queued = STAGES.with_borrow_mut(|m| {
        let Some(Stage {
            content: Content::Input(field),
            ..
        }) = m.get_mut(&id)
        else {
            return false;
        };
        if !field.marked {
            return false;
        }
        field.pending = Some(action);
        true
    });
    if queued {
        present(id, true);
    }
    queued
}

pub(super) fn resume(id: u64) {
    let action = STAGES.with_borrow_mut(|m| {
        let Content::Input(field) = &mut m.get_mut(&id)?.content else {
            return None;
        };
        if field.parent.is_none() || field.marked {
            return None;
        }
        Some((field.owner, field.pending.take()?))
    });
    if let Some((owner, action)) = action
        && request(id, true)
    {
        // Label::resolve checked the editing layer and document revision.
        // The host checks the live surface again before taking action.
        match action {
            AfterComposition::Deliver(code) => crate::capture::host::submit(owner, code),
            AfterComposition::Record => crate::capture::host::record(owner),
        }
    }
}

fn token_for(art: &Artwork) -> Option<u64> {
    STAGES.with_borrow(|m| {
        m.iter().find_map(|(&token, s)| match &s.content {
            Content::Input(input) if input.label.belongs_to(art) => Some(token),
            _ => None,
        })
    })
}

pub(in crate::capture) fn open(
    owner: u64,
    art: &Artwork,
    parent: Panel,
    image: Rect,
    bounds: Rect,
) -> bool {
    if token_for(art).is_some() {
        return false;
    }
    let Some((label, text)) = Label::open(art) else {
        return false;
    };
    let metrics = Metrics::new(&label, image, bounds);
    if metrics.pixels.x <= 0. || metrics.pixels.y <= 0. {
        label.resolve(None);
        return false;
    }
    let mut draft = Draft {
        pending: None,
        owner,
        parent: Some(parent),
        label,
        metrics,
        start: metrics.anchor,
        text: text.to_string().into(),
        marked: false,
        fit: true,
    };
    let Some(frame) = draft.layout(0., 1) else {
        draft.abort();
        return false;
    };
    draft.fit = true;
    let id = Stage::new(frame, Content::Input(Box::new(draft)), true).reserve();
    if !refresh(id) {
        finish(id, None);
        return false;
    }
    true
}

// A style command refreshes the metrics without replacing the live
// Textarea, its history, selection or ongoing composition.
pub(in crate::capture) fn layout(art: &Artwork, geometry: Option<(Rect, Rect)>) {
    let Some(id) = token_for(art) else {
        return;
    };
    let changed = STAGES.with_borrow_mut(|m| {
        let Some(Stage {
            content: Content::Input(field),
            ..
        }) = m.get_mut(&id)
        else {
            return false;
        };
        let current = field.metrics;
        let (image, bounds) = geometry.unwrap_or((current.image, current.bounds));
        let next = Metrics::new(&field.label, image, bounds);
        if current == next {
            return false;
        }
        field.fit |= current.font != next.font;
        field.metrics = next;
        true
    });
    if changed {
        refresh(id);
    }
}

pub(super) fn request(token: u64, commit: bool) -> bool {
    let Some((resolution, owner)) = STAGES.with_borrow(|m| {
        let stage = m.get(&token)?;
        let Content::Input(field) = &stage.content else {
            return None;
        };
        if commit && (field.marked || field.parent.is_none()) {
            return None;
        }
        let input = commit.then_some((field.text.as_ref(), field.start));
        Some((field.label.resolve(input), field.owner))
    }) else {
        // A click on a tool during IME pre-edit cannot finish the draft.
        // Restore the input panel as key, so the candidate list stays usable.
        present(token, true);
        return false;
    };
    match resolution {
        Resolution::InvalidNumber => {
            crate::capture::host::invalid_number(owner);
            present(token, true);
            false
        }
        Resolution::Closed | Resolution::Stale => {
            finish(token, Some(Event::Finish));
            resolution == Resolution::Closed
        }
    }
}

pub(in crate::capture) fn finish_text(art: &Artwork, commit: bool) -> bool {
    token_for(art).is_none_or(|id| request(id, commit))
}

/// Keep the *same* Textarea entity and GPUI window during display changes.
/// Its selection, pre-edit range and undo history remain valid. Neither the
/// IME nor the application is asked to resolve the in-progress label.
pub(super) fn park(art: &Artwork) {
    let Some(id) = token_for(art) else { return };
    let detached = STAGES.with_borrow_mut(|m| {
        let s = m.get_mut(&id)?;
        let Content::Input(draft) = &mut s.content else {
            return None;
        };
        s.hidden = true;
        Some((draft.parent.take()?, s.window.clone()?))
    });
    if let Some((parent, child)) = detached {
        parent.detach(&child);
        child.show(false, 1., false, false);
    }
}

pub(super) fn remount(art: &Artwork, owner: u64, parent: Panel, selection: Rect) {
    let Some(id) = token_for(art) else { return };
    let origin = parent.screen_rect(Rect::default());
    let frame = parent.frame();
    let image = Rect::new(
        selection.x - origin.x,
        selection.y - origin.y,
        selection.width,
        selection.height,
    );
    let bounds = Rect::new(0., 0., frame.width, frame.height);
    let child = STAGES.with_borrow_mut(|m| {
        let s = m.get_mut(&id)?;
        let Content::Input(draft) = &mut s.content else {
            return None;
        };
        if draft.parent.is_some() {
            return None;
        }
        draft.owner = owner;
        draft.parent = Some(parent.clone());
        draft.metrics = Metrics::new(&draft.label, image, bounds);
        // Retain the fitted anchor in original pixel coordinates.
        draft.fit = false;
        s.frame = draft.layout(0., 1)?;
        s.hidden = false;
        s.window.clone()
    });
    if let Some(child) = child {
        parent.mount(&child);
        refresh(id);
        overlay::defer_stage(Action::ResumeText(id));
        present(id, true);
    }
}
