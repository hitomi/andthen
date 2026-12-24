pub mod capture;
pub mod video;
use async_channel::Sender;
use gpui::{App, KeyBinding, Menu, MenuItem, actions};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, rc::Retained, sel};
use objc2_app_kit::{
    NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol, NSString, ns_string};
use rust_i18n::t;

actions!(andthen, [CloseWindow, Quit]);

pub fn install_app_menu(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-q", Quit, None),
    ]);
    cx.on_action(|_: &CloseWindow, cx| {
        if let Some(window) = cx.active_window() {
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            });
        }
    });
    cx.on_action(|_: &Quit, cx| cx.quit());
    update_menu(cx);
}

fn update_menu(cx: &App) {
    cx.set_menus([Menu::new("AndThen Next").items([
        MenuItem::action(t!("window.close").into_owned(), CloseWindow),
        MenuItem::action(t!("global.quit").into_owned(), Quit),
    ])]);
}

define_class!(
    #[unsafe(super = NSObject)]
    #[name = "AndThenTrayTarget"]
    #[thread_kind = MainThreadOnly]
    #[ivars = Sender<usize>]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(selectItem:))]
        fn select_item(&self, item: &NSMenuItem) {
            let _ = self.ivars().try_send(item.tag() as usize);
        }
    }
);

pub struct Tray {
    item: Retained<NSStatusItem>,
    _target: Retained<Target>,
    entries: Vec<(&'static str, Retained<NSMenuItem>)>,
}

pub fn install(sender: Sender<usize>, labels: Vec<&'static str>) -> std::io::Result<Tray> {
    let mtm = MainThreadMarker::new().expect("AppKit runs on the main thread");
    let target = Target::alloc(mtm).set_ivars(sender);
    // NSObject's designated initializer.
    let target: Retained<Target> = unsafe { msg_send![super(target), init] };
    let menu = NSMenu::new(mtm);
    let mut entries = Vec::new();
    for (index, label) in labels.into_iter().enumerate() {
        // The tray retains the target for the selector while the menu is installed.
        unsafe {
            let entry = menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str(&t!(label)),
                Some(sel!(selectItem:)),
                ns_string!(""),
            );
            entry.setTag(index as isize);
            entry.setTarget(Some(&target));
            entries.push((label, entry));
        }
    }
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    item.setMenu(Some(&menu));
    let button = item
        .button(mtm)
        .ok_or_else(|| std::io::Error::other("Missing status bar button"))?;
    let image = NSImage::imageNamed(ns_string!("MenuBar")).or_else(|| {
        NSImage::imageWithSystemSymbolName_accessibilityDescription(
            ns_string!("square.on.square.dashed"),
            None,
        )
    });
    button.setImage(image.as_deref());
    Ok(Tray {
        item,
        _target: target,
        entries,
    })
}

impl Tray {
    pub fn observe_language(&self, cx: &mut App) {
        let entries = self.entries.clone();
        cx.observe_global::<crate::i18n::Language>(move |cx| {
            update_menu(cx);
            for &(label, ref entry) in &entries {
                entry.setTitle(&NSString::from_str(&t!(label)));
            }
        })
        .detach();
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
    }
}

#[cfg(feature = "hot-reload")]
pub fn init_hot_reload() {
    use std::{env, fs, os::unix::process::CommandExt, process::Command, sync::Arc};

    // dx starts the executable directly. Launch the bundle via Launch Services
    // so macOS attributes screen capture to AndThen Next. Only the dx child
    // receives ANDTHEN_DEV_APP, not the app opened by Launch Services.
    if let Some(app) = env::var_os("ANDTHEN_DEV_APP") {
        let mut open = Command::new("/usr/bin/open");
        open.env_remove("ANDTHEN_DEV_APP").arg("-W").arg(app);
        if let Some(log) = env::var_os("ANDTHEN_DEV_LOG") {
            open.arg("--stderr").arg(log);
        }
        for (key, value) in env::vars().filter(|(key, _)| key.starts_with("DIOXUS_")) {
            open.arg("--env").arg(format!("{key}={value}"));
        }
        panic!("Could not launch development bundle: {}", open.exec());
    }

    // dx 0.7.10 writes artifacts inside the signed bundle. After dlopen the
    // patch stays mapped without its directory entry.
    subsecond::register_handler(Arc::new(|| {
        // Borrow the current table only during this patch's completion callback.
        let Some(table) = (unsafe { subsecond::get_jump_table() }) else {
            return;
        };
        let Some(dir) = table.lib.parent() else {
            return;
        };
        if !dir.ends_with("AndthenNext.app/Contents/MacOS") {
            return;
        }
        for path in [
            table.lib.clone(),
            dir.join("stub.o"),
            dir.join("../../index.html"),
        ] {
            if let Err(err) = fs::remove_file(&path)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                eprintln!("Could not remove dx artifact {}: {err}", path.display());
            }
        }
    }));
}
