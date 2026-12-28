pub(super) mod color;
pub(super) mod number;
pub(super) mod properties;
use super::{Editor, Interaction, Preset, tools};
use crate::ui::theme;
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Placement, Selectable, Sizable,
    button::{Button, ButtonVariants},
    separator::Separator,
    spinner::Spinner,
};
use gpui_kit_assets::IconName as Icon;
use rust_i18n::t;

const TOOL_ICON: Pixels = px(22.);
const RAIL_BUTTON: Size<Pixels> = size(px(36.), px(34.));
pub(super) const TOOL_GAP: Pixels = px(2.);
const DIVIDER_WIDTH: f32 = 1.;
const DIVIDER_HEIGHT: Pixels = px(18.);
const DIVIDER_MARGIN: f32 = 4.;
pub(super) const DIVIDER_SPACE: Pixels = px(DIVIDER_WIDTH + 2. * DIVIDER_MARGIN);

pub(super) fn label(id: &str) -> String {
    let key = format!("editor.{id}");
    t!(key.as_str()).into_owned()
}

pub(super) fn row() -> Div {
    div()
        .flex()
        .items_center()
        .gap(TOOL_GAP)
        .h(theme::CONTROL_HEIGHT)
        .flex_shrink_0()
}

pub(super) fn divider() -> Separator {
    Separator::vertical()
        .w(px(DIVIDER_WIDTH))
        .h(DIVIDER_HEIGHT)
        .mx(px(DIVIDER_MARGIN))
}

fn toolbar_button(id: &'static str) -> Button {
    Button::new(id)
        .with_size(TOOL_ICON)
        .size(theme::CONTROL_COMPACT)
}

pub(super) fn confirm_button(
    busy: bool,
    confirm: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement + 'static {
    let title = t!("capture.confirm").into_owned();
    toolbar_button("confirm")
        .primary()
        .rounded_full()
        .when_else(busy, |b| b.icon(Spinner::new()), |b| b.icon(Icon::Check))
        .accessibility_label(title.clone())
        .tooltip(crate::ui::components::shortcut_hint(
            title, "capture", "confirm", cx,
        ))
        .tooltip_placement(Placement::Top)
        .on_click(move |_, w, cx| confirm(w, cx))
}

fn button(id: &'static str, icon: Icon) -> Button {
    let title = label(id);
    toolbar_button(id)
        .ghost()
        .icon(icon)
        .accessibility_label(title.clone())
        .tooltip(title)
        .tooltip_placement(Placement::Bottom)
}

pub(super) fn toggle_button(
    id: &'static str,
    icon: Icon,
    active: bool,
    title: Option<String>,
    click: impl Fn(&mut App) + 'static,
) -> impl IntoElement {
    button(id, icon)
        .selected(active)
        .when_some(title, |button, text| button.w_full().label(text))
        .on_click(move |_, _, cx| click(cx))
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
    let mut title = crate::ui::components::shortcut_hint(label(id), "editor", action, cx);
    let finish = match id {
        "polygon" => {
            title.push_str(&format!(" · {}", t!("editor.polygon_hint")));
            "confirm"
        }
        "crop" => {
            title.push_str(&format!(" · {}", t!("editor.crop_hint")));
            "confirm"
        }
        "text" => "finish-text",
        _ => return title,
    };
    if let Some(key) = crate::keymap::Keymap::keys("editor", finish, cx).first() {
        let key = gpui_component::kbd::Kbd::format(key.inner());
        title.push_str(&format!(" · {}", t!("editor.finish_hint", key = key)));
    }
    title
}

pub(super) fn tool_button(
    tool: &'static Preset,
    editor: Option<&Entity<Editor>>,
    placement: Placement,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    button(tool.id, tool.icon)
        .when(placement == Placement::Right, |b| {
            b.w(RAIL_BUTTON.width).h(RAIL_BUTTON.height)
        })
        .flex_shrink_0()
        .when_some(tool.tint, |b, c| b.text_color(rgb(c)))
        .tooltip(hint(tool.id, tool.id, cx))
        .tooltip_placement(placement)
        .selected(editor.is_some_and(|e| e.read(cx).preset.id == tool.id))
        .on_click(move |_, w, cx| on_click(w, cx))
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
            strip = strip.child(divider());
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
