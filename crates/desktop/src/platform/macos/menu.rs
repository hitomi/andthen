//! AppKit owns tracking and responder-chain selectors. The menu reads the live
//! application at open time. Each item retains its own immutable command; a
//! nested event loop cannot redirect a queued Stop to a newer recording.
use super::{DesktopWorkspace, LibrarySection, Request, hotkey, permissions, send, startup};
use crate::library::label;
use andthen_application::{
    preferences::hotkeys, recording::control::Stop, workspace::events::Event,
};
use objc2::{
    DefinedClass, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{ProtocolObject, Sel},
    sel,
};
use objc2_app_kit::{
    NSApplication, NSCellImagePosition, NSEventModifierFlags as Flags, NSImage, NSMenu,
    NSMenuDelegate, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength, NSWorkspace,
};
use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol, NSString, NSURL, ns_string};
use std::cell::RefCell;

enum Item {
    Key(&'static str),
    Library(Option<LibrarySection>),
    Show(&'static str),
    Stop(Stop),
    History,
    Video,
    Qr,
    Access,
    Trial,
    RecordHistory(bool),
    Quit,
}
impl Item {
    fn run(&self, mtm: MainThreadMarker) {
        let Some(app) = DesktopWorkspace::application() else {
            return;
        };
        match self {
            Self::Key(key) => hotkey::activate(key, None),
            Self::Library(section) => {
                send(Request::OpenLibrary(*section, None));
            }
            Self::Show(section) => {
                send(Request::Navigate((*section).into(), true));
            }
            Self::Stop(expected) => {
                if app.recorder.accepts_stop(expected) {
                    super::recording::stop();
                }
            }
            Self::History => {
                andthen_application::input::bubbles::shortcut("history", None);
            }
            Self::Video => {
                send(Request::ChooseVideo);
            }
            Self::Qr => {
                send(Request::Generate(String::new()));
            }
            Self::Access => {
                send(Request::Permission(permissions::Action::Open(
                    None, None, None,
                )));
            }
            Self::Trial => {
                if DesktopWorkspace::is_trial()
                    && let Some(store) = app.store()
                    && let Some(path) = store.root().to_str()
                {
                    NSWorkspace::sharedWorkspace()
                        .openURL(&NSURL::fileURLWithPath(&NSString::from_str(path)));
                }
            }
            Self::RecordHistory(enable) => {
                if *enable == DesktopWorkspace::history_paused() {
                    startup::enable(if *enable {
                        Event::EnableHistory
                    } else {
                        Event::PauseHistory
                    });
                }
            }
            Self::Quit => NSApplication::sharedApplication(mtm).terminate(None),
        }
    }
}

define_class!(
    // SAFETY: ordinary NSObject with main-thread-only command state.
    #[unsafe(super=NSObject)]
    #[name="AndThenMenuTarget"]
    #[thread_kind=MainThreadOnly]
    #[ivars=Option<Item>]
    struct Target;
    unsafe impl NSObjectProtocol for Target {}
    unsafe impl NSMenuDelegate for Target {
        #[unsafe(method(menuNeedsUpdate:))]
        fn needs_update(&self,menu:&NSMenu){
            status_menu(menu,self.mtm());
        }
    }
    impl Target{
        #[unsafe(method(andThenRun:))]
        fn run(&self,_sender:&NSMenuItem){
            if let Some(action)=self.ivars(){action.run(self.mtm());}
        }
    }
);
impl Target {
    fn new(item: Option<Item>, mtm: MainThreadMarker) -> Retained<Self> {
        let target = Self::alloc(mtm).set_ivars(item);
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(target), init] }
    }
}

