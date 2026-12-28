//! The canvas owns the glyphs, including during IME composition. GPUI only
//! paints the editing affordances, projected from the same image-pixel layout.
use super::render::paragraph::{Layout, layout};
use crate::ui::theme::overlay;
use gpui::{prelude::*, *};
use gpui_component::history::History;
use skia_safe::{
    Rect,
    textlayout::{RectHeightStyle, RectWidthStyle, TextBox, TextDirection},
};
use std::{collections::HashMap, ops::Range, rc::Rc};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone)]
struct Draft {
    value: String,
    style: (f32, [u8; 4]),
    anchor: usize,
    caret: usize,
}

pub(super) struct TextInput {
    draft: Draft,
    // Undo entries keep font sizes in the grid where text editing started.
    scale: f32,
    history: History<Draft>,
    marked: Option<Range<usize>>,
    layout: Rc<Layout>,
    // Each screen has its own projection of the same text for native IME callbacks.
    views: HashMap<WindowId, (Point<Pixels>, f32)>,
}

impl TextInput {
    pub fn new(value: String, size: f32, color: [u8; 4]) -> Self {
        let caret = value.len();
        Self {
            layout: layout(&value, size, color),
            scale: 1.,
            draft: Draft {
                value,
                style: (size, color),
                anchor: caret,
                caret,
            },
            history: History::new().max_entries(super::HISTORY_LIMIT),
            marked: None,
            views: HashMap::new(),
        }
    }

    pub fn value(&self) -> &str {
        &self.draft.value
    }

    pub fn style(&self) -> (f32, [u8; 4]) {
        let (size, color) = self.draft.style;
        (size * self.scale, color)
    }

    pub fn rescale(&mut self, ratio: f32) {
        self.scale *= ratio;
        let (size, color) = self.style();
        self.layout = layout(self.value(), size, color);
    }

    pub fn set_style(&mut self, size: f32, color: [u8; 4], new_edit: bool, cx: &mut Context<Self>) {
        if new_edit || !self.changed() {
            self.checkpoint();
        }
        self.draft.style = (size / self.scale, color);
        self.layout = layout(self.value(), size, color);
        cx.notify();
    }

    fn changed(&self) -> bool {
        self.history
            .current()
            .is_some_and(|d| d.style != self.draft.style || d.value != self.draft.value)
    }

    // Keep IME composition and continuous style edits out of history until complete.
    fn checkpoint(&mut self) {
        if self.marked.is_some() {
            return;
        }
        if self.changed() {
            self.history.push(self.draft.clone());
        } else {
            // Preserve the current selection without discarding redo.
            self.history.replace_current(self.draft.clone());
        }
    }

    fn selection(&self) -> Range<usize> {
        let (a, b) = (self.draft.anchor, self.draft.caret);
        a.min(b)..a.max(b)
    }

    // Native ranges count UTF-16 code units. Draft selection uses byte offsets.
    fn utf16(&self, byte: usize) -> usize {
        self.value()[..byte].encode_utf16().count()
    }

    fn bytes(&self, range: Range<usize>) -> Range<usize> {
        let offset = |mut units: usize| {
            for (i, c) in self.value().char_indices() {
                if units < c.len_utf16() {
                    return i;
                }
                units -= c.len_utf16();
            }
            self.value().len()
        };
        offset(range.start)..offset(range.end)
    }

    fn boxes(&self, range: Range<usize>) -> Vec<TextBox> {
        self.layout.paragraph.get_rects_for_range(
            range,
            RectHeightStyle::Max,
            RectWidthStyle::Tight,
        )
    }

    // A trailing newline has no glyph box. Use its empty line's baseline.
    fn caret(&self, byte: usize) -> Rect {
        let prefix = &self.value()[..byte];
        let line = prefix.rsplit('\n').next().unwrap();
        if let Some((i, _)) = line.grapheme_indices(true).next_back()
            && let Some(b) = self
                .boxes(self.utf16(byte - line.len() + i)..self.utf16(byte))
                .last()
        {
            let x = if b.direct == TextDirection::LTR {
                b.rect.right
            } else {
                b.rect.left
            };
            return Rect::from_xywh(x, b.rect.top, 1., b.rect.height());
        }
        let m = self
            .layout
            .paragraph
            .get_line_metrics_at(prefix.matches('\n').count());
        let (top, height) = m.map_or((0., self.layout.size().1), |m| {
            ((m.baseline - m.ascent) as f32, m.height as f32)
        });
        Rect::from_xywh(0., top, 1., height)
    }

