#![cfg_attr(windows, windows_subsystem = "windows")]

mod hotkeys;
mod i18n;
mod platform;
mod ui;

use gpui::{App, QuitMode};
use platform::TrayMenu;

rust_i18n::i18n!("locales", fallback = "en");

fn main() {
    let app = gpui_platform::application()
        .with_assets(gpui_kit_assets::AllAssets)
        .with_quit_mode(QuitMode::Explicit);
    #[cfg(target_os = "macos")]
    app.on_reopen(ui::show);
    app.run(move |cx: &mut App| {
        i18n::Language::init(cx);
        gpui_component::init(cx);
        #[cfg(target_os = "macos")]
        platform::install_app_menu(cx);

        hotkeys::Hotkeys::install(cx);
        let mut tray = TrayMenu::default();
        ui::init(cx, &mut tray);
        tray.register("global.quit", |cx| cx.quit());
        tray.install(cx);
        ui::show(cx);
    });
}
