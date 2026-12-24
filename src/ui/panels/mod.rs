mod library;
mod settings;

use gpui::{AnyView, App, Entity};
use gpui_component::tree::TreeState;
use gpui_kit_assets::IconName;

pub(super) struct LibraryViews {
    pub view: Entity<library::LibraryPanel>,
    pub expanded: AnyView,
    pub collapsed: AnyView,
    pub tree: Entity<TreeState>,
}

pub(super) struct Panel {
    pub title: &'static str,
    pub icon: IconName,
    pub view: AnyView,
    pub footer: bool,
}

pub(super) fn register(cx: &mut App) -> (Vec<Panel>, LibraryViews) {
    let libraries = library::register(cx);
    let all = Panel {
        title: "library.all",
        icon: IconName::LayoutGrid,
        view: libraries.view.clone().into(),
        footer: false,
    };
    (
        vec![all, settings::register(libraries.view.clone(), cx)],
        libraries,
    )
}
