use super::{
    Editor, Fill, Preset,
    components::color::Swatch,
    components::{self, TOOL_GAP, actions, divider, label, properties, row, tool_button},
    preset::CAPTURE_GROUPS,
    tools::properties::{Color, Number, Property},
};
use crate::ui::{
    components::compact_icon,
    theme::{self, Typography},
};
pub(in crate::ui) use components::toolbar_button;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Placement, button::Button, scroll::ScrollableElement,
};
use gpui_kit_assets::IconName as Icon;

const GROUPS: &[&[components::ActionButton]] = &[&[components::DELETE], components::HISTORY];

const GAP: Pixels = px(6.);
const PADDING: f32 = 6.;
const BORDER: f32 = 1.;
const FRAME: Pixels = px(2. * (PADDING + BORDER));

pub(in crate::ui) fn max_height() -> Pixels {
    FRAME + theme::CONTROL_HEIGHT * 2. + GAP
}

pub(in crate::ui) fn size(
    editor: Option<&Entity<Editor>>,
    available: Pixels,
    output_count: usize,
    cx: &App,
) -> Size<Pixels> {
    let has_options = editor.is_some_and(|e| !e.read(cx).properties().is_empty());
    // Each group after the close button starts with a divider.
    let group_width = |count: usize| {
        components::DIVIDER_SPACE + TOOL_GAP + (theme::CONTROL_COMPACT + TOOL_GAP) * count as f32
    };
    let mut width = FRAME + theme::CONTROL_COMPACT + group_width(output_count);
    for group in CAPTURE_GROUPS {
        width += group_width(group.len());
    }
    for group in GROUPS {
        width += group_width(group.len());
    }
    let height = if has_options {
        max_height()
    } else {
        FRAME + theme::CONTROL_HEIGHT
    };
    gpui::size(available.min(width), height)
}

pub(in crate::ui) fn bar(
    editor: Option<&Entity<Editor>>,
    extent: Size<Pixels>,
    close: Button,
    outputs: impl IntoIterator<Item = Button>,
    choose: fn(&'static Preset, &mut App),
    cx: &App,
) -> Div {
    let mut strip = row();
    for (index, group) in CAPTURE_GROUPS.iter().enumerate() {
        if index > 0 {
            strip = strip.child(divider());
        }
        strip = strip.children(group.iter().map(|tool| {
            tool_button(
                tool,
                editor,
                Placement::Top,
                move |_, cx| choose(tool, cx),
                cx,
            )
        }));
    }
    let mut panel = div()
        .w(extent.width)
        .h(extent.height)
        .flex()
        .flex_col()
        .gap(GAP)
        .p(px(PADDING))
        .rounded(cx.theme().radius_tokens().xl)
        .border(px(BORDER))
        .border_color(cx.theme().border)
        .type_style(theme::CAPTION)
        .text_color(cx.theme().foreground)
        .bg(cx.theme().popover)
        .shadow_md()
        .occlude()
        .cursor_default()
        .when_some(editor.cloned(), |panel, editor| {
            let target = editor.clone();
            panel
                .capture_any_mouse_down(move |_, _, cx| target.update(cx, |e, _| e.end_edit()))
                .capture_any_mouse_up(move |_, _, cx| editor.update(cx, |e, _| e.end_edit()))
        })
        .on_any_mouse_down(|_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .child(
            row()
                .child(close.flex_shrink_0())
                .child(divider())
                .child(strip.flex_1().min_w_0().overflow_x_scrollbar())
                .child(divider())
                .child(actions(row(), GROUPS, editor, Placement::Top, cx))
                .child(divider())
                .child(row().children(outputs)),
        );
    if let Some(entity) = editor {
        let e = entity.read(cx);
        if !e.properties().is_empty() {
            panel = panel.child(
                style_options(entity, cx)
                    .overflow_x_scrollbar()
                    .id((ElementId::from("editor-options"), e.active().id)),
            );
        }
    }
    panel
}

fn step(editor: &Entity<Editor>, field: Number, cx: &App) -> Div {
    let id = field.id;
    let value = editor.read(cx).number(field);
    let change = |key: &'static str, icon, direction: f32| {
        let editor = editor.clone();
        let title = format!("{} {}", label(key), label(id));
        compact_icon((ElementId::from(id), key), icon, title, move |_, _, cx| {
            editor.update(cx, |e, cx| e.step_number(field, direction, cx));
        })
        .disabled(field.step(value, direction) == value)
    };
    let display = field.format(value);
    row()
        .mx_1()
        .child(label(id))
        .child(change("decrease", Icon::Minus, -1.))
        .child(
            div()
                .min_w(cx.theme().spacing_tokens().xl)
                .text_center()
                .child(display),
        )
        .child(change("increase", Icon::Plus, 1.))
}

fn style_options(editor: &Entity<Editor>, cx: &App) -> Div {
    let state = editor.read(cx);
    let s = state.style();
    let colors = |channel: Color| {
        let target = editor.clone();
        row()
            .child(properties::palette(
                channel.id(),
                channel.value(s),
                move |color, cx| target.update(cx, |e, cx| e.pick_color(channel, color, cx)),
                cx,
            ))
            .child(Swatch {
                editor: editor.clone(),
                color: channel,
            })
    };
    let mut strip = row();
    for &property in state.properties() {
        strip = match property {
            Property::Shape => strip
                .child(
                    row()
                        .child(properties::stroke(editor, s))
                        .children(properties::fills(editor, s)),
                )
                .when(s.fill == Fill::Solid, |d| d.child(colors(Color::Fill)))
                .when(s.stroke, |d| {
                    d.child(divider()).child(colors(Color::Stroke))
                }),
            Property::Color => strip.child(colors(Color::Stroke)),
            Property::Number(n) => strip.child(step(editor, n, cx)),
            Property::Toggle(id, icon, access) => {
                strip.child(properties::toggle(editor, id, icon, access, None, cx))
            }
        };
    }
    strip
}
