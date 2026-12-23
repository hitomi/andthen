mod library;
mod settings;

use gpui::{AnyView, App};
use gpui_kit_assets::IconName;

pub(super) struct Panel {
    pub title: &'static str,
    pub icon: IconName,
    pub view: AnyView,
    pub footer: bool,
}

pub(super) fn register(cx: &mut App) -> Vec<Panel> {
    vec![library::register(cx), settings::register(cx)]
}
