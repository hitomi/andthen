#![cfg_attr(
    all(windows, not(feature = "hot-reload")),
    windows_subsystem = "windows"
)]

pub mod clipboard;
#[cfg(feature = "hot-reload")]
mod hot_reload;
mod hotkeys;
mod i18n;
mod image_file;
mod keymap;
mod platform;
mod preferences;
pub mod recording;
mod ui;

use gpui::{App, QuitMode};
use platform::TrayMenu;
pub use ui::{pin, viewer};

rust_i18n::i18n!("locales", fallback = "en");

fn main() {
    #[cfg(feature = "hot-reload")]
    hot_reload::init();

    #[cfg(feature = "hot-reload")]
    env_logger::Builder::new()
        .filter_module("gpui::hot_reload", log::LevelFilter::Info)
        .filter_module("andthen_next", log::LevelFilter::Info)
        .init();

    let app = gpui_platform::application()
        .with_assets(gpui_kit_assets::AllAssets)
        .with_quit_mode(QuitMode::Explicit);
    #[cfg(target_os = "macos")]
    app.on_reopen(ui::show);
    app.run(move |cx: &mut App| {
        preferences::Preferences::init(cx);
        gpui_component::init(cx);
        hotkeys::Hotkeys::install(cx);
        #[cfg(target_os = "macos")]
        platform::install_app_menu(cx);

        let mut tray = TrayMenu::default();
        ui::init(cx, &mut tray);
        tray.register("global.quit", |cx| cx.quit());
        tray.install(cx);
        ui::show(cx);
    });
}
