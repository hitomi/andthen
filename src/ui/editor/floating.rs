use super::{
    Editor, Fill, Preset,
    components::color::Swatch,
    components::{self, TOOL_GAP, actions, divider, label, properties, row, tool_button},
    preset,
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

const GROUPS: &[&[components::ActionButton]] = &[
    &[components::CORRECT, components::DELETE],
    components::HISTORY,
];

pub(in crate::ui) fn tool_shortcut(id: &str) -> Option<&'static Preset> {
    preset::capture().find(|tool| tool.id == id)
}

const GAP: Pixels = px(6.);
const PADDING: f32 = 6.;
const BORDER: f32 = 1.;
const FRAME: Pixels = px(2. * (PADDING + BORDER));

pub(in crate::ui) fn size(
    editor: Option<&Entity<Editor>>,
    available: Pixels,
    button_count: usize,
    cx: &App,
) -> Size<Pixels> {
    let has_options = editor.is_some_and(|e| !e.read(cx).properties().is_empty());
    // The capture actions stay fixed to the right of the scrollable strip.
    let stride = theme::CONTROL_COMPACT + TOOL_GAP;
    let tools = stride * preset::capture().count() as f32;
    let actions = if editor.is_some() {
        GROUPS
            .iter()
            .map(|group| stride * group.len() as f32 + components::DIVIDER_SPACE + TOOL_GAP)
            .sum::<Pixels>()
    } else {
        Pixels::ZERO
    };
    let mut height = FRAME + theme::CONTROL_HEIGHT;
    if has_options {
        height += theme::CONTROL_HEIGHT + GAP;
    }
    gpui::size(
        available.min(tools + actions + FRAME + GAP + stride * button_count as f32 - TOOL_GAP),
        height,
    )
}

pub(in crate::ui) fn bar(
    editor: Option<&Entity<Editor>>,
    extent: Size<Pixels>,
    buttons: impl IntoIterator<Item = Button>,
    choose: fn(&'static Preset, AnyWindowHandle, &mut App),
    cx: &App,
) -> Div {
    let strip = row().children(preset::capture().map(|tool| {
        tool_button(
            tool,
            editor,
            Placement::Top,
            move |window, cx| choose(tool, window.window_handle(), cx),
            cx,
        )
    }));
    let strip = strip.when_some(editor, |strip, entity| {
        actions(strip.child(divider()), GROUPS, entity, Placement::Top, cx)
    });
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
        .on_any_mouse_down(|_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .child(
            row()
                .gap(GAP)
                .child(strip.flex_1().min_w_0().overflow_x_scrollbar())
                .child(row().children(buttons)),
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
