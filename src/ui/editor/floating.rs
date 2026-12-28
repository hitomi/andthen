use super::{
    Editor, Fill, Preset,
    components::color::Swatch,
    components::{self, ROW, actions, divider, label, properties, row, tool_button},
    preset,
    tools::properties::{Color, Number, Property},
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Placement, Sizable,
    button::{Button, ButtonVariants},
    scroll::ScrollableElement,
    spinner::Spinner,
};
use gpui_kit_assets::IconName as Icon;
use rust_i18n::t;

const GROUPS: &[&[components::ActionButton]] = &[
    &[components::CORRECT, components::DELETE],
    components::HISTORY,
];

pub(in crate::ui) fn tool_shortcut(id: &str) -> Option<&'static Preset> {
    preset::capture().find(|tool| tool.id == id)
}

const GAP: f32 = 6.;

pub(in crate::ui) fn size(
    editor: Option<&Entity<Editor>>,
    available: Pixels,
    cx: &App,
) -> Size<Pixels> {
    let has_options = editor.is_some_and(|e| !e.read(cx).properties().is_empty());
    // The checkmark stays fixed to the right of the scrollable strip.
    let tools = preset::capture().count() as f32 * ROW;
    let actions = if editor.is_some() {
        GROUPS
            .iter()
            .map(|group| group.len() as f32 * ROW + 11.)
            .sum::<f32>()
    } else {
        0.
    };
    gpui::size(
        available.min(px(tools + actions + 48.)),
        px(44. + if has_options { ROW + GAP } else { 0. }),
    )
}

pub(in crate::ui) fn bar(
    editor: Option<&Entity<Editor>>,
    extent: Size<Pixels>,
    busy: bool,
    choose: fn(&'static Preset, AnyWindowHandle, &mut App),
    confirm: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let strip = row().children(preset::capture().map(|tool| {
        tool_button(tool, editor, Placement::Top, cx)
            .on_click(move |_, window, cx| choose(tool, window.window_handle(), cx))
    }));
    let strip = strip.when_some(editor, |strip, entity| {
        actions(strip.child(divider(cx)), GROUPS, entity, Placement::Top, cx)
    });
    let title = t!("capture.confirm").into_owned();
    let check = Button::new("confirm")
        .primary()
        .with_size(px(22.))
        .size(px(28.))
        .rounded_full()
        .when_else(busy, |b| b.icon(Spinner::new()), |b| b.icon(Icon::Check))
        .accessibility_label(title.clone())
        .tooltip(crate::ui::components::shortcut_hint(
            title,
            crate::keymap::KEYMAP
                .capture
                .get(&crate::keymap::CaptureShortcut::Confirm),
            cx,
        ))
        .tooltip_placement(Placement::Top)
        .on_click(move |_, w, cx| confirm(w, cx));
    let mut panel = div()
        .w(extent.width)
        .h(extent.height)
        .flex()
        .flex_col()
        .gap(px(GAP))
        .p(px(6.))
        .rounded(px(13.))
        .border_1()
        .border_color(cx.theme().border)
        .text_size(px(12.))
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
                .gap(px(GAP))
                .child(strip.flex_1().min_w_0().overflow_x_scrollbar())
                .child(check),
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
        Button::new((ElementId::from(id), key))
            .ghost()
            .with_size(px(17.))
            .size(px(21.))
            .icon(icon)
            .disabled(field.step(value, direction) == value)
            .accessibility_label(title.clone())
            .tooltip(title)
            .tooltip_placement(Placement::Bottom)
            .on_click(move |_, _, cx| {
                editor.update(cx, |e, cx| e.step_number(field, direction, cx));
            })
    };
    let display = field.format(value);
    row()
        .mx(px(3.))
        .child(label(id))
        .child(change("decrease", Icon::Minus, -1.))
        .child(div().min_w(px(24.)).text_center().child(display))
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
                    d.child(divider(cx)).child(colors(Color::Stroke))
                }),
            Property::Color => strip.child(colors(Color::Stroke)),
            Property::Number(n) => strip.child(step(editor, n, cx)),
            Property::Toggle(id, icon, access) => {
                strip.child(properties::toggle(editor, id, icon, access, cx))
            }
        };
    }
    strip
}
