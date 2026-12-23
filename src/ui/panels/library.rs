use super::Panel;
use gpui::{prelude::*, *};
use gpui_kit_assets::IconName;

pub(super) fn register(cx: &mut App) -> Panel {
    Panel {
        title: "library.title",
        icon: IconName::LayoutGrid,
        view: cx.new(|_| LibraryPanel).into(),
        footer: false,
    }
}

struct LibraryPanel;

impl Render for LibraryPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full()
    }
}
