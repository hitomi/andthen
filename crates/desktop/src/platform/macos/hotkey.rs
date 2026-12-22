//! Carbon owns registered system shortcuts. A short-lived local event monitor
//! records unregistered keys only while the active settings window requests it.
use super::popup::native;
use andthen_application::preferences::{Profile, tools::Shortcut};
use andthen_application::workspace::DesktopWorkspace;
use block2::RcBlock;
use gpui::Window;
use objc2::{
    MainThreadMarker,
    rc::Retained,
    runtime::{AnyObject, NSObjectProtocol, ProtocolObject},
};
use objc2_app_kit::{
    NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSWindowDidResignKeyNotification,
};
use objc2_foundation::{NSNotification, NSNotificationCenter};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ffi::c_void,
    ptr::{NonNull, null_mut},
    rc::Rc,
};

type Ref = *mut c_void;
#[repr(C)]
#[derive(Default)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}
#[repr(C)]
struct EventTypeSpec {
    class: u32,
    kind: u32,
}
const SIGNATURE: u32 = u32::from_be_bytes(*b"AnTh");
const KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const PRESS: u32 = 5;
const RELEASE: u32 = 6;
const NOT_HANDLED: i32 = -9874;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> Ref;
    fn RegisterEventHotKey(
        code: u32,
        mods: u32,
        key: EventHotKeyID,
        target: Ref,
        options: u32,
        out: *mut Ref,
    ) -> i32;
    fn UnregisterEventHotKey(key: Ref) -> i32;
    fn InstallEventHandler(
        target: Ref,
        handler: extern "C" fn(Ref, Ref, Ref) -> i32,
        count: usize,
        types: *const EventTypeSpec,
        context: Ref,
        out: *mut Ref,
    ) -> i32;
    fn RemoveEventHandler(handler: Ref) -> i32;
    fn GetEventKind(event: Ref) -> u32;
    fn GetEventTime(event: Ref) -> f64;
    fn GetCurrentEventTime() -> f64;
    fn GetEventParameter(
        event: Ref,
        name: u32,
        kind: u32,
        actual: *mut u32,
        length: usize,
        size: *mut usize,
        out: Ref,
    ) -> i32;
}
thread_local! {
    static KEYS:RefCell<BTreeMap<u32,NonNull<c_void>>>=const{RefCell::new(BTreeMap::new())};
    static HANDLER:Cell<Option<NonNull<c_void>>>=const{Cell::new(None)};
    static RECORDER:RefCell<Option<Recorder>>=const{RefCell::new(None)};
}

fn profile() -> Option<Rc<Profile>> {
    DesktopWorkspace::application()?.preferences.get().cloned()
}
fn lease(token: u32, key: Shortcut, take: bool) -> bool {
    if !take {
        if let Some(old) = KEYS.with_borrow_mut(|keys| keys.remove(&token)) {
            // SAFETY: ownership was removed from the map exactly once.
            unsafe {
                UnregisterEventHotKey(old.as_ptr());
            }
        }
        return true;
    }
    if KEYS.with_borrow(|keys| keys.contains_key(&token)) {
        return false;
    }
    let mut handle = null_mut();
    // SAFETY: Carbon copies the value ID. Only the main thread can install
    // or remove keys; kEventHotKeyExclusive is 1.
    let status = unsafe {
        RegisterEventHotKey(
            key.code,
            key.modifiers,
            EventHotKeyID {
                signature: SIGNATURE,
                id: token,
            },
            GetApplicationEventTarget(),
            1,
            &mut handle,
        )
    };
    if status != 0 {
        return false;
    }
    let Some(handle) = NonNull::new(handle) else {
        return false;
    };
    KEYS.with_borrow_mut(|keys| keys.insert(token, handle));
    true
}