struct Status {
    item: Retained<NSStatusItem>,
    _delegate: Retained<Target>,
}
thread_local! {static BAR:RefCell<Option<Status>>=const{RefCell::new(None)};}
pub(super) fn install() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let delegate = Target::new(None, mtm);
    let menu = NSMenu::new(mtm);
    menu.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    item.setMenu(Some(&menu));
    BAR.replace(Some(Status {
        item,
        _delegate: delegate,
    }));
    update();
    main_menu(mtm);
}
pub(super) fn shutdown() {
    if let Some(bar) = BAR.take() {
        NSStatusBar::systemStatusBar().removeStatusItem(&bar.item);
    }
}
pub(super) fn update() {
    let Some(app) = DesktopWorkspace::application() else {
        return;
    };
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(item) = BAR.with_borrow(|bar| bar.as_ref().map(|bar| bar.item.clone())) else {
        return;
    };
    let Some(button) = item.button(mtm) else {
        return;
    };
    let text = app.recorder.display().title(crate::english());
    let image = if text.is_empty() {
        NSImage::imageNamed(ns_string!("MenuBar")).or_else(|| symbol("square.on.square.dashed"))
    } else {
        symbol("stop.circle.fill")
    };
    button.setImage(image.as_deref());
    button.setImagePosition(NSCellImagePosition::ImageLeading);
    button.setTitle(&NSString::from_str(&if text.is_empty() {
        text
    } else {
        format!("  {text}")
    }));
}
fn symbol(name: &str) -> Option<Retained<NSImage>> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)
}
fn add(menu: &NSMenu, title: &str, action: Option<Sel>, key: &str) -> Retained<NSMenuItem> {
    // SAFETY: only standard responder-chain selectors and andThenRun: are
    // supplied. All take the sender as their only argument.
    unsafe {
        menu.addItemWithTitle_action_keyEquivalent(
            &NSString::from_str(title),
            action,
            &NSString::from_str(key),
        )
    }
}
fn item(menu: &NSMenu, title: &str, icon: &str, key: &str, action: Item) {
    let target = Target::new(Some(action), menu.mtm());
    let entry = add(menu, title, Some(sel!(andThenRun:)), key);
    // SAFETY: representedObject retains the target for the entire item lifetime.
    unsafe {
        entry.setRepresentedObject(Some(&target));
        entry.setTarget(Some(&target));
    }
    if !icon.is_empty() {
        entry.setImage(symbol(icon).as_deref());
    }
}
fn sub(menu: &NSMenu, title: &str, icon: &str) -> Retained<NSMenu> {
    let entry = add(menu, title, None, "");
    if !icon.is_empty() {
        entry.setImage(symbol(icon).as_deref());
    }
    let child = NSMenu::new(menu.mtm());
    child.setTitle(&NSString::from_str(title));
    entry.setSubmenu(Some(&child));
    child
}
fn line(menu: &NSMenu) {
    menu.addItem(&NSMenuItem::separatorItem(menu.mtm()));
}
fn status_menu(menu: &NSMenu, _mtm: MainThreadMarker) {
    use Item::*;
    menu.removeAllItems();
    let Some(app) = DesktopWorkspace::application() else {
        return;
    };
    let key = |menu: &NSMenu, id: &'static str, icon: &str| {
        let en = crate::english();
        let hint = app
            .preferences
            .get()
            .map(|p| p.key_title(id, en))
            .unwrap_or_default();
        let name = hotkeys::name(id, en);
        let title = if hint.is_empty() {
            name.to_owned()
        } else {
            format!("{name}      {hint}")
        };
        item(menu, &title, icon, "", Key(id));
    };
    let display = app.recorder.display();
    if let Some(token) = app.recorder.stop_target() {
        item(
            menu,
            label("停止录制", "Stop Recording"),
            "stop.circle.fill",
            "",
            Stop(token),
        );
    } else if display.saving() {
        add(menu, label("正在保存录屏…", "Saving Recording…"), None, "").setEnabled(false);
    }
    if app.recorder.has_warning() {
        item(
            menu,
            label("查看录屏提示", "Review Recording Notice"),
            "exclamationmark.triangle",
            "",
            Library(Some(LibrarySection::Recordings)),
        );
    }
    if menu.numberOfItems() > 0 {
        line(menu);
    }
    let trial = DesktopWorkspace::is_trial();
    item(
        menu,
        if trial {
            label("临时资料库", "Trial Library")
        } else {
            label("资料库", "Library")
        },
        "books.vertical",
        "",
        Library(None),
    );
    line(menu);
    key(menu, "截图", "viewfinder");
    if !display.saving() && !display.can_stop() {
        key(menu, "录屏", "record.circle");
    }
    item(
        menu,
        label("剪贴板历史", "Clipboard History"),
        "clock",
        "",
        History,
    );
    let pins = sub(menu, label("贴窗", "Pins"), "pin");
    key(&pins, "贴出当前剪贴板", "pin");
    item(&pins, label("贴视频…", "Pin Video…"), "video", "", Video);
    line(&pins);
    key(&pins, "显示或隐藏全部贴窗", "eye");
    item(
        &pins,
        label("管理贴窗", "Manage Pins"),
        "square.stack",
        "",
        Show("pins"),
    );
    let more = sub(menu, label("更多工具", "More Tools"), "ellipsis.circle");
    for (id, icon) in [
        ("截取上次区域", "rectangle.dashed"),
        ("专用复制", "doc.on.doc"),
        ("剪贴板快览", "clipboard.fill"),
        ("快速粘贴", "clipboard"),
    ] {
        key(&more, id, icon);
    }
    item(
        &more,
        label("生成二维码…", "Generate QR Code…"),
        "qrcode",
        "",
        Qr,
    );
    line(&more);
    item(
        &more,
        label("后续操作", "Follow-up Actions"),
        "bolt",
        "",
        Library(Some(LibrarySection::FollowUps)),
    );
    item(
        &more,
        label("AI 调用历史", "AI History"),
        "bubble.left.and.bubble.right",
        "",
        Library(Some(LibrarySection::Conversations)),
    );
    line(&more);
    item(
        &more,
        label("权限与访问…", "Permissions & Access…"),
        "hand.raised",
        "",
        Access,
    );
    if trial {
        item(
            &more,
            label("在访达中查看临时资料库", "Show Trial Library in Finder"),
            "folder",
            "",
            Trial,
        );
    }
    line(menu);
    if DesktopWorkspace::history_paused() {
        item(
            menu,
            label("开启剪贴板记录", "Enable Clipboard History"),
            "play.circle",
            "",
            RecordHistory(true),
        );
    } else {
        item(
            menu,
            label("暂停剪贴板记录", "Pause Clipboard History"),
            "pause.circle",
            "",
            RecordHistory(false),
        );
    }
    item(
        menu,
        label("设置…", "Settings…"),
        "gearshape",
        "",
        Show("settings"),
    );
    item(menu, label("退出 AndThen", "Quit AndThen"), "", "", Quit);
}

