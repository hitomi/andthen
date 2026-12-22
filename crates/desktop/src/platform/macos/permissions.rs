//! macOS permission facts and consent prompts. The shared guide owns offers,
//! revalidation, resume and restart. Only a direct action may prompt the OS.
mod control;
use super::{DesktopWorkspace, Request, send};
use crate::shell;
use andthen_application::{
    permissions::{Feature, Kind, Retry, Status, System},
    workspace::events::Event,
};
use gpui::AsyncApp;
use objc2::{class, msg_send};
use objc2_app_kit::{
    NSPasteboard, NSPasteboardAccessBehavior, NSPasteboardTypeString, NSWorkspace,
};
use objc2_foundation::{NSString, NSURL};
use std::time::Duration;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}
#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeAudio: &'static NSString;
}

/// The completion may run on Apple's arbitrary queue. Only signal the UI
/// task; it re-reads the actual authorization for the same pending take.
pub(super) async fn microphone() {
    let (done, reply) = async_channel::bounded(1);
    let block = block2::RcBlock::new(move |_: objc2::runtime::Bool| {
        let _ = done.try_send(());
    });
    // SAFETY: AVCaptureDevice copies this block and uses the BOOL ABI.
    unsafe {
        let _: () = objc2::msg_send![class!(AVCaptureDevice), requestAccessForMediaType: AVMediaTypeAudio, completionHandler:&*block];
    }
    let _ = reply.recv().await;
}

pub(super) struct Mac;
impl System for Mac {
    fn scoped_control(&self) -> bool {
        control::scoped()
    }
    fn status(&self, kind: Kind, target: Option<&str>) -> Status {
        match kind {
            // SAFETY: a non-interactive CoreGraphics preflight on the main thread.
            Kind::Screen => {
                if unsafe { CGPreflightScreenCaptureAccess() } {
                    Status::Allowed
                } else {
                    Status::Unavailable
                }
            }
            Kind::Control => control::status(target),
            Kind::Paste => match NSPasteboard::generalPasteboard().accessBehavior() {
                NSPasteboardAccessBehavior::AlwaysAllow => Status::Allowed,
                NSPasteboardAccessBehavior::AlwaysDeny => Status::Denied,
                NSPasteboardAccessBehavior::Ask => Status::Ask,
                _ => Status::System,
            },
            Kind::Microphone => {
                // SAFETY: AVAuthorizationStatus is NSInteger. Reading status
                // does not initiate a microphone request.
                let status: isize = unsafe {
                    msg_send![class!(AVCaptureDevice),authorizationStatusForMediaType:AVMediaTypeAudio]
                };
                match status {
                    3 => Status::Allowed,
                    2 => Status::Denied,
                    1 => Status::Restricted,
                    _ => Status::Optional,
                }
            }
        }
    }
    fn request(&self, kind: Kind, target: Option<&str>) {
        match kind {
            Kind::Screen => {
                unsafe { CGRequestScreenCaptureAccess() };
            }
            Kind::Control => {
                control::request(target);
            }
            Kind::Paste => {
                let _ = NSPasteboard::generalPasteboard()
                    .stringForType(unsafe { NSPasteboardTypeString });
            }
            Kind::Microphone => (),
        }
    }
    fn settings(&self, kind: Kind) -> bool {
        let name = match kind {
            Kind::Screen => "ScreenCapture",
            Kind::Control => "Accessibility",
            Kind::Paste => "Pasteboard",
            Kind::Microphone => "Microphone",
        };
        open(&format!(
            "x-apple.systempreferences:com.apple.preference.security?Privacy_{name}"
        ))
    }
    fn changed(&self, kind: Kind, status: Status) {
        match kind {
            Kind::Control => {
                andthen_application::input::bubbles::surface::accessibility_changed();
            }
            Kind::Paste if status == Status::Denied => super::startup::enable(Event::PasteRevoked),
            _ => (),
        }
    }
}
fn open(path: &str) -> bool {
    NSURL::URLWithString(&NSString::from_str(path))
        .is_some_and(|url| NSWorkspace::sharedWorkspace().openURL(&url))
}

pub(super) enum Action {
    Open(Option<Kind>, Option<(String, String)>, Option<Retry>),
    SpecialCopy(Option<(String, String)>),
    Inspect,
    Command(u8, String, String, String),
}

pub(super) fn paste() {
    send(Request::Permission(Action::Open(
        Some(Kind::Paste),
        None,
        None,
    )));
}
pub(super) fn screen(retry: Option<&str>) {
    send(Request::Permission(Action::Open(
        Some(Kind::Screen),
        None,
        retry.and_then(Retry::parse),
    )));
}
fn kind(id: &str) -> Option<Kind> {
    match id {
        "macwindow" => Some(Kind::Screen),
        "accessibility" => Some(Kind::Control),
        "clipboard" => Some(Kind::Paste),
        "mic" => Some(Kind::Microphone),
        _ => None,
    }
}

pub(super) fn request_control(bundle: Option<&str>, name: &str) {
    let target = bundle.map(|id| {
        (
            id.to_owned(),
            if name.trim().is_empty() { id } else { name }.to_owned(),
        )
    });
    send(Request::Permission(Action::Open(
        Some(Kind::Control),
        target,
        None,
    )));
}

