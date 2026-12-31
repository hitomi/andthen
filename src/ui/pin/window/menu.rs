use super::*;
use crate::ui::actions;
use gpui_component::native_menu::NativeMenu;
use rust_i18n::t;

impl Pin {
    pub(super) fn show_menu(&self, position: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let label = if self.folded {
            t!("pin.expand")
        } else {
            t!("pin.fold")
        };
        let menu = NativeMenu::new()
            .menu(label.into_owned(), Box::new(ToggleFold))
            .menu_with_check(
                t!("pin.toolbar").into_owned(),
                self.toolbar,
                Box::new(ToggleToolbar),
            )
            .menu_with_check(
                t!("pin.shadow").into_owned(),
                self.shadow,
                Box::new(ToggleShadow),
            )
            .menu_with_check(
                t!("pin.rounded").into_owned(),
                self.rounded,
                Box::new(ToggleRounded),
            );
        let tools = self.viewer.actions(&self.focus, self.folded, cx);
        let mut menu = self.viewer.menu(menu, self.folded, cx);
        if !tools.content.is_empty() {
            menu = menu.separator();
        }
        for &(label, _, action) in tools.content {
            menu =
                menu.menu_with_disabled(t!(label).into_owned(), tools.empty, action.boxed_clone());
        }
        if let Some((label, mime)) = tools.follow_up {
            let title = t!(label).into_owned();
            menu = if tools.empty {
                menu.menu_with_disabled(title, true, Box::new(NoAction))
            } else {
                menu.submenu(
                    title,
                    actions::native_menu(mime, cx, |action| Box::new(action)),
                )
            };
        }
        if let Some((label, _, action)) = tools.trailing {
            menu = menu.menu(t!(label).into_owned(), action.boxed_clone());
        }
        if !self.folded {
            let mut opacity = NativeMenu::new();
            for percent in (MIN_OPACITY..=100).rev().step_by(10) {
                opacity = opacity.menu_with_check(
                    format!("{percent}%"),
                    self.opacity == percent,
                    Box::new(Opacity(percent)),
                );
            }
            if matches!(self.viewer, Viewer::Image(_)) {
                menu = menu.menu(t!("pin.original_size").into_owned(), Box::new(OriginalSize));
            }
            if !self.viewer.free_resize() {
                menu = menu.menu(t!("pin.reset_size").into_owned(), Box::new(ResetSize));
            }
            menu = menu
                .separator()
                .submenu(t!("pin.opacity").into_owned(), opacity)
                .menu_with_check(
                    t!("pin.wheel_opacity").into_owned(),
                    self.wheel_opacity,
                    Box::new(ToggleWheel),
                );
        }
        window.focus(&tools.focus, cx);
        menu.separator()
            .menu(t!("pin.close").into_owned(), Box::new(ClosePin))
            .show(position, window, cx);
    }
}