fn main_menu(mtm: MainThreadMarker) {
    use Item::*;
    let app = NSApplication::sharedApplication(mtm);
    let main = NSMenu::new(mtm);
    let root = sub(&main, "AndThen", "");
    add(
        &root,
        label("关于 AndThen", "About AndThen"),
        Some(sel!(orderFrontStandardAboutPanel:)),
        "",
    );
    line(&root);
    item(
        &root,
        label("设置…", "Settings…"),
        "",
        ",",
        Show("settings"),
    );
    line(&root);
    let services = sub(&root, label("服务", "Services"), "");
    app.setServicesMenu(Some(&services));
    line(&root);
    add(
        &root,
        label("隐藏 AndThen", "Hide AndThen"),
        Some(sel!(hide:)),
        "h",
    );
    add(
        &root,
        label("隐藏其他", "Hide Others"),
        Some(sel!(hideOtherApplications:)),
        "h",
    )
    .setKeyEquivalentModifierMask(Flags::Command | Flags::Option);
    add(
        &root,
        label("全部显示", "Show All"),
        Some(sel!(unhideAllApplications:)),
        "",
    );
    line(&root);
    add(
        &root,
        label("退出 AndThen", "Quit AndThen"),
        Some(sel!(terminate:)),
        "q",
    );
    let file = sub(&main, label("文件", "File"), "");
    item(&file, label("截图…", "Capture…"), "", "", Key("截图"));
    item(&file, label("录屏…", "Record Screen…"), "", "", Key("录屏"));
    item(&file, label("贴视频…", "Pin Video…"), "", "", Video);
    item(&file, label("生成二维码…", "Generate QR Code…"), "", "", Qr);
    line(&file);
    add(
        &file,
        label("关闭窗口", "Close Window"),
        Some(sel!(performClose:)),
        "w",
    );
    let edit = sub(&main, label("编辑", "Edit"), "");
    // Keep the exact GPUI tags. Native field editors must retain first refusal.
    let registered = app
        .mainMenu()
        .and_then(|m| m.itemAtIndex(m.numberOfItems().checked_sub(1).filter(|i| *i >= 0)?))
        .and_then(|i| i.submenu());
    for (title, action, key) in [
        (label("撤销", "Undo"), sel!(undo:), "z"),
        (label("重做", "Redo"), sel!(redo:), "Z"),
        (label("剪切", "Cut"), sel!(cut:), "x"),
        (label("复制", "Copy"), sel!(copy:), "c"),
        (label("粘贴", "Paste"), sel!(paste:), "v"),
        (label("全选", "Select All"), sel!(selectAll:), "a"),
    ] {
        let entry = add(&edit, title, Some(action), key);
        let index = edit.numberOfItems() - 1;
        if let Some(menu) = registered.as_ref()
            && index < menu.numberOfItems()
            && let Some(old) = menu.itemAtIndex(index)
        {
            entry.setTag(old.tag());
        }
        entry.setKeyEquivalentModifierMask(if key == "Z" {
            Flags::Command | Flags::Shift
        } else {
            Flags::Command
        });
    }
    let window = sub(&main, label("窗口", "Window"), "");
    add(
        &window,
        label("最小化", "Minimize"),
        Some(sel!(performMiniaturize:)),
        "m",
    );
    add(&window, label("缩放", "Zoom"), Some(sel!(performZoom:)), "");
    line(&window);
    item(&window, label("资料库", "Library"), "", "", Library(None));
    item(
        &window,
        label("管理贴窗", "Manage Pins"),
        "",
        "",
        Show("pins"),
    );
    line(&window);
    add(
        &window,
        label("前置全部窗口", "Bring All to Front"),
        Some(sel!(arrangeInFront:)),
        "",
    );
    app.setWindowsMenu(Some(&window));
    app.setMainMenu(Some(&main));
}