pub(super) fn watch(active: bool) {
    use block2::RcBlock;
    use objc2::{
        rc::Retained,
        runtime::{NSObjectProtocol, ProtocolObject},
    };
    use objc2_app_kit::NSApplicationDidBecomeActiveNotification;
    use objc2_foundation::{NSNotification, NSNotificationCenter};
    thread_local! {static WATCH:std::cell::RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>>=const{std::cell::RefCell::new(None)};}
    let center = NSNotificationCenter::defaultCenter();
    if let Some(token) = WATCH.take() {
        // SAFETY: the registration belongs to this observer and is released once.
        unsafe {
            center.removeObserver((*token).as_ref());
        }
    }
    if active {
        let inspect = RcBlock::new(|_: std::ptr::NonNull<NSNotification>| {
            send(Request::Permission(Action::Inspect));
        });
        // SAFETY: NSApplication posts this notification on the UI thread.
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSApplicationDidBecomeActiveNotification),
                None,
                None,
                &inspect,
            )
        };
        WATCH.replace(Some(token));
    }
}

pub(super) fn capture_failure(declined: bool, record: bool, previous: bool, reason: &str) {
    let Some(app) = DesktopWorkspace::application() else {
        return;
    };
    let id = if record {
        Retry::Record
    } else if previous {
        Retry::Previous
    } else {
        Retry::Capture
    };
    if app.permissions.screen_failure(declined, &Mac) {
        screen(Some(id.id()));
    } else {
        let name = andthen_application::preferences::hotkeys::name(id.id(), crate::english());
        let text = if crate::english() {
            format!("Couldn’t start {name}. {reason}")
        } else {
            format!("无法开始{name}。{reason}")
        };
        send(Request::Feedback(text));
    }
}
pub(super) fn preflight() -> bool {
    DesktopWorkspace::application()
        .is_some_and(|app| app.permissions.check(Kind::Screen, &Mac) == Status::Allowed)
}
pub(super) fn allowed(id: Option<&str>) -> bool {
    control::status(id) == Status::Allowed
}

pub(super) fn receive(action: Action, cx: &mut AsyncApp) {
    let Some(app) = DesktopWorkspace::application() else {
        return;
    };
    let guide = &app.permissions;
    let mut present = false;
    match action {
        Action::Open(focus, target, retry) => {
            guide.open(focus, target.filter(|_| Mac.scoped_control()), retry);
            present = true;
        }
        Action::SpecialCopy(target) => {
            guide.open(
                Some(Kind::Control),
                target.filter(|_| Mac.scoped_control()),
                None,
            );
            guide.select(Feature::SpecialCopy);
            present = true;
        }
        Action::Inspect => {
            if !cx.update(|cx| shell::watching_permissions(cx)) {
                if guide.status(Kind::Control).is_some()
                    || app.preferences.get().is_some_and(|p| p.panel().0.bubble)
                {
                    guide.check(Kind::Control, &Mac);
                }
                return;
            }
        }
        Action::Command(panel, op, id, value) => {
            if !cx.update(|cx| shell::permission_owner(panel, cx)) {
                return;
            }
            match op.as_str() {
                "guide" => {
                    let feature = guide.feature();
                    guide.open(None, None, None);
                    guide.select(feature);
                    present = true;
                }
                "checkControl" => {
                    if guide.check(Kind::Control, &Mac) == Status::Unavailable {
                        guide.open(Some(Kind::Control), None, None);
                        present = true;
                    }
                }
                "access.command" | "access.paste" => {
                    if let (Some(kind), Ok(revision)) = (kind(&id), value.parse()) {
                        guide.act(kind, revision, op == "access.paste", &Mac);
                    }
                }
                "access.help" => {
                    open("https://support.apple.com/en-us/149699");
                }
                "history" => {
                    guide.check(Kind::Paste, &Mac);
                    if guide.can_enable_history() && DesktopWorkspace::history_paused() {
                        super::startup::enable(Event::EnableHistory);
                    }
                }
                "restart" => {
                    guide.check(Kind::Screen, &Mac);
                    if guide.restart() {
                        DesktopWorkspace::restart_for_screen();
                    }
                }
                "resume" => {
                    if let Some(retry) = guide.resume(&id, &Mac) {
                        cx.update(shell::close_access);
                        let owner = std::rc::Rc::downgrade(&app);
                        cx.spawn(async move |cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(250))
                                .await;
                            if DesktopWorkspace::application().is_some_and(|live| {
                                std::rc::Weak::ptr_eq(&std::rc::Rc::downgrade(&live), &owner)
                            }) && !cx.update(|cx| shell::permission_owner(2, cx))
                            {
                                super::hotkey::resume(retry);
                            }
                        })
                        .detach();
                        return;
                    }
                }
                "check" => (),
                _ => return,
            }
        }
    }
    guide.refresh(&Mac);
    cx.update(|cx| {
        if present {
            shell::show("access", true, cx);
        }
        shell::refresh_permissions(cx);
    });
}

pub(super) fn closed() {
    if let Some(app) = DesktopWorkspace::application() {
        app.permissions.open(None, None, None);
    }
}
