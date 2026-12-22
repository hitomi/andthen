//! Editing decisions are platform-independent.
use super::{
    gestures::{Effect, Input},
    *,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Press,
    Move,
    End,
    Clear,
    Style,
    Delete,
    Correct,
    Watermark,
    Editing,
    CancelText,
    CommitText,
    Wheel,
    EndWheel,
    Undo,
    Redo,
    Ink,
}
impl Canvas {
    pub(super) fn apply(
        &mut self,
        action: Action,
        mut input: Input,
        metrics: &[Metrics],
        bytes: &[u8],
    ) -> (Effect, f64) {
        use Effect::*;
        // A number-size hint is visual only. It must never enter the page,
        // selection, edit-state or the revision used by export and undo.
        let hide_number = self.number_hint.take().is_some();
        let number = input.style.next;
        input.style.next = 0;

        let effect = match action {
            Action::Press => {
                self.next = number.min(99999);
                let effect = self.press(input, metrics);
                if let Some(drag) = &self.draft
                    && drag.index.is_some()
                {
                    self.tools.ink = drag.preview.shape.style;
                }
                effect
            }
            Action::Move | Action::End => self.drag(input, action == Action::End),
            Action::Clear => {
                if input.tool > WATERMARK {
                    return (Ignored, 0.);
                }
                self.tools.tool = input.tool;
                self.tools.correction = SELECT;
                self.draft = None;
                self.selected = None;
                Redraw
            }
            Action::Ink => {
                self.next = number.min(99999);
                self.tools.ink = input.style;
                Redraw
            }
            Action::Style => {
                self.tools.ink = input.style;
                self.draft = None;
                if let Some(k) = self.selected
                    && let Some(mark) = self.page().marks.get(k)
                {
                    let mut mark = (**mark).clone();
                    mark.shape.style = input.style;
                    self.write(Some(k), mark, 0, 0.);
                }
                Redraw
            }
            Action::Delete => {
                if let Some(k) = self.selected.take()
                    && k < self.page().marks.len()
                {
                    self.draft = None;
                    self.pages.end_style();
                    let mut p = self.page().clone();
                    p.marks.remove(k);
                    self.pages.replace(p, 0, 0.);
                    Redraw
                } else {
                    Ignored
                }
            }
            Action::Correct => {
                if let Some(fixed) = self.page().marks.last().and_then(|m| m.corrected()) {
                    self.draft = None;
                    self.pages.end_style();
                    self.write(Some(self.page().marks.len() - 1), fixed, 0, 0.);
                    Redraw
                } else {
                    Ignored
                }
            }
            Action::Watermark => {
                self.watermark = Some(Arc::from(bytes));
                if let Some(k) = self.selected
                    && let Some(mark) = self.page().marks.get(k)
                    && mark.shape.tool == WATERMARK
                {
                    let mut mark = (**mark).clone();
                    mark.watermark.clone_from(&self.watermark);
                    self.pages.end_style();
                    self.write(Some(k), mark, 0, 0.);
                }
                Redraw
            }
            Action::Editing => {
                if let Some((_, mark)) = &self.edit {
                    self.tools.ink = mark.shape.style;
                }
                self.selected = None;
                Redraw
            }
            Action::CancelText => {
                self.edit = None;
                Redraw
            }
            Action::CommitText => {
                self.finish_text(input, std::str::from_utf8(bytes).unwrap_or_default())
            }
            Action::Wheel => {
                return self.wheel(input, metrics);
            }
            Action::EndWheel => {
                self.pages.end_wheel();
                if hide_number { Redraw } else { Ignored }
            }
            Action::Undo | Action::Redo => {
                if self.pages.restore(action == Action::Redo, |_| true) {
                    self.draft = None;
                    self.selected = None;
                    Redraw
                } else {
                    Ignored
                }
            }
        };

        (effect, 0.)
    }
}

impl Canvas {
    pub(crate) fn pointer_event(
        &mut self,
        op: Action,
        mut input: Input,
        metrics: &[Metrics],
    ) -> Effect {
        if op == Action::Press && metrics.len() != self.page().marks.len() {
            return Effect::Ignored;
        }
        input.tool = self.tools.tool;
        input.style = self.ink();
        let revision = self.pages.revision();
        let effect = self.apply(op, input, metrics, &[]).0;
        if self.pages.revision() != revision {
            self.changed();
        }
        effect
    }
}

pub(super) fn backdrop(canvas: &mut Canvas, style: Sheet, key: u64, time: f64) {
    canvas.pages.end_style();
    let mut next = canvas.page().clone();
    if style.enabled {
        next.sheet.style = style.style;
        next.sheet.window = style.window;
        next.sheet.enabled = true;
    }
    next.sheet.framed = style.enabled;
    next.sheet.source = style.source;
    canvas.pages.replace(next, key, time);
}

pub(super) fn commit_crop(canvas: &mut Canvas, rect: Rect, metrics: &[Metrics]) -> bool {
    if metrics.len() != canvas.page().marks.len()
        || !andthen_core::canvas::andthen_crop_valid(canvas.page().sheet.original, rect)
    {
        return false;
    }
    let next = canvas.page().crop_to(rect, metrics);
    canvas.pages.replace(next, 0, 0.);
    canvas.changed();
    canvas.selected = None;
    canvas.draft = None;
    true
}
