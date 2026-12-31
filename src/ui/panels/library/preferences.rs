use super::*;
use crate::ui::components::{
    dropdown::dropdown_menu,
    form::{SettingRow, setting},
};

const MENU_MAX_HEIGHT: Pixels = px(320.);

impl LibraryPanel {
    pub(in crate::ui::panels) fn destination_setting(
        view: &Entity<Self>,
        destination: Destination,
        cx: &App,
    ) -> SettingRow {
        let (id, title, hint) = match destination {
            Destination::Screenshots => (
                "screenshot-library",
                t!("library.screenshots"),
                t!("settings.screenshot_hint"),
            ),
            Destination::Clipboard => (
                "clipboard-library",
                t!("library.clipboard"),
                t!("settings.clipboard_hint"),
            ),
        };
        let panel = view.read(cx);
        let current = panel.destination(destination);
        let root = current.and_then(|id| panel.roots.get(&id));
        let hint = if root.is_some_and(|root| root.options.read_only) {
            t!("settings.read_only_destination")
        } else {
            hint
        };
        let label = root
            .map(|root| root.node.label.clone())
            .unwrap_or_else(|| t!("settings.local_folder").into_owned().into());
        let view = view.clone();
        let dropdown = dropdown_menu(
            id,
            &title,
            label,
            root.map(|root| root.path.display().to_string()),
            move |mut menu, _, cx| {
                menu = menu.scrollable(true).max_h(MENU_MAX_HEIGHT);
                let choice = |label: SharedString, id| {
                    let view = view.clone();
                    PopupMenuItem::new(label)
                        .checked(current == id)
                        .on_click(move |_, _, cx| {
                            view.update(cx, |panel, cx| panel.set_destination(destination, id, cx))
                        })
                };
                menu = menu.item(choice(
                    t!("settings.local_folder").into_owned().into(),
                    None,
                ));
                for (&id, root) in &view.read(cx).roots {
                    if !root.options.read_only || current == Some(id) {
                        menu = menu.item(
                            choice(root.node.label.clone(), Some(id))
                                .disabled(root.options.read_only),
                        );
                    }
                }
                Self::add_menu(view.downgrade(), Some(destination), menu.separator())
            },
        );
        setting(title.into_owned(), Some(hint.into_owned()), dropdown, cx)
    }
}