    fn hit(&self, x: f32, y: f32) -> usize {
        let pos = self
            .layout
            .paragraph
            .get_glyph_position_at_coordinate((x, y))
            .position
            .max(0) as usize;
        self.bytes(pos..pos).start
    }

    pub fn click(&mut self, p: skia_safe::Point, extend: bool, cx: &mut Context<Self>) {
        if self.marked.is_none() {
            let pos = self.hit(p.x - self.layout.margin, p.y);
            self.draft.caret = pos;
            if !extend {
                self.draft.anchor = pos;
            }
            cx.notify();
        }
    }

    fn refresh(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (size, color) = self.style();
        self.layout = layout(self.value(), size, color);
        if let Some(focus) = window.focused(cx) {
            window.notify_text_input_changed(&focus);
        }
        cx.notify();
    }

    fn replace(
        &mut self,
        range: Option<Range<usize>>,
        value: &str,
        selection: Option<Range<usize>>,
        composing: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection());
        self.checkpoint();
        let start = range.start;
        let end = start + value.len();
        self.draft.value.replace_range(range, value);
        self.marked = (composing && !value.is_empty()).then_some(start..end);
        let next = selection
            .map(|r| {
                let first = self.utf16(start);
                let length = value.encode_utf16().count();
                self.bytes(first + r.start.min(length)..first + r.end.min(length))
            })
            .unwrap_or(end..end);
        self.draft.anchor = next.start;
        self.draft.caret = next.end;
        self.checkpoint();
        self.refresh(window, cx);
    }

    fn adjacent(&self, back: bool, word: bool) -> usize {
        let (before, after) = self.value().split_at(self.draft.caret);
        match (back, word) {
            (true, true) => before
                .unicode_word_indices()
                .next_back()
                .map_or(0, |(i, _)| i),
            (false, true) => after
                .unicode_word_indices()
                .next()
                .map_or(self.value().len(), |(i, w)| before.len() + i + w.len()),
            (true, false) => before
                .grapheme_indices(true)
                .next_back()
                .map_or(0, |(i, _)| i),
            (false, false) => before.len() + after.graphemes(true).next().map_or(0, str::len),
        }
    }

    pub fn can_restore(&self, redo: bool) -> bool {
        if self.marked.is_some() {
            false
        } else if self.changed() {
            !redo
        } else if redo {
            self.history.can_forward()
        } else {
            self.history.can_back()
        }
    }

    pub fn restore(&mut self, redo: bool, window: &Window, cx: &mut Context<Self>) {
        if !self.can_restore(redo) {
            return;
        }
        self.checkpoint();
        if let Some(draft) = if redo {
            self.history.forward()
        } else {
            self.history.back()
        } {
            self.draft = draft;
            self.refresh(window, cx);
        }
    }

    pub fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked.is_some() || event.prefer_character_input {
            return;
        }
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        let primary = mods.secondary(cx);
        let word = if cfg!(windows) {
            mods.control
        } else {
            mods.alt
        };
        match key {
            "a" if primary => {
                self.draft.anchor = 0;
                self.draft.caret = self.value().len();
            }
            "c" | "x" if primary => {
                if !self.selection().is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        self.value()[self.selection()].to_owned(),
                    ));
                    if key == "x" {
                        self.replace_text_in_range(None, "", window, cx);
                    }
                }
            }
            "v" if primary => {
                if let Some(item) = cx.read_from_clipboard() {
                    self.paste(item, window, cx);
                }
            }
            "enter" => self.replace_text_in_range(None, "\n", window, cx),
            "backspace" | "delete" => {
                let mut range = self.selection();
                if range.is_empty() {
                    let next = self.adjacent(key == "backspace", word);
                    range = next.min(range.start)..next.max(range.end);
                }
                if !range.is_empty() {
                    self.replace(Some(range), "", None, false, window, cx);
                }
            }
            _ => {
                let i = self.draft.caret;
                let range = self.selection();
                let collapse = !mods.shift && !word && !primary && !range.is_empty();
                self.draft.caret = match key {
                    "left" if collapse => range.start,
                    "right" if collapse => range.end,
                    "left" | "right" if word || !primary => self.adjacent(key == "left", word),
                    "left" | "home" => self.value()[..i].rfind('\n').map_or(0, |p| p + 1),
                    "right" | "end" => self.value()[i..]
                        .find('\n')
                        .map_or(self.value().len(), |p| i + p),
                    "up" if primary => 0,
                    "down" if primary => self.value().len(),
                    "up" | "down" => {
                        let r = self.caret(i);
                        self.hit(
                            r.left,
                            if key == "up" {
                                r.top - 2.
                            } else {
                                r.bottom + 2.
                            },
                        )
                    }
                    _ => return,
                };
                if !mods.shift {
                    self.draft.anchor = self.draft.caret;
                }
            }
        }
        if let Some(focus) = window.focused(cx) {
            window.notify_text_selection_changed(&focus);
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = self.bytes(range);
        *adjusted = Some(self.utf16(bytes.start)..self.utf16(bytes.end));
        Some(self.value()[bytes].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let range = self.selection();
        Some(UTF16Selection {
            range: self.utf16(range.start)..self.utf16(range.end),
            reversed: self.draft.caret < self.draft.anchor,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.bytes(range);
        self.draft.anchor = range.start;
        self.draft.caret = range.end;
        if let Some(focus) = window.focused(cx) {
            window.notify_text_selection_changed(&focus);
        }
        cx.notify();
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked
            .as_ref()
            .map(|r| self.utf16(r.start)..self.utf16(r.end))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked.take().is_some() {
            self.checkpoint();
        }
        if let Some(focus) = window.focused(cx) {
            window.notify_text_input_changed(&focus);
        }
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(range.map(|r| self.bytes(r)), text, None, false, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(
            range.map(|r| self.bytes(r)),
            text,
            selection,
            true,
            window,
            cx,
        );
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let &(origin, scale) = self.views.get(&window.window_handle().window_id())?;
        let rect = if range.is_empty() {
            self.caret(self.bytes(range).start)
        } else {
            self.boxes(range).first()?.rect
        };
        Some(Bounds::new(
            origin + point(px(rect.left * scale), px(rect.top * scale)),
            size(
                px((rect.width() * scale).max(1.)),
                px(rect.height() * scale),
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let &(origin, scale) = self.views.get(&window.window_handle().window_id())?;
        let pos = p - origin;
        Some(self.utf16(self.hit(f32::from(pos.x) / scale, f32::from(pos.y) / scale)))
    }
}

pub(super) fn overlay(
    input: Entity<TextInput>,
    origin: Point<Pixels>,
    scale: f32,
    focus: FocusHandle,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, cx| {
            let text = input.read(cx);
            let origin = origin + point(px(text.layout.margin * scale), px(0.));
            let position = |x, y| origin + point(px(x * scale), px(y * scale));
            let (w, h) = text.layout.size();
            let bounds = Bounds::new(origin, size(px(w * scale), px(h * scale)));
            window.handle_input(&focus, ElementInputHandler::new(bounds, input.clone()), cx);

            for (range, mark) in [(Some(text.selection()), false), (text.marked.clone(), true)] {
                let Some(range) = range.filter(|r| !r.is_empty()) else {
                    continue;
                };
                for b in text.boxes(text.utf16(range.start)..text.utf16(range.end)) {
                    let r = b.rect;
                    let mut rect =
                        Bounds::from_corners(position(r.left, r.top), position(r.right, r.bottom));
                    if mark {
                        rect.origin.y = rect.bottom() - px(1.);
                        rect.size.height = px(1.);
                    }
                    window.paint_quad(fill(
                        rect,
                        rgb(overlay::SELECTION).opacity(if mark { 1. } else { 1. / 3. }),
                    ));
                }
            }
            let r = text.caret(text.draft.caret);
            let caret = Bounds::new(
                position(r.left, r.top),
                size(px(1.5), px(r.height() * scale)),
            );
            window.paint_quad(fill(caret.dilate(px(1.)), overlay::CARET_HALO));
            window.paint_quad(fill(caret, rgb(overlay::CARET)));
            input.update(cx, |text, _| {
                text.views
                    .insert(window.window_handle().window_id(), (origin, scale));
            });
        },
    )
    .absolute()
    .size_full()
}
