use gpui::App;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
use macos as native;
#[cfg(target_os = "macos")]
pub use macos::install_app_menu;
#[cfg(windows)]
use windows as native;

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
    pub fn register(&mut self, label: &'static str, run: impl Fn(&mut App) + 'static) {
        self.items.push(Item {
            label,
            run: Box::new(run),
        });
    }

    pub fn install(self, cx: &mut App) {
        let (sender, selections) = async_channel::unbounded();
        let labels = self.items.iter().map(|item| item.label).collect();
        let tray = native::install(sender, labels).expect("Could not create the tray menu");
        #[cfg(target_os = "macos")]
        tray.observe_language(cx);

        // Return from the native menu callback before borrowing the GPUI app.
        cx.spawn(async move |cx| {
            let _tray = tray;
            while let Ok(index) = selections.recv().await {
                let item = &self.items[index];
                cx.update(|cx| (item.run)(cx));
            }
        })
        .detach();
    }
}
