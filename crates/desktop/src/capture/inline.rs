//! The input is a GPUI text surface anchored at the label position. Never
//! replace the live text on a zoom, a color change or an IME update.
use super::*;
use gpui_component::input::{Textarea, TextareaState};

#[derive(Default)]
pub(super) struct Input {
    pub(super) text: SharedString,
    pub(super) color: u32,
    pub(super) size: f32,
    pub(super) number: bool,
}
pub(super) struct Field {
    pub(super) editor: Entity<TextareaState>,
    value: SharedString,
    composing: bool,
}
impl Capture {
    pub(super) fn begin_input(&mut self, data: &Input, w: &mut Window, cx: &mut Context<Self>) {
        if self.input.is_some() {
            return;
        }
        let editor = cx.new(|cx| {
            TextareaState::new(w, cx)
                .rows(1)
                .soft_wrap(false)
                .default_value(data.text.clone())
        });
        cx.observe_in(&editor, w, |s, _, _window, cx| {
            let Some(input) = s.input.as_mut() else {
                return;
            };
            let field = input.editor.read(cx);
            let text = field.value();
            let composing = field.is_composing();
            if composing != input.composing || input.value != text {
                input.value = text;
                input.composing = composing;

                super::stage::label::changed(s.token, input.value.clone(), composing, _window);
            }
        })
        .detach();
        w.focus(&editor.focus_handle(cx), cx);
        editor.update(cx, |field, cx| field.select_all(w, cx));
        self.input = Some(Field {
            editor,
            value: data.text.clone(),
            composing: false,
        });
    }
    pub(super) fn inline(&self, cx: &App) -> Div {
        let (Some(data), Some(input)) = (&self.state.input, &self.input) else {
            return div();
        };
        let token = self.token;
        let ink = rgb(data.color);
        let dark = 0.299 * ink.r + 0.587 * ink.g + 0.114 * ink.b > 0.58;
        let size = px(data.size.max(1.));
        let editor = input.editor.clone();
        div()
            .size_full()
            .rounded(px(6.))
            .border_1()
            .border_color(cx.theme().primary)
            .bg(if dark {
                black().opacity(0.70)
            } else {
                white().opacity(0.90)
            })
            .overflow_hidden()
            .capture_key_down(move |e, w, cx| {
                if editor.read(cx).is_composing() {
                    return;
                }
                let key = &e.keystroke;
                if key.key == "escape"
                    || (key.key == "enter"
                        && (key.modifiers.platform || cfg!(windows) && key.modifiers.control))
                {
                    w.prevent_default();
                    cx.stop_propagation();
                    send(
                        token,
                        if key.key == "escape" {
                            "cancel"
                        } else {
                            "finish"
                        },
                        "",
                        "",
                    );
                }
            })
            .child(
                Textarea::new(&input.editor)
                    .aria_label(if data.number {
                        label("序号", "Number")
                    } else {
                        label("标注文字", "Annotation text")
                    })
                    .appearance(false)
                    .bordered(false)
                    .text_size(size)
                    .line_height(size * 1.25)
                    .text_color(ink)
                    .font_weight(FontWeight::MEDIUM)
                    .w_full()
                    .h_full(),
            )
    }
}
