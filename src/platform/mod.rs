use gpui::App;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
use macos as native;
#[cfg(target_os = "macos")]
pub(crate) use macos::heic_tiff;
#[cfg(all(target_os = "macos", feature = "hot-reload"))]
pub use macos::init_hot_reload;
#[cfg(target_os = "macos")]
pub use macos::install_app_menu;
#[cfg(windows)]
use windows as native;

pub use native::{capture, copy_files, floating, pin, video};
pub(crate) use native::{
    clipboard, pin::configure as configure_popup, pin::set_shadow as set_popup_shadow,
};

pub fn precise_scroll(delta: gpui::ScrollDelta) -> bool {
    #[cfg(target_os = "macos")]
    if macos::is_mouse_wheel() {
        return false;
    }
    delta.precise()
}

impl gpui::Global for native::Tray {}

pub(crate) enum PasteAttempt {
    Wait,
    Unavailable,
    #[cfg(target_os = "macos")]
    Permission,
    Sent,
}

struct Item {
    label: &'static str,
    run: Box<dyn Fn(&mut App)>,
}

#[derive(Default)]
pub struct TrayMenu {
    items: Vec<Item>,
}

impl TrayMenu {
    // Register in display order. The first item is the Windows left-click action.
    pub fn register(&mut self, label: &'static str, run: impl Fn(&mut App) + 'static) -> usize {
        #[cfg(feature = "hot-reload")]
        let run = crate::hot_reload::callback(run);
        self.items.push(Item {
            label,
            run: Box::new(run),
        });
        self.items.len() - 1
    }

    pub fn set_label(index: usize, label: &'static str, cx: &mut App) {
        if cx.has_global::<native::Tray>() {
            cx.global_mut::<native::Tray>().set_label(index, label);
        }
    }

    pub fn install(self, cx: &mut App) {
        let (sender, selections) = async_channel::unbounded();
        let labels = self.items.iter().map(|item| item.label).collect();
        let tray = native::install(sender, labels).expect("Could not create the tray menu");
        #[cfg(target_os = "macos")]
        tray.observe_language(cx);
        cx.set_global(tray);

        // Return from the native menu callback before borrowing the GPUI app.
        cx.spawn(async move |cx| {
            while let Ok(index) = selections.recv().await {
                let item = &self.items[index];
                cx.update(|cx| (item.run)(cx));
            }
        })
        .detach();
    }
}

// Native desktop coordinates: Quartz points on macOS, physical pixels on Windows.
#[derive(Clone, Copy)]
pub struct WindowTarget {
    pub id: usize,
    pub pid: u32,
    pub bounds: gpui::Bounds<gpui::Pixels>,
}
