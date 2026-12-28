pub(super) mod color;
pub(super) mod number;
pub(super) mod properties;
use super::{Editor, Interaction, Preset, tools};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Placement, Selectable, Sizable,
    button::{Button, ButtonVariants},
};
use gpui_kit_assets::IconName as Icon;
use rust_i18n::t;

pub(super) const ROW: f32 = 30.;

pub(super) fn label(id: &str) -> String {
    let key = format!("editor.{id}");
    t!(key.as_str()).into_owned()
}

pub(super) fn row() -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(2.))
        .h(px(ROW))
        .flex_shrink_0()
}

pub(super) fn divider(cx: &App) -> Div {
    div()
        .w(px(1.))
        .h(px(17.))
        .mx(px(4.))
        .flex_shrink_0()
        .bg(cx.theme().border)
}

pub(super) fn button(id: &'static str, icon: Icon) -> Button {
    let title = label(id);
    Button::new(id)
        .ghost()
        .with_size(px(22.))
        .size(px(28.))
        .rounded(px(7.))
        .icon(icon)
        .accessibility_label(title.clone())
        .tooltip(title)
        .tooltip_placement(Placement::Bottom)
}

pub(super) type ActionButton = (
    &'static str,
    Icon,
    fn(&Editor, &App) -> bool,
    fn(&mut Editor, &Window, &mut Context<Editor>),
);

pub(super) const CORRECT: ActionButton = (
    "correct",
    Icon::Wand,
    |e, _| {
        matches!(e.interaction, Interaction::Idle)
            && e.selected().and_then(tools::correct).is_some()
    },
    |e, _, cx| e.correct(cx),
);
pub(super) const LOWER: ActionButton = (
    "lower",
    Icon::SendToBack,
    |e, _| e.reorder_target(false).is_some(),
    |e, _, cx| e.reorder(false, cx),
);
pub(super) const RAISE: ActionButton = (
    "raise",
    Icon::BringToFront,
    |e, _| e.reorder_target(true).is_some(),
    |e, _, cx| e.reorder(true, cx),
);
pub(super) const DELETE: ActionButton = (
    "delete",
    Icon::Trash,
    |e, _| e.selected.is_some() && !matches!(e.interaction, Interaction::Transform { .. }),
    |e, _, cx| e.delete(cx),
);
pub(super) const UNDO: ActionButton = (
    "undo",
    Icon::Undo2,
    |e, cx| e.can_restore(false, cx),
    |e, w, cx| e.change_history(false, w, cx),
);
pub(super) const REDO: ActionButton = (
    "redo",
    Icon::Redo2,
    |e, cx| e.can_restore(true, cx),
    |e, w, cx| e.change_history(true, w, cx),
);
pub(super) const HISTORY: &[ActionButton] = &[UNDO, REDO];

pub(super) fn hint(id: &str, action: &str, cx: &App) -> String {
    crate::ui::components::shortcut_hint(
        label(id),
        crate::keymap::KEYMAP
            .editor
            .get(action)
            .and_then(|keys| keys.first()),
        cx,
    )
}

pub(super) fn tool_button(
    tool: &'static Preset,
    editor: Option<&Entity<Editor>>,
    placement: Placement,
    cx: &App,
) -> Button {
    button(tool.id, tool.icon)
        .when_some(tool.tint, |b, c| b.text_color(rgb(c)))
        .tooltip(hint(tool.id, tool.id, cx))
        .tooltip_placement(placement)
        .selected(editor.is_some_and(|e| e.read(cx).preset.id == tool.id))
}

pub(super) fn actions(
    mut strip: Div,
    groups: &[&[ActionButton]],
    entity: &Entity<Editor>,
    placement: Placement,
    cx: &App,
) -> Div {
    let e = entity.read(cx);
    for (i, group) in groups.iter().enumerate() {
        if i > 0 {
            strip = strip.child(divider(cx));
        }
        for &(id, icon, enabled, run) in *group {
            let target = entity.clone();
            strip = strip.child(
                button(id, icon)
                    .tooltip(hint(id, id, cx))
                    .tooltip_placement(placement)
                    .disabled(!enabled(e, cx))
                    .on_click(move |_, window, cx| target.update(cx, |e, cx| run(e, window, cx))),
            );
        }
    }

    strip
}
