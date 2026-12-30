use super::*;
use gpui_component::native_menu::NativeMenu;
use rust_i18n::t;

impl Pin {
    pub(super) fn menu(&self, cx: &App) -> NativeMenu {
        let label = if self.folded {
            t!("pin.expand")
        } else {
            t!("pin.fold")
        };
        let mut menu = NativeMenu::new()
            .menu(label.into_owned(), Box::new(ToggleFold))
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
        menu = self.viewer.menu(menu, self.folded, cx);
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
        menu.separator()
            .menu(t!("pin.close").into_owned(), Box::new(ClosePin))
    }
}