extern "C" fn event(_: Ref, event: Ref, _: Ref) -> i32 {
    if HANDLER.get().is_none() {
        return NOT_HANDLED;
    };
    let Some(profile) = profile() else {
        return NOT_HANDLED;
    };
    let mut key = EventHotKeyID::default();
    let mut flags = 0u32;
    // SAFETY: the handler receives a borrowed Carbon EventRef. The two
    // parameter buffers have exactly the requested type and size.
    let (pressed, flags) = unsafe {
        if event.is_null()
            || GetEventParameter(
                event,
                u32::from_be_bytes(*b"----"),
                u32::from_be_bytes(*b"hkid"),
                null_mut(),
                size_of::<EventHotKeyID>(),
                null_mut(),
                (&raw mut key).cast(),
            ) != 0
            || key.signature != SIGNATURE
        {
            return NOT_HANDLED;
        }
        let present = GetEventParameter(
            event,
            u32::from_be_bytes(*b"kmod"),
            u32::from_be_bytes(*b"magn"),
            null_mut(),
            size_of::<u32>(),
            null_mut(),
            (&raw mut flags).cast(),
        ) == 0;
        (GetEventKind(event) == PRESS, present.then_some(flags))
    };
    let action = profile.registered_key(key.id, pressed, flags);
    if !profile.listening() {
        RECORDER.take();
    }
    if let Some((id, key)) = action {
        // Carbon timestamps use the same monotonic clock, even if a
        // system modal loop delayed delivery of the registered event.
        // SAFETY: event was validated above and lives until this handler returns.
        let seconds = unsafe { GetCurrentEventTime() - GetEventTime(event) };
        let delay = std::time::Duration::try_from_secs_f64(seconds.max(0.))
            .unwrap_or(std::time::Duration::MAX);
        dispatch(&id, Some(key), delay);
    }
    0
}

pub(super) fn start() {
    if MainThreadMarker::new().is_none() || HANDLER.get().is_some() {
        return;
    }
    let Some(profile) = profile() else {
        return;
    };
    let events = [PRESS, RELEASE].map(|kind| EventTypeSpec {
        class: KEYBOARD,
        kind,
    });
    let mut handler = null_mut();
    // SAFETY: Carbon copies the event specifiers and uses a static callback.
    let mut status = unsafe {
        InstallEventHandler(
            GetApplicationEventTarget(),
            event,
            events.len(),
            events.as_ptr(),
            null_mut(),
            &mut handler,
        )
    };
    if status == 0 {
        if let Some(handler) = NonNull::new(handler) {
            HANDLER.set(Some(handler));
        } else {
            status = NOT_HANDLED;
        }
    }
    profile.on_shortcuts_changed(Some(|| {
        super::send(super::Request::ShortcutsChanged);
    }));
    profile.start_hotkeys(crate::english(), lease, status);
}

pub(super) fn stop() {
    RECORDER.take();
    if let Some(handler) = HANDLER.take() {
        // SAFETY: this handle was returned by InstallEventHandler above.
        unsafe {
            RemoveEventHandler(handler.as_ptr());
        }
    }
    // Drain any registration left by an interrupted Carbon callback.
    for handle in KEYS.take().into_values() {
        unsafe {
            UnregisterEventHotKey(handle.as_ptr());
        }
    }
}

struct Recorder {
    keys: Retained<AnyObject>,
    lost: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}
impl Drop for Recorder {
    fn drop(&mut self) {
        // SAFETY: both registrations were installed on main and are unique.
        unsafe {
            NSEvent::removeMonitor(&self.keys);
            NSNotificationCenter::defaultCenter().removeObserver((*self.lost).as_ref());
        }
    }
}

fn cancel() {
    RECORDER.take();
    if let Some(profile) = profile() {
        profile.cancel_shortcut();
    }
}

