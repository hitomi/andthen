use super::Panel;
use crate::{
    i18n::Language,
    ui::components::{ShortcutEditor, dropdown},
};
use gpui::{prelude::*, *};
use gpui_component::ActiveTheme;
use gpui_kit_assets::IconName;
use rust_i18n::t;

pub(super) fn register(cx: &mut App) -> Panel {
    Panel {
        title: "settings.title",
        icon: IconName::Settings,
        view: cx
            .new(|cx| Settings {
                shortcuts: cx.new(ShortcutEditor::new),
            })
            .into(),
        footer: true,
    }
}

struct Settings {
    shortcuts: Entity<ShortcutEditor>,
}

impl Render for Settings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selector = dropdown(
            "language",
            cx.global::<Language>().clone(),
            Language::options(),
            Language::name,
            Language::select,
        );
        let card = || {
            div()
                .px(px(16.))
                .py(px(12.))
                .rounded(px(10.))
                .bg(cx.theme().background)
                .border_1()
                .border_color(cx.theme().border)
        };
        div()
            .p(px(16.))
            .flex()
            .flex_col()
            .gap_3()
            .text_size(px(14.))
            .child(
                card()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(t!("settings.language").into_owned())
                    .child(selector),
            )
            .child(
                div()
                    .mt_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t!("shortcuts.title").into_owned()),
            )
            .child(card().child(self.shortcuts.clone()))
    }
}
