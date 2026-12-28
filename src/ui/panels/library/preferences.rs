use super::*;

const MENU_MAX_HEIGHT: Pixels = px(320.);

impl LibraryPanel {
    fn set_screenshots(id: i64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(
                    async move { Libraries::open_local()?.set_screenshot_library(id) },
                )
                .await;
            match result {
                Ok(()) => {
                    let _ = this.update(cx, |panel, cx| {
                        panel.screenshots = Some(id);
                        cx.refresh_windows();
                    });
                }
                Err(err) => crate::platform::show_warning(&err.to_string()),
            }
        })
        .detach();
    }

    pub(in crate::ui::panels) fn screenshot_selector(
        view: &Entity<Self>,
        cx: &App,
    ) -> crate::ui::components::dropdown::Dropdown {
        let panel = view.read(cx);
        let current = panel.screenshots;
        let root = current.and_then(|id| panel.roots.get(&id));
        let label = root
            .map(|root| root.node.label.clone())
            .unwrap_or_else(|| t!("settings.local_screenshots").into_owned().into());
        let view = view.clone();
        crate::ui::components::dropdown::dropdown_menu(
            "screenshot-library",
            &t!("library.screenshots"),
            label,
            root.map(|root| root.path.display().to_string()),
            move |mut menu, _, cx| {
                menu = menu.scrollable(true).max_h(MENU_MAX_HEIGHT);
                let roots = &view.read(cx).roots;
                for (&id, root) in roots {
                    if root.options.read_only {
                        continue;
                    }
                    let view = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(root.node.label.clone())
                            .checked(current == Some(id))
                            .on_click(move |_, _, cx| {
                                view.update(cx, |_, cx| Self::set_screenshots(id, cx))
                            }),
                    );
                }
                if roots.values().any(|root| !root.options.read_only) {
                    menu = menu.separator();
                }
                Self::add_menu(view.downgrade(), Purpose::Screenshots, menu)
            },
        )
    }
}
