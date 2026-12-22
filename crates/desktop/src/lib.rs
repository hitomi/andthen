//! The desktop owns the process event loop. Platform adapters keep native work
//! on the UI thread and return owned messages rather than borrowing an App.
mod access;
mod assistant;
mod capture;
#[cfg(feature = "editor-probe")]
#[doc(hidden)]
pub use capture::host::interaction::exercise_editors;
mod chrome;
mod conversation;
mod feedback;
mod onboarding;
mod operations;
#[cfg(feature = "operation-probe")]
#[doc(hidden)]
pub use operations::probe::exercise_operations;
mod overlay;
mod panels;
mod pin;
mod pin_manager;
mod preferences;
mod quick;
mod raster;
mod recognition;
mod recorder;
mod recording_output;
mod script;
mod services;

mod library;
mod lifecycle;
mod platform;
mod playback;
mod qr;
mod shell;

use gpui::{App, QuitMode};
use std::sync::OnceLock;

static ENGLISH: OnceLock<bool> = OnceLock::new();
fn english() -> bool {
    ENGLISH.get().copied().unwrap_or(true)
}

fn run(english: bool, start: impl FnOnce(&mut App) + 'static) {
    let _ = ENGLISH.set(english);
    let app = gpui_platform::application()
        .with_assets(gpui_kit_assets::AllAssets)
        .with_quit_mode(QuitMode::Explicit);
    #[cfg(target_os = "macos")]
    app.on_reopen(|_| platform::reopen());
    app.run(move |cx| {
        gpui_component::init(cx);
        gpui_component::set_locale(if english { "en" } else { "zh-CN" });
        gpui_component::Theme::sync_system_appearance(None, cx);
        chrome::apply_palette(cx);
        install_jobs(cx);
        script::install(cx);
        start(cx)
    });
}

#[cfg(windows)]
pub fn run_windows() {
    run(platform::english_locale(), |cx| {
        platform::start(cx);
        shell::install(cx);
        overlay::install(cx);
    });
}

#[cfg(target_os = "macos")]
pub use platform::{Host as MacHost, prepare_language, run_mac};

fn install_jobs(cx: &mut App) {
    use andthen_application::workspace::jobs;
    let queue = jobs::bind();
    cx.on_app_quit(|_| {
        jobs::shutdown();
        async {}
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Ok(job) = queue.recv().await {
            cx.spawn(async move |cx| {
                if let Err(issue) = job.await {
                    cx.update(|cx| feedback::show(issue, cx));
                }
            })
            .detach();
        }
    })
    .detach();
}
