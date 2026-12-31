use super::sidebar::section;
use crate::ui::components::toolbar::row;
use crate::ui::editor::{
    Backdrop, Editor,
    components::{label, number::NumberField, properties::palette, toggle_button},
    tools::properties::Unit,
};
use crate::ui::theme::{self, Typography};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Selectable, Sizable,
    button::{Button, ButtonVariants},
};
use gpui_kit_assets::IconName as Icon;
use rust_i18n::t;
use std::rc::Rc;
pub(super) fn canvas_settings(editor: &Entity<Editor>, cx: &App) -> Div {
    let frame = editor.read(cx).state.page.backdrop;
    let target = editor.clone();
    section()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .type_style(theme::MUTED)
                        .child(t!("editor.frame").into_owned()),
                )
                .child(
                    gpui_component::switch::Switch::new("canvas")
                        .small()
                        .checked(frame.enabled)
                        .accessibility_label(t!("editor.frame").into_owned())
                        .on_change(move |enabled, _, cx| {
                            target.update(cx, |e, cx| {
                                e.update_backdrop(
                                    Backdrop {
                                        enabled: *enabled,
                                        ..frame
                                    },
                                    None,
                                    cx,
                                )
                            })
                        }),
                ),
        )
        .when(frame.enabled, |d| {
            let caption = |id| {
                div()
                    .type_style(theme::DESCRIPTION)
                    .text_color(cx.theme().muted_foreground)
                    .child(label(id))
            };
            d.children(frame_fields(editor, frame))
                .child(gradient(editor, frame))
                .children(frame_colors(editor, frame, cx).map(|(id, colors)| {
                    div()
                        .flex()
                        .flex_col()
                        .child(caption(id))
                        .child(colors.gap_2())
                }))
                .child(caption("ratio"))
                .child(
                    row()
                        .w_full()
                        .h_auto()
                        .flex_wrap()
                        .gap_1()
                        .children(ratios(editor, frame)),
                )
        })
}

fn frame_fields(editor: &Entity<Editor>, frame: Backdrop) -> [NumberField; 3] {
    let field = |id, value: u32, max, delta, set: fn(&mut Backdrop, u32)| NumberField {
        editor: editor.clone(),
        id,
        value: value as f32,
        limits: (0., max, delta),
        unit: Unit::Plain,
        prefix: None,
        set: Rc::new(move |e, value, cx| {
            let mut frame = e.state.page.backdrop;
            set(&mut frame, value as u32);
            e.update_backdrop(frame, Some(id), cx);
        }),
    };
    [
        field("padding", frame.padding, 256., 4., |f, v| f.padding = v),
        field("radius", frame.radius, 128., 1., |f, v| f.radius = v),
        field("shadow", frame.shadow, 96., 1., |f, v| f.shadow = v),
    ]
}

fn gradient(editor: &Entity<Editor>, frame: Backdrop) -> impl IntoElement + use<> {
    let editor = editor.clone();
    let next = Backdrop {
        gradient: !frame.gradient,
        ..frame
    };
    toggle_button(
        "gradient",
        Icon::Blend,
        frame.gradient,
        Some(label("gradient")),
        move |cx| editor.update(cx, |e, cx| e.update_backdrop(next, None, cx)),
    )
}

fn frame_colors(
    editor: &Entity<Editor>,
    frame: Backdrop,
    cx: &App,
) -> impl Iterator<Item = (&'static str, Div)> {
    let color = move |id, value, set: fn(&mut Backdrop, [u8; 4])| {
        let editor = editor.clone();
        let colors = palette(
            id,
            value,
            move |color, cx| {
                let mut next = frame;
                set(&mut next, color);
                editor.update(cx, |e, cx| e.update_backdrop(next, None, cx));
            },
            cx,
        );
        (id, colors)
    };
    let start = color("start_color", frame.color, |f, v| f.color = v);
    let end = frame
        .gradient
        .then(|| color("end_color", frame.second, |f, v| f.second = v));
    std::iter::once(start).chain(end)
}

fn ratios(editor: &Entity<Editor>, frame: Backdrop) -> impl Iterator<Item = Button> + '_ {
    [
        None,
        Some((1, 1)),
        Some((4, 3)),
        Some((3, 4)),
        Some((16, 9)),
        Some((9, 16)),
    ]
    .into_iter()
    .enumerate()
    .map(move |(index, ratio)| {
        let editor = editor.clone();
        let name = ratio.map_or_else(|| label("auto"), |(x, y)| format!("{x}:{y}"));
        Button::new(("ratio", index))
            .flex_1()
            .flex_basis(relative(0.3))
            .small()
            .compact()
            .ghost()
            .label(name)
            .selected(frame.ratio == ratio)
            .on_click(move |_, _, cx| {
                editor.update(cx, |e, cx| {
                    e.update_backdrop(Backdrop { ratio, ..frame }, None, cx)
                })
            })
    })
}
