pub mod capture;
pub mod floating;
pub mod pin;
pub mod video;
use crate::hotkeys::Quit;
use async_channel::Sender;
use gpui::{App, DisplayId, KeyBinding, Menu, MenuItem, Window, actions};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, rc::Retained, sel};
use objc2_app_kit::{
    NSImage, NSMenu, NSMenuItem, NSScreen, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
    NSView, NSWindow,
};
use objc2_core_graphics::{CGBitmapContextCreate, CGColorSpace, CGContext, CGImage};
use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol, NSRect, NSString, ns_string};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use rust_i18n::t;

actions!(andthen, [CloseWindow]);

// Some mouse drivers send accelerated pixel deltas without a trackpad gesture.
pub fn is_mouse_wheel() -> bool {
    use objc2_app_kit::{NSApplication, NSEventType};
    let mtm = MainThreadMarker::new().expect("AppKit runs on the main thread");
    NSApplication::sharedApplication(mtm)
        .currentEvent()
        .is_some_and(|event| {
            event.r#type() == NSEventType::ScrollWheel
                && event.phase().is_empty()
                && event.momentumPhase().is_empty()
        })
}

// AppKit can decode HEIC, GPUI and the image crate can consume the resulting TIFF.
pub(crate) fn heic_tiff(bytes: &[u8]) -> Option<Vec<u8>> {
    use objc2::{AnyThread, rc::autoreleasepool};
    use objc2_foundation::NSData;
    const MAX_BYTES: usize = 64 * 1024 * 1024;
    if bytes.len() > MAX_BYTES || bytes.get(4..8)? != b"ftyp" {
        return None;
    }
    autoreleasepool(|_| {
        let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(bytes))?;
        let data = image.TIFFRepresentation()?;
        (1..=MAX_BYTES).contains(&data.len()).then(|| data.to_vec())
    })
}

pub fn copy_file(path: &std::path::Path) -> anyhow::Result<()> {
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSPasteboard, NSPasteboardWriting};
    use objc2_foundation::{NSArray, NSURL};

    let url = NSURL::from_file_path(path).ok_or_else(|| anyhow::anyhow!("Invalid file URL"))?;
    let files = NSArray::<ProtocolObject<dyn NSPasteboardWriting>>::from_retained_slice(&[
        ProtocolObject::from_retained(url),
    ]);
    let board = NSPasteboard::generalPasteboard();
    board.clearContents();
    anyhow::ensure!(board.writeObjects(&files), "Pasteboard write failed");
    Ok(())
}

pub fn show_warning(message: &str) {
    use objc2_core_foundation::{
        CFString, CFUserNotification, kCFUserNotificationCautionAlertLevel,
    };

    // A one-way notice needs no host window or app-modal event loop.
    CFUserNotification::display_notice(
        0.,
        kCFUserNotificationCautionAlertLevel,
        None,
        None,
        None,
        Some(&CFString::from_str("AndThen Next")),
        Some(&CFString::from_str(message)),
        None,
    );
}

fn bitmap(image: &CGImage) -> Option<image::RgbaImage> {
    let w = CGImage::width(Some(image));
    let h = CGImage::height(Some(image));
    let mut pixels = image::RgbaImage::new(w as u32, h as u32);
    let space = CGColorSpace::new_device_rgb()?;
    // GPUI uploads BGRA. The context borrows the buffer until drawing completes.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            w,
            h,
            8,
            w * 4,
            Some(&space),
            0x2002,
        )
    }?;
    let mut rect = NSRect::default();
    rect.size.width = w as f64;
    rect.size.height = h as f64;
    CGContext::draw_image(Some(&context), rect, Some(image));
    drop(context);
    Some(pixels)
}

fn screen(id: DisplayId) -> Option<Retained<NSScreen>> {
    NSScreen::screens(MainThreadMarker::new()?)
        .iter()
        .find(|screen| {
            let info = screen.deviceDescription();
            let number = info.objectForKey(ns_string!("NSScreenNumber")).unwrap();
            let value: u32 = unsafe { msg_send![&*number, unsignedIntValue] };
            u64::from(id) == u64::from(value)
        })
}

fn native_window(window: &Window) -> Option<Retained<NSWindow>> {
    native_view(window)?.window()
}

fn native_view(window: &Window) -> Option<&NSView> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    // GPUI owns the NSView for the lifetime of the borrowed window handle.
    Some(unsafe { handle.ns_view.cast::<NSView>().as_ref() })
}

pub fn install_app_menu(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        crate::keymap::Keymap::close(),
        CloseWindow,
        None,
    )]);
    cx.on_action(|_: &CloseWindow, cx| {
        if let Some(window) = cx.active_window() {
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            });
        }
    });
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
        cx.observe_global::<crate::i18n::LocaleChanged>(move |cx| {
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
        open.env_remove("ANDTHEN_DEV_APP")
            .env_remove("ANDTHEN_PRUNE_DX")
            .arg("-W")
            .arg(app);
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
