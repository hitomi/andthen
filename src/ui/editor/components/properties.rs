use super::{color, label, number::NumberField, toggle_button};
use crate::ui::components::toolbar::row;
use crate::ui::editor::{Editor, Fill, Style, tools::properties::Number};
use crate::ui::theme::overlay;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Placement,
    button::{Button, ButtonVariants},
};
use gpui_kit_assets::IconName as Icon;

const SWATCH_DOT: Pixels = px(12.);

pub(in crate::ui::editor) fn palette(
    key: &'static str,
    selected: [u8; 4],
    set: impl Fn([u8; 4], &mut App) + Clone + 'static,
    cx: &App,
) -> Div {
    row()
        .gap_0()
        .children(color::PRESETS.into_iter().map(|hex| {
            let color = ((hex << 8) | u32::from(selected[3])).to_be_bytes();
            let set = set.clone();
            let title = format!("{} #{hex:06X}", label(key));
            Button::new((key, hex))
                .ghost()
                .size(color::SWATCH_SIZE)
                .p_0()
                .rounded_full()
                .border_1()
                .border_color(if color == selected {
                    cx.theme().foreground
                } else {
                    transparent_black()
                })
                .accessibility_label(title.clone())
                .tooltip(title)
                .tooltip_placement(Placement::Bottom)
                .child(
                    div()
                        .size(SWATCH_DOT)
                        .rounded_full()
                        .bg(rgb(hex))
                        .border_1()
                        .border_color(overlay::SWATCH_BORDER),
                )
                .on_click(move |_, _, cx| set(color, cx))
        }))
}

pub(in crate::ui::editor) fn stroke(editor: &Entity<Editor>, s: Style) -> impl IntoElement + use<> {
    let editor = editor.clone();
    toggle_button("stroke", Icon::PencilLine, s.stroke, None, move |cx| {
        editor.update(cx, |e, cx| e.update_style(s.toggle_stroke(), None, cx))
    })
}

pub(in crate::ui::editor) fn fills(
    editor: &Entity<Editor>,
    s: Style,
) -> impl Iterator<Item = impl IntoElement> + '_ {
    [
        ("solid", Icon::Square, Fill::Solid),
        ("mosaic", Icon::Grid3x3, Fill::Mosaic),
        ("blur", Icon::Droplet, Fill::Blur),
        ("spotlight", Icon::Sun, Fill::Spotlight),
    ]
    .into_iter()
    .map(move |(id, icon, fill)| {
        let editor = editor.clone();
        toggle_button(id, icon, s.fill == fill, None, move |cx| {
            editor.update(cx, |e, cx| e.update_style(s.toggle_fill(fill), None, cx))
        })
    })
}

pub(in crate::ui::editor) fn toggle(
    editor: &Entity<Editor>,
    id: &'static str,
    icon: Icon,
    access: fn(&mut Style) -> &mut bool,
    title: Option<String>,
    cx: &App,
) -> impl IntoElement + use<> {
    let active = *access(&mut editor.read(cx).style());
    let editor = editor.clone();
    toggle_button(id, icon, active, title, move |cx| {
        editor.update(cx, |e, cx| {
            let mut style = e.style();
            let value = access(&mut style);
            *value = !*value;
            e.update_style(style, None, cx);
        })
    })
}

pub(in crate::ui::editor) fn number(editor: &Entity<Editor>, n: Number, cx: &App) -> NumberField {
    NumberField {
        editor: editor.clone(),
        id: n.id,
        value: editor.read(cx).number(n),
        limits: n.limits,
        unit: n.unit,
        prefix: None,
        set: std::rc::Rc::new(move |e, v, cx| e.set_number(n, v, cx)),
    }
}
