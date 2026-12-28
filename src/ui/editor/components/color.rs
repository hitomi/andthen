use super::super::{
    Editor,
    tools::properties::{Color, Unit},
};
use gpui::{prelude::*, *};
use gpui_component::{
    Colorize, Sizable,
    color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState},
    input::{Input, InputEvent, InputState},
};
use std::{cell::Cell, rc::Rc};

const HEX_WIDTH: Pixels = px(74.);
pub(super) const SWATCH_SIZE: Pixels = px(18.);

pub(in crate::ui::editor) const PRESETS: [u32; 9] = [
    0xff3830, 0xff9500, 0xffcc00, 0x34c759, 0x0096ff, 0x845ef7, 0xff60b2, 0xffffff, 0x19191d,
];

fn bytes(value: Hsla) -> [u8; 4] {
    let Rgba { r, g, b, a } = value.into();
    [r, g, b, a].map(|v| (v * 255.).round() as u8)
}

#[derive(IntoElement)]
pub(in crate::ui::editor) struct Swatch {
    pub editor: Entity<Editor>,
    pub color: Color,
}

impl RenderOnce for Swatch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            editor,
            color: channel,
        } = self;
        let id = channel.id();
        let value = channel.value(editor.read(cx).style());
        let color = rgba(u32::from_be_bytes(value));
        let state = window.use_keyed_state(
            (id, editor.entity_id()),
            cx,
            |window, cx: &mut Context<ColorPickerState>| {
                let picker = ColorPickerState::new(window, cx).default_value(color);
                // Kit also rewrites the field on hover, and drops opaque FF before emitting Change.
                let draft_digits = Rc::new(Cell::new(None));
                let draft = draft_digits.clone();
                cx.observe_in(&cx.entity(), window, move |picker, _, window, cx| {
                    if picker.is_open() {
                        let text = picker.hex_input().read(cx).value();
                        draft.set(Some(text.trim_start_matches('#').len()));
                    } else if draft.take().is_some()
                        && let Some(color) = picker.value()
                    {
                        // Dismissal leaves the preview's text and sliders in Kit's state.
                        picker.set_value(color, window, cx);
                    }
                })
                .detach();
                let submitted_alpha = Rc::new(Cell::new(false));
                let submitted = submitted_alpha.clone();
                cx.subscribe_in(
                    picker.hex_input(),
                    window,
                    move |picker, input, event: &InputEvent, window, cx| match event {
                        InputEvent::Change => {
                            let text = input.read(cx).value();
                            let digits = text.trim_start_matches('#').len();
                            draft_digits.set(Some(digits));
                            // Kit previews RGB as opaque and uses all four sliders on the next drag.
                            if matches!(digits, 3 | 6)
                                && let (Some(color), Some(preview)) =
                                    (picker.value(), picker.preview())
                                && color.a != preview.a
                            {
                                picker.preview_hex(&preview.alpha(color.a).to_hex(), window, cx);
                                picker
                                    .sliders()
                                    .alpha()
                                    .update(cx, |slider, cx| slider.set_value(color.a, window, cx));
                            }
                        }
                        InputEvent::PressEnter { .. } => {
                            submitted.set(matches!(draft_digits.get(), Some(4 | 8)));
                        }
                        InputEvent::Blur | InputEvent::Focus => {}
                    },
                )
                .detach();
                cx.subscribe_self(move |picker, event: &ColorPickerEvent, cx| {
                    let ColorPickerEvent::Change(Some(value)) = event else {
                        return;
                    };
                    let mut value = bytes(*value);
                    editor.update(cx, |e, cx| {
                        if picker.is_open() {
                            return e.apply_color(channel, |color| *color = value, cx);
                        }
                        if !submitted_alpha.take() {
                            value[3] = channel.value(e.style())[3];
                        }
                        e.pick_color(channel, value, cx);
                    });
                })
                .detach();
                picker
            },
        );
        // Compare at document precision so a slider drag keeps its full HSLA value.
        if state.read(cx).value().map(bytes) != Some(value) {
            state.update(cx, |picker, cx| picker.set_value(color, window, cx));
        }

        ColorPicker::new(&state)
            .accessibility_label(super::label(id))
            .anchor(Anchor::TopRight)
            .with_size(SWATCH_SIZE)
            .featured_colors(PRESETS.map(|hex| rgb(hex).into()).to_vec())
    }
}

#[derive(IntoElement)]
pub(in crate::ui::editor) struct ColorField(pub Swatch);
impl RenderOnce for ColorField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let picker = self.0;
        let editor = picker.editor.clone();
        let channel = picker.color;
        let id = channel.id();
        let [r, g, b, a] = channel.value(editor.read(cx).style());
        let text = format!("{r:02X}{g:02X}{b:02X}");
        let target = editor.clone();
        let hex = window.use_keyed_state(
            (ElementId::from("editor-hex"), id),
            cx,
            |window, cx: &mut Context<InputState>| {
                cx.subscribe_in(
                    &cx.entity(),
                    window,
                    move |input, _, event: &InputEvent, w, cx| match event {
                        InputEvent::Change => {
                            let text = input.value();
                            let digits = text.strip_prefix('#').unwrap_or(&text);
                            if digits.len() == 6
                                && let Ok(rgb) = u32::from_str_radix(digits, 16)
                            {
                                target.update(cx, |e, cx| {
                                    e.apply_color(
                                        channel,
                                        |color| color[..3].copy_from_slice(&rgb.to_be_bytes()[1..]),
                                        cx,
                                    );
                                });
                            }
                        }
                        InputEvent::PressEnter { .. } => w.blur(cx),
                        InputEvent::Blur => target.update(cx, |e, _| e.end_edit()),
                        InputEvent::Focus => input.select_all(w, cx),
                    },
                )
                .detach();
                InputState::new(window, cx)
                    .default_value(text.clone())
                    .validate(|s, _| {
                        let digits = s.strip_prefix('#').unwrap_or(s);
                        digits.len() <= 6 && digits.bytes().all(|b| b.is_ascii_hexdigit())
                    })
            },
        );
        if !hex.focus_handle(cx).is_focused(window) && hex.read(cx).value().as_ref() != text {
            hex.update(cx, |input, cx| input.set_value(text, window, cx));
        }
        div().w_full().child(super::number::NumberField {
            editor,
            id,
            value: a as f32 / 255.,
            limits: (0., 1., 0.01),
            unit: Unit::Percent,
            prefix: Some(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(picker)
                    .child(
                        div()
                            .w(HEX_WIDTH)
                            .child(Input::new(&hex).small().cleanable(false)),
                    )
                    .into_any_element(),
            ),
            set: Rc::new(move |e, alpha, cx| {
                e.apply_color(channel, |color| color[3] = (alpha * 255.).round() as u8, cx)
            }),
        })
    }
}
