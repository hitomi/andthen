use super::canvas::canvas_settings;
use crate::ui::editor::{
    Editor, Fill, Interaction,
    components::color::{ColorField, Swatch},
    components::{self, label, properties, row},
    preset,
    tools::properties::{Color, Property},
    window::pick,
};
use gpui::{prelude::*, *};
use gpui_component::{ActiveTheme, Placement, scroll::ScrollableElement};
use rust_i18n::t;

pub(super) const HEADER: f32 = 48.;
pub(super) const FOOTER: f32 = 36.;
pub(super) const RAIL: f32 = 56.;
pub(super) const INSPECTOR: f32 = 280.;

fn panel(cx: &App) -> Div {
    div()
        .absolute()
        .top(px(HEADER))
        .bottom_0()
        .overflow_hidden()
        .bg(cx.theme().background)
        .border_color(cx.theme().border)
        .occlude()
        .on_any_mouse_down(|_, w, cx| {
            w.prevent_default();
            cx.stop_propagation();
        })
}

fn column() -> Div {
    div().size_full().flex().flex_col().py_3()
}

pub(super) fn rail(editor: &Entity<Editor>, focus: &FocusHandle, cx: &App) -> impl IntoElement {
    panel(cx).left_0().w(px(RAIL)).border_r_1().child(
        column()
            .items_center()
            .gap_1()
            .children(preset::GROUPS.iter().enumerate().map(|(index, group)| {
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .flex_shrink_0()
                    .gap_1()
                    .when(index > 0, |d| {
                        d.child(div().w(px(26.)).h(px(1.)).my_2().bg(cx.theme().border))
                    })
                    .children(group.iter().map(|tool| {
                        let target = editor.clone();
                        let focus = focus.clone();
                        components::tool_button(tool, Some(editor), Placement::Right, cx)
                            .w(px(36.))
                            .h(px(34.))
                            .flex_shrink_0()
                            .on_click(move |_, window, cx| {
                                window.focus(&focus, cx);
                                tool.activate(&target, pick, cx);
                            })
                    }))
            }))
            .overflow_y_scrollbar()
            .id("editor-tools"),
    )
}

pub(super) fn section() -> Div {
    div().flex().flex_col().flex_shrink_0().p_4().gap_2()
}

fn properties(editor: &Entity<Editor>, cx: &App) -> Div {
    let state = editor.read(cx);
    let s = state.style();
    let fields = state.properties();
    let color = |color| {
        ColorField(Swatch {
            editor: editor.clone(),
            color,
        })
    };
    let mut panel = section().border_b_1().border_color(cx.theme().border);
    if !matches!(fields.first(), Some(Property::Shape)) {
        panel = panel.child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .child(t!("editor.properties").into_owned()),
        );
    }
    for &property in fields {
        panel = match property {
            Property::Shape => panel
                .child(
                    row()
                        .w_full()
                        .child(
                            div()
                                .flex_1()
                                .font_weight(FontWeight::MEDIUM)
                                .child(label("fill")),
                        )
                        .children(properties::fills(editor, s)),
                )
                .when(s.fill == Fill::Solid, |d| d.child(color(Color::Fill)))
                .child(div().h(px(1.)).my_1().bg(cx.theme().border))
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .font_weight(FontWeight::MEDIUM)
                        .child(label("stroke"))
                        .child(properties::stroke(editor, s)),
                )
                .when(s.stroke, |d| d.child(color(Color::Stroke))),
            Property::Color => panel.child(color(Color::Stroke)),
            Property::Number(n) => panel.child(properties::number(editor, n, cx)),
            Property::Toggle(id, icon, access) => panel.child(
                properties::toggle(editor, id, icon, access, cx)
                    .w_full()
                    .label(label(id)),
            ),
        };
    }
    panel
}

pub(super) fn inspector(editor: &Entity<Editor>, cx: &App) -> impl IntoElement {
    let has_options = !editor.read(cx).properties().is_empty();
    panel(cx).right_0().w(px(INSPECTOR)).border_l_1().child(
        column()
            .py_0()
            .text_size(px(12.))
            .text_color(cx.theme().foreground)
            .when(has_options, |d| d.child(properties(editor, cx)))
            .when(
                !matches!(
                    editor.read(cx).interaction,
                    Interaction::Crop(_) | Interaction::Polygon
                ),
                |d| d.child(canvas_settings(editor, cx)),
            )
            .overflow_y_scrollbar()
            .id("editor-properties"),
    )
}