pub(super) fn modifiers(flags: NSEventModifierFlags) -> u32 {
    let mut modifiers = 0;
    for (flag, bit) in [
        (NSEventModifierFlags::Command, 8),
        (NSEventModifierFlags::Shift, 9),
        (NSEventModifierFlags::Option, 11),
        (NSEventModifierFlags::Control, 12),
    ] {
        if flags.contains(flag) {
            modifiers |= 1 << bit;
        }
    }
    modifiers
}
fn recorded(e: &NSEvent) -> Shortcut {
    Shortcut {
        code: e.keyCode().into(),
        modifiers: modifiers(e.modifierFlags()),
    }
}
pub(super) fn semantic(code: u32) -> i32 {
    use andthen_core::input::*;
    match code {
        53 => ESCAPE,
        36 | 76 => ENTER,
        126 => UP,
        125 => DOWN,
        123 => LEFT,
        124 => RIGHT,
        3 => FIND,
        9 => PASTE,
        0 => ALL,
        115 | 119 | 116 | 121 => EXTEND,
        _ => 0,
    }
}
pub(super) fn marked(window: &objc2_app_kit::NSWindow) -> bool {
    use objc2::{msg_send, sel};
    window.firstResponder().is_some_and(|responder| {
        // SAFETY: NSTextInputClient.hasMarkedText takes no arguments,
        // and not every NSResponder implements that protocol.
        unsafe {
            let responds: bool = msg_send![&*responder, respondsToSelector:sel!(hasMarkedText)];
            responds && msg_send![&*responder, hasMarkedText]
        }
    })
}

/// A local monitor scoped to the current GPUI input panel. AppKit delivers
/// it before GPUI or menu key equivalents and exposes the real repeat flag.
pub(crate) struct PaletteKeys(Retained<AnyObject>);
impl Drop for PaletteKeys {
    fn drop(&mut self) {
        // SAFETY: the monitor is removed once on the AppKit thread.
        unsafe { NSEvent::removeMonitor(&self.0) };
    }
}
impl PaletteKeys {
    pub(crate) fn listen(
        number: i64,
        mode: i32,
        key: impl Fn(andthen_core::input::Event, Shortcut) -> bool + 'static,
    ) -> Option<Self> {
        use andthen_core::input::*;
        let local = RcBlock::new(move |event: NonNull<NSEvent>| {
            // SAFETY: AppKit lends this event only for this invocation.
            let e = unsafe { event.as_ref() };
            if e.windowNumber() != number as isize {
                return event.as_ptr();
            }
            let Some(mtm) = MainThreadMarker::new() else {
                return event.as_ptr();
            };
            let Some(window) = objc2_app_kit::NSApplication::sharedApplication(mtm)
                .keyWindow()
                .filter(|w| w.windowNumber() == e.windowNumber())
            else {
                return event.as_ptr();
            };
            let marked = marked(&window);
            let binding = recorded(e);
            let raw = Event {
                mode,
                key: semantic(binding.code),
                marked,
                repeating: e.isARepeat(),
                command_only: binding.modifiers == 1 << 8,
                modified: binding.modifiers != 0,
                ..Default::default()
            };
            if key(raw, binding) {
                null_mut()
            } else {
                event.as_ptr()
            }
        });
        // SAFETY: the callback never keeps a borrowed event.
        unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &local)
        }
        .map(Self)
    }
}

pub(crate) fn listen_shortcut(id: &str, w: &Window) {
    cancel();
    let Some(window) = native(w).filter(|w| w.isKeyWindow()) else {
        return;
    };
    let Some(profile) = profile() else {
        return;
    };
    let number = window.windowNumber();
    let mask = NSEventMask::KeyDown
        | NSEventMask::LeftMouseDown
        | NSEventMask::RightMouseDown
        | NSEventMask::OtherMouseDown;
    let local = RcBlock::new(move |event: NonNull<NSEvent>| {
        // SAFETY: AppKit lends the NSEvent for this synchronous callback.
        let e = unsafe { event.as_ref() };
        if e.windowNumber() != number || e.r#type() != NSEventType::KeyDown {
            cancel();
            return event.as_ptr();
        }
        if e.isARepeat() {
            return null_mut();
        }
        RECORDER.take();
        if self::profile().is_some_and(|p| p.record_shortcut(recorded(e))) {
            null_mut()
        } else {
            event.as_ptr()
        }
    });
    // SAFETY: the block either returns the event unchanged or consumes it.
    let Some(keys) =
        (unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &local) })
    else {
        return;
    };
    let stop = RcBlock::new(|_: NonNull<NSNotification>| cancel());
    // SAFETY: NSWindow emits this notification on main. No pointer is retained
    // by the closure and the observer is scoped to the settings window.
    let lost = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSWindowDidResignKeyNotification),
            Some(window.as_ref()),
            None,
            &stop,
        )
    };
    if profile.listen_shortcut(id) {
        RECORDER.replace(Some(Recorder { keys, lost }));
    } else {
        drop(Recorder { keys, lost });
    }
}

