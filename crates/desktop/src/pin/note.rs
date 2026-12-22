use super::*;
use andthen_application::pins::text::edit;
use gpui_component::{
    input::{InputEvent, Textarea, TextareaState},
    text::TextView,
};

pub(super) struct Note {
    field: Entity<TextareaState>,
    source: SharedString,
    pub(super) preview: SharedString,
    composing: bool,
    previous: SharedString,
}

impl Pin {
    pub(crate) fn document(&self) -> String {
        format!("pin-{}-{}", self.token, self.data.note)
    }

    pub(crate) fn focused_editor(&self, w: &Window, cx: &App) -> Option<Editor> {
        let note = self.note.as_ref()?;
        (self.data.editing && note.field.focus_handle(cx).is_focused(w))
            .then(|| Editor::Area(note.field.clone()))
    }

    pub(super) fn apply_note(
        &mut self,
        next: &mut Snapshot,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.note.is_none() {
            let field = cx.new(|cx| TextareaState::new(w, cx).soft_wrap(true).rows(6));
            cx.observe(&field, |this, input, cx| {
                let Some(note) = this.note.as_mut() else {
                    return;
                };
                if !this.data.editing || this.data.note.is_empty() {
                    return;
                }
                let state = input.read(cx);
                let composing = state.is_composing();
                if note.composing != composing {
                    note.composing = composing;
                    send(
                        this.token,
                        "compose",
                        &this.data.note,
                        if composing { "1" } else { "0" },
                    );
                }
            })
            .detach();
            cx.subscribe_in(&field, w, |this, input, event: &InputEvent, _, cx| {
                let Some(note) = this.note.as_mut() else {
                    return;
                };
                if !this.data.editing || this.data.note.is_empty() {
                    return;
                }
                let state = input.read(cx);
                let composing = state.is_composing();
                if !composing
                    && matches!(event, InputEvent::Change)
                    && note.previous != state.value()
                {
                    let value = state.value();
                    let base = std::mem::replace(&mut note.previous, value.clone());
                    edit(
                        &this.data.id,
                        &this.data.note,
                        base.into(),
                        value.into(),
                        false,
                    );
                }
            })
            .detach();
            self.note = Some(Note {
                field,
                source: SharedString::default(),
                preview: SharedString::default(),
                previous: SharedString::default(),
                composing: false,
            });
        }
        let Some(note) = self.note.as_mut() else {
            return;
        };
        if let Some(text) = next.text.take() {
            // Cache only a few lines for the folded tile. Never reflow a whole
            // document during the fold animation or expose IME marked text.
            note.preview = preview(&text).into();
            let old = std::mem::replace(&mut note.source, text.into());
            let field = note.field.read(cx);
            // A delayed host echo must not reset the caret, overwrite newer
            // typing, or interrupt the input method's marked text.
            if !field.is_composing()
                && field.value() != note.source
                && (!next.editing || old == field.value() || !self.data.editing)
            {
                note.previous = note.source.clone();
                note.field
                    .update(cx, |field, cx| field.set_value(note.source.clone(), w, cx));
            }
        }
        if next.editing && !self.data.editing {
            w.focus(&note.field.focus_handle(cx), cx);
        } else if !next.editing && self.data.editing {
            w.focus(&self.focus, cx);
        }
        if next.editing
            && next.insertion != self.data.insertion
            && !note.field.read(cx).is_composing()
        {
            note.field.update(cx, |field, cx| {
                let offset = field
                    .selections()
                    .first()
                    .map(|s| s.0.start)
                    .unwrap_or_default();
                let source = field.value();
                let prefix = source
                    .get(..offset)
                    .unwrap_or("")
                    .rsplit(['\r', '\n'])
                    .next()
                    .unwrap_or("");
                field.replace(
                    if prefix.trim().is_empty() {
                        "- [ ] "
                    } else {
                        "\n- [ ] "
                    },
                    w,
                    cx,
                );
            });
            w.focus(&note.field.focus_handle(cx), cx);
        }
    }

    pub(super) fn text(&self, cx: &App) -> Div {
        let s = &self.data;
        let mut body = stack()
            .size_full()
            .overflow_hidden()
            .when_else(
                self.transition.is_none(),
                |d| {
                    d.rounded(px(12.))
                        .bg(style::paper(cx))
                        .border_1()
                        .border_color(style::edge(cx))
                        .p(px(15.))
                },
                |d| d.p(px(16.)),
            )
            .text_size(px(s.font));
        let Some(note) = self.note.as_ref() else {
            return body;
        };
        if !s.note.is_empty() && !s.editing {
            let source = note.source.clone();
            let pin = s.id.clone();
            let note_id = s.note.clone();
            let token = self.token;
            let md = TextView::markdown("pin-note", source.clone())
                .selectable(true)
                .image_source(|_| ImageSource::Custom(Arc::new(|_, _| None)))
                .on_link_click(move |url, _, _, _| send(token, "link", "", url))
                .on_task_toggle(move |event, _, _| {
                    let marker = event.marker_range();
                    if !matches!(source.get(marker.clone()), Some("[ ]" | "[x]" | "[X]")) {
                        return;
                    }
                    let mut next = source.to_string();
                    next.replace_range(marker, if event.checked() { "[x]" } else { "[ ]" });
                    edit(&pin, &note_id, source.clone().into(), next.into(), true);
                });
            body = body.child(
                div()
                    .id("pin-read")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(md),
            );
        } else {
            if !s.editing {
                let field = note.field.clone();
                let id = s.id.clone();
                let revision = s.revision;
                body = body.capture_action(move |_: &gpui_component::input::Copy, w, cx| {
                    let id = id.clone();
                    crate::platform::copy_field_fragment(
                        &field,
                        false,
                        w,
                        cx,
                        move |text, range| {
                            use andthen_application::pins::{
                                registry::managed::SelectionRequest, text::body,
                            };
                            let request = SelectionRequest::new(&id).ok()?;
                            let current = body(&id)?;
                            if current.revision != revision || current.text.as_ref() != text {
                                return None;
                            }
                            let selection = request.selection().ok()?;
                            Some(selection.single()?.clone().fragment(range).ok()?.into())
                        },
                    );
                });
            }
            body = body.child(
                Textarea::new(&note.field)
                    .size_full()
                    .appearance(false)
                    .bordered(false)
                    .readonly(!s.editing)
                    .text_size(px(s.font))
                    .aria_label(if s.editing {
                        label("编辑 Markdown 笔记", "Edit Markdown note")
                    } else {
                        label("贴文", "Pinned text")
                    }),
            );
        }
        body
    }
}

fn preview(source: &str) -> String {
    source
        .trim_start()
        .chars()
        .take(64)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    #[test]
    fn folded_excerpt_preserves_unicode_and_skips_blank_lines() {
        assert_eq!(
            super::preview("  \n  备忘\r\n明天  10:30 🗓"),
            "备忘 明天 10:30 🗓"
        );
        assert_eq!(super::preview(&"图".repeat(200)), "图".repeat(64));
        assert!(super::preview(" \n").is_empty());
    }
}
