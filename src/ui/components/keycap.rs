use crate::ui::theme::{self, Typography};
use gpui::{prelude::*, *};
use gpui_component::{ActiveTheme, h_flex, kbd::Kbd};

const KEY_MIN: Pixels = px(25.);
const GAP: Pixels = px(3.);

pub(in crate::ui) fn keycaps(key: &KeybindingKeystroke, cx: &App) -> impl IntoElement {
    let m = key.modifiers();
    let keys = [
        (m.function, "fn"),
        (m.control, "ctrl"),
        (m.alt, "alt"),
        (m.shift, "shift"),
        (m.platform, "cmd"),
        (true, key.key()),
    ];
    h_flex()
        .gap(GAP)
        .children(keys.into_iter().filter(|(show, _)| *show).map(|(_, name)| {
            Kbd::new(Keystroke {
                key: name.into(),
                ..Default::default()
            })
            .outline()
            .min_w(KEY_MIN)
            .px_1p5()
            .py_1()
            .border_b_2()
            .rounded(cx.theme().radius_tokens().md)
            .whitespace_nowrap()
            .type_style(theme::KEYCAP)
            .text_color(cx.theme().foreground)
        }))
}