pub(super) fn resume(action: andthen_application::permissions::Retry) {
    activate(action.id(), None);
}

pub(crate) fn activate(key: &str, binding: Option<Shortcut>) {
    dispatch(key, binding, std::time::Duration::ZERO);
}
fn dispatch(key: &str, binding: Option<Shortcut>, delay: std::time::Duration) {
    if let Some(app) = DesktopWorkspace::application() {
        let port = Activation {
            received: std::time::Instant::now(),
            delay,
            key,
            origin: RefCell::default(),
            capture_source: RefCell::default(),
        };
        if let Err(error) = app.activate(&port, key, binding, crate::english())
            && let Some(message) = crate::feedback::failure(error)
        {
            super::send(super::Request::Feedback(message));
        }
    }
}

struct Activation<'a> {
    received: std::time::Instant,
    delay: std::time::Duration,
    key: &'a str,
    origin: RefCell<Option<(String, String)>>,
    capture_source: RefCell<Option<Retained<objc2_app_kit::NSRunningApplication>>>,
}

impl andthen_application::workspace::ActivationPort for Activation<'_> {
    fn prepare(&self, step: andthen_application::workspace::Prepare) -> bool {
        use andthen_application::workspace::Prepare;
        match step {
            Prepare::CloseThumbnail => {
                crate::capture::dismiss_thumbnail();
                true
            }
            Prepare::Capturing => andthen_application::capture::scene::capturing(),
            Prepare::ReadOrigin => {
                self.capture_source
                    .replace(objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication());
                true
            }
            _ => false,
        }
    }
    fn execute(&self, action: andthen_core::input::shortcuts::workspace::Command) -> bool {
        use super::{Request, permissions, send};
        use andthen_core::input::shortcuts::workspace::Command::*;
        match action {
            CheckScreen => permissions::preflight(),
            CheckControl => {
                let Some(app) =
                    objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication()
                else {
                    return true;
                };
                if app.processIdentifier() as u32 == std::process::id() {
                    return true;
                }
                let id = app.bundleIdentifier().map(|s| s.to_string());
                let allowed = permissions::allowed(id.as_deref());
                if !allowed {
                    self.origin.replace(id.map(|id| {
                        let name = app
                            .localizedName()
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| id.clone());
                        (id, name)
                    }));
                }
                allowed
            }
            ScreenGuide => {
                permissions::screen(Some(self.key));
                true
            }
            ControlGuide if self.key == "专用复制" => send(Request::Permission(
                permissions::Action::SpecialCopy(self.origin.take()),
            )),
            ControlGuide => send(Request::Permission(permissions::Action::Open(
                Some(andthen_application::permissions::Kind::Control),
                self.origin.take(),
                None,
            ))),
            CaptureBusy => send(Request::Feedback(
                if crate::english() {
                    "Finish or cancel the current capture first."
                } else {
                    "请先完成或取消当前截图。"
                }
                .into(),
            )),
            RecordToggle | RecordSnapshot => {
                use andthen_application::recording::panel::Intent;
                super::recording::shortcut(if action == RecordToggle {
                    Intent::Toggle
                } else {
                    Intent::Snapshot
                });
                true
            }
            Record => super::recording::start(),
            RecordRegion => {
                self.capture_source.take();
                super::recording::inherit(None);
                true
            }
            Capture | Previous => {
                if !andthen_application::workspace::timely(
                    self.delay.saturating_add(self.received.elapsed()),
                ) {
                    return send(Request::Feedback(
                        crate::library::label(
                            "无法及时截取当前屏幕，请重试。",
                            "Could not capture the screen in time. Try again.",
                        )
                        .into(),
                    ));
                }
                super::freeze::start(
                    action == Previous,
                    self.capture_source.take(),
                    self.received
                        + andthen_application::workspace::CAPTURE_BUDGET.saturating_sub(self.delay),
                )
            }
            _ => false,
        }
    }
}
