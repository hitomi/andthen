use async_channel::Sender;
use gpui::{ActivationPolicy, App, KeyBinding, Menu, MenuItem, actions};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, rc::Retained, sel};
use objc2_app_kit::{
    NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol, NSString, ns_string};
use rust_i18n::t;

actions!(andthen, [CloseWindow, Quit]);

pub fn install_app_menu(cx: &mut App) {
    cx.on_window_closed(|cx, _| cx.set_activation_policy(ActivationPolicy::Accessory))
        .detach();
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
