use super::{Control, Section, SettingRow, description, group, hint, label, row, rows};
use crate::ui::{
    components::{icon, keycap::keycaps},
    theme,
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Icon, Sizable,
    button::{Button, ButtonVariants},
    h_flex,
    kbd::Kbd,
};
use gpui_kit_assets::IconName;
use rust_i18n::t;

const CLEAR_ICON: Pixels = px(14.);
const CLEAR_SIZE: Pixels = px(16.);
const RESET_SIZE: Pixels = px(26.);
const LABEL_MIN: Pixels = px(115.);

pub(in crate::ui) fn editable(
    id: String,
    title: &str,
    key: &KeybindingKeystroke,
    edit: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    clear: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Control {
    let edit = Button::new(format!("set-{id}"))
        .small()
        .ghost()
        .px_0()
        .h(theme::CONTROL_COMPACT)
        .accessibility_label(format!("{title}  {}", Kbd::format(key.inner())))
        .child(keycaps(key, cx))
        .on_click(edit);
    let clear = hover_action(
        format!("clear-{id}"),
        IconName::X,
        "binding",
        "shortcuts.clear",
    )
    .absolute()
    .top_0()
    .right_0()
    .secondary()
    .with_size(CLEAR_ICON)
    .size(CLEAR_SIZE)
    .rounded_full()
    .bg(cx.theme().muted_foreground)
    .text_color(cx.theme().background)
    .on_click(clear);
    Control(
        h_flex()
            .group("binding")
            .relative()
            .flex_none()
            .h_8()
            .pr_2()
            .child(edit)
            .child(clear),
    )
}

pub(in crate::ui) fn muted(key: &KeybindingKeystroke, cx: &App) -> Control {
    Control(
        h_flex()
            .mr_2()
            .opacity(theme::DISABLED_OPACITY)
            .child(keycaps(key, cx)),
    )
}

pub(in crate::ui) fn recording(
    id: usize,
    cancel: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Control {
    let cancel = Button::new(("cancel-record", id))
        .small()
        .label(t!("global.cancel").into_owned())
        .accessibility_label(t!("shortcuts.cancel_record").into_owned())
        .on_click(cancel);
    Control(
        h_flex()
            .flex_none()
            .gap_2()
            .child(
                div()
                    .text_color(cx.theme().link)
                    .child(t!("shortcuts.record").into_owned()),
            )
            .child(cancel),
    )
}

pub(in crate::ui) fn add(
    id: usize,
    hint: String,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Control {
    Control(
        div().child(
            icon(("add", id), IconName::Plus, hint)
                .text_color(cx.theme().muted_foreground)
                .on_click(click),
        ),
    )
}

fn hover_action(id: String, symbol: IconName, group: &'static str, label: &'static str) -> Button {
    icon(id, symbol, t!(label).into_owned())
        .opacity(0.)
        .focus_visible(|b| b.opacity(1.))
        .group_hover(group, |b| b.opacity(1.))
}

pub(in crate::ui) fn reset(
    id: usize,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Control {
    Control(
        div().child(
            hover_action(
                format!("reset-{id}"),
                IconName::RotateCcw,
                "shortcut-row",
                "shortcuts.reset",
            )
            .size(RESET_SIZE)
            .on_click(click),
        ),
    )
}

pub(in crate::ui) fn retry(
    id: usize,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Control {
    Control(
        div().child(
            Button::new(("retry", id))
                .small()
                .label(t!("shortcuts.retry").into_owned())
                .on_click(click),
        ),
    )
}

pub(in crate::ui) fn section(
    id: &'static str,
    title: String,
    icon: IconName,
    reset: Option<impl Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    items: Vec<SettingRow>,
    cx: &App,
) -> Section {
    let heading = h_flex()
        .gap_2()
        .child(Icon::new(icon).size(theme::ICON))
        .child(title)
        .child(hint(items.len().to_string(), cx).flex_1())
        .when_some(reset, |d, click| {
            d.child(
                Button::new(format!("reset-{id}"))
                    .ghost()
                    .small()
                    .text_color(cx.theme().link)
                    .label(t!("shortcuts.reset_group").into_owned())
                    .on_click(click),
            )
        });
    Section(group(id, cx).title(heading).child(rows(items, cx)))
}

pub(in crate::ui) fn action(
    title: String,
    icon: IconName,
    error: Option<String>,
    recording: bool,
    keys: Vec<Control>,
    actions: Vec<Control>,
    cx: &App,
) -> SettingRow {
    let keys = h_flex()
        .min_w_0()
        .flex_wrap()
        .justify_end()
        .gap_1()
        .children(keys.into_iter().map(|key| key.0));
    let note = error.map(|text| description(text, cx).text_color(cx.theme().danger));
    let hover = cx.theme().list_hover;
    SettingRow(
        row(cx)
            .gap_2()
            .rounded(cx.theme().radius_tokens().lg)
            .group("shortcut-row")
            .hover(move |d| if recording { d } else { d.bg(hover) })
            .when(recording, |d| d.bg(cx.theme().list_active))
            .child(
                Icon::new(icon)
                    .size(theme::ICON)
                    .text_color(cx.theme().foreground),
            )
            .child(label(title, note).min_w(LABEL_MIN))
            .children(actions.into_iter().map(|action| action.0))
            .child(keys),
    )
}
