pub(super) mod actions;
pub(super) mod library;
mod settings;

pub(super) use library::LibraryPanel;

use super::main_window::MainWindow;
use gpui::{AnyView, Context, Entity};
use gpui_component::tree::TreeState;
use gpui_kit_assets::IconName;

pub(super) struct LibraryViews {
    pub view: Entity<LibraryPanel>,
    pub expanded: AnyView,
    pub collapsed: AnyView,
    pub tree: Entity<TreeState>,
}

pub(super) struct Panel {
    pub title: &'static str,
    pub icon: IconName,
    pub view: AnyView,
    pub standalone: bool,
}

pub(super) fn register(library: Entity<LibraryPanel>, cx: &mut Context<MainWindow>) -> Vec<Panel> {
    vec![
        Panel {
            title: "library.all",
            icon: IconName::LayoutGrid,
            view: library.clone().into(),
            standalone: false,
        },
        actions::register(cx),
        settings::register(library, cx),
    ]
}
