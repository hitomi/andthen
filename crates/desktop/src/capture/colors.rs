//! Compact color fields also work in a nonmodal, fixed-width tool palette.
//! Do not dispatch partial hex values or an IME composition to an edited mark.
use super::*;
use gpui_component::input::{Input, InputEvent};

pub(super) struct Colors {
    fields: Vec<Entity<InputState>>,
}
impl Colors {
    pub(super) fn new(w: &mut Window, cx: &mut Context<Capture>, editor: bool) -> Self {
        let mut fields = Vec::new();
        for id in ["color", "background", "second"]
            .into_iter()
            .take(if editor { 3 } else { 1 })
        {
            let field = cx.new(|cx| InputState::new(w, cx).placeholder("#RRGGBB"));
            let focus = field.focus_handle(cx);
            cx.on_focus(&focus, w, |s, _, _| send(s.token, "editing", "1", ""))
                .detach();
            cx.on_blur(&focus, w, |s, w, cx| {
                send(s.token, "editing", "0", "");
                if let Some(colors) = &s.colors {
                    colors.sync(&s.state, w, cx);
                }
            })
            .detach();
            cx.subscribe_in(&field, w, move |s, field, event: &InputEvent, w, cx| {
                let f = field.read(cx);
                if !f.focus_handle(cx).is_focused(w) || f.is_composing() {
                    return;
                }
                match event {
                    InputEvent::Change => {
                        let value = f.value();
                        let digits = value.trim().strip_prefix('#').unwrap_or(value.trim());
                        if digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()) {
                            send(
                                s.token,
                                if id == "color" { "style" } else { "canvas" },
                                id,
                                digits,
                            );
                        }
                    }
                    InputEvent::PressEnter { .. } => w.blur(cx),
                    _ => {}
                }
            })
            .detach();
            fields.push(field);
        }
        Self { fields }
    }
    pub(super) fn focused(&self, w: &Window, cx: &App) -> Option<Entity<InputState>> {
        self.fields
            .iter()
            .find(|f| f.focus_handle(cx).is_focused(w))
            .cloned()
    }
    pub(super) fn sync(&self, state: &State, w: &mut Window, cx: &mut App) {
        let mut values = vec![state.bar.ink.as_str()];
        if let Some(editor) = &state.editor {
            values = vec![&editor.bar.ink, &editor.background, &editor.second];
        }
        for (field, value) in self.fields.iter().zip(values) {
            if !field.focus_handle(cx).is_focused(w) && field.read(cx).value().as_str() != value {
                field.update(cx, |f, cx| f.set_value(value.to_owned(), w, cx));
            }
        }
    }
    pub(super) fn control(&self, index: usize) -> Div {
        let label = match index {
            0 => label("标注颜色", "Annotation color"),
            1 => label("背景色", "Background color"),
            _ => label("渐变结束色", "Gradient end"),
        };
        div()
            .w(px(94.))
            .child(Input::new(&self.fields[index]).small().aria_label(label))
    }
}
