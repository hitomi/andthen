use super::*;
use crate::ui::{actions, components::toolbar::button, pin};
use andthen_next::Content;

pub(super) fn buttons(part: &Content, cx: &App) -> Vec<AnyElement> {
    let mime = part.mime();
    let mut buttons = Vec::new();
    if actions::available(mime, cx) {
        let input = part.clone();
        buttons.push(
            button("follow-up", t!("actions.title").into_owned())
                .ghost()
                .icon(IconName::Zap)
                .dropdown_menu(move |menu, _, cx| {
                    let input = input.clone();
                    actions::menu(menu, mime, cx, move |_| Some(input.clone()))
                })
                .into_any_element(),
        );
    }
    if let Some(label) = pin::label(mime) {
        let input = part.clone();
        buttons.push(
            button("pin-clip", t!(label).into_owned())
                .ghost()
                .icon(IconName::Pin)
                .on_click(move |_, _, cx| current::pin_content(input.clone(), None, cx))
                .into_any_element(),
        );
    }
    buttons
}

pub(super) fn reveal(path: std::path::PathBuf) -> Button {
    let title = if cfg!(windows) {
        t!("clipboard_detail.explorer")
    } else {
        t!("clipboard_detail.finder")
    };
    button("reveal", title.into_owned())
        .ghost()
        .icon(IconName::FolderOpen)
        .on_click(move |_, _, cx| cx.reveal_path(&path))
}
