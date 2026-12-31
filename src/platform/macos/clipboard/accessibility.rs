use super::IsSecureEventInputEnabled;
use crate::platform::PasteAttempt;
use core_foundation::{
    base::{CFRange, CFType, CFTypeID, CFTypeRef, TCFType},
    boolean::CFBoolean,
    dictionary::{CFDictionary, CFDictionaryRef},
    string::{CFString, CFStringRef},
};
use gpui::{Bounds, Pixels, point, px, size};
use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{NSApplication, NSRunningApplication, NSWorkspace};
use objc2_core_graphics::{
    CGEvent, CGEventFlags as Flags, CGEventSource, CGEventSourceStateID as State,
    CGPreflightPostEventAccess, CGRequestPostEventAccess,
};
use objc2_foundation::{MainThreadMarker, NSRect, NSString, ns_string};
use std::{
    ffi::{CStr, c_char, c_void},
    ptr,
};

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> u8;
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementGetTypeID() -> CFTypeID;
    fn AXUIElementSetMessagingTimeout(element: CFTypeRef, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: CFTypeRef,
        key: &NSString,
        out: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementCopyParameterizedAttributeValue(
        element: CFTypeRef,
        key: &NSString,
        parameter: CFTypeRef,
        out: *mut CFTypeRef,
    ) -> i32;
    fn AXValueGetTypeID() -> CFTypeID;
    fn AXValueCreate(kind: u32, bytes: *const c_void) -> CFTypeRef;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, bytes: *mut c_void) -> u8;
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSAccessibilityContainsProtectedContentAttribute: &'static NSString;
}

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

fn constant(name: &CStr) -> Option<CFString> {
    // Resolve the new CFStringRef via Darwin RTLD_DEFAULT to support older systems.
    unsafe {
        let symbol = dlsym((-2isize) as *mut c_void, name.as_ptr());
        let raw = *symbol.cast::<CFStringRef>().as_ref()?;
        (!raw.is_null()).then(|| CFString::wrap_under_get_rule(raw))
    }
}

fn trusted(app: &NSRunningApplication, prompt: bool) -> Option<bool> {
    let mut options = Vec::new();
    if objc2::available!(macos = 27.3) {
        // Never broaden a per-application request to every application.
        let bundle = app.bundleIdentifier()?.to_string();
        if bundle.is_empty() || bundle.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return None;
        }
        let bundle = CFString::new(&bundle);
        if bundle == constant(c"kAXTrustedCheckTargetAllApplications")? {
            return None;
        }
        options.push((
            constant(c"kAXTrustedCheckOptionTargetBundleIdentifier")?,
            bundle.as_CFType(),
        ));
    }
    if prompt {
        options.push((
            constant(c"kAXTrustedCheckOptionPrompt")?,
            CFBoolean::true_value().as_CFType(),
        ));
    }
    let options = CFDictionary::from_CFType_pairs(&options);
    Some(unsafe { AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef()) != 0 })
}

fn owned(raw: CFTypeRef) -> Option<CFType> {
    // Only used with retained AX Create/Copy results.
    (!raw.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(raw) })
}

struct Element(CFType);

impl Element {
    fn open(value: CFType) -> Option<Self> {
        // Apply the timeout only to our app and focus handles, never globally.
        unsafe {
            (value.type_of() == AXUIElementGetTypeID()
                && AXUIElementSetMessagingTimeout(value.as_CFTypeRef(), 0.020) == 0)
                .then_some(Self(value))
        }
    }

    fn query(&self, key: &NSString, parameter: Option<&CFType>) -> Result<Option<CFType>, ()> {
        let element = self.0.as_CFTypeRef();
        let mut out = ptr::null();
        // NSString is toll-free bridged to CFString. All arguments live through the call.
        let status = unsafe {
            match parameter {
                Some(arg) => AXUIElementCopyParameterizedAttributeValue(
                    element,
                    key,
                    arg.as_CFTypeRef(),
                    &mut out,
                ),
                None => AXUIElementCopyAttributeValue(element, key, &mut out),
            }
        };
        match status {
            0 => owned(out).map(Some).ok_or(()),
            -25205 | -25212 => Ok(None), // Unsupported or absent optional attribute.
            _ => Err(()),
        }
    }

    fn unprotected(&self) -> Option<()> {
        if let Some(role) = self.query(ns_string!("AXSubrole"), None).ok()?
            && role.downcast::<CFString>()? == CFString::new("AXSecureTextField")
        {
            return None;
        }
        let protected = unsafe { NSAccessibilityContainsProtectedContentAttribute };
        if let Some(flag) = self.query(protected, None).ok()?
            && flag.downcast::<CFBoolean>()? != CFBoolean::false_value()
        {
            return None;
        }

        Some(())
    }

    fn selection(&self) -> Option<CFRange> {
        let selection = self.query(ns_string!("AXSelectedTextRange"), None).ok()??;
        let mut range = CFRange::init(0, 0);
        unsafe {
            if selection.type_of() != AXValueGetTypeID()
                || AXValueGetValue(selection.as_CFTypeRef(), RANGE, (&raw mut range).cast()) == 0
                || range.location < 0
                || range.length < 0
                || range.location.checked_add(range.length)? == isize::MAX
            {
                return None;
            }
        }
        Some(range)
    }

    fn insertion_bounds(&self, range: CFRange) -> Option<Bounds<Pixels>> {
        let caret = CFRange::init(range.location + range.length, 0);
        let anchor = owned(unsafe { AXValueCreate(RANGE, (&raw const caret).cast()) })?;
        let bounds = self
            .query(ns_string!("AXBoundsForRange"), Some(&anchor))
            .ok()??;
        let mut rect = NSRect::ZERO;
        unsafe {
            if bounds.type_of() != AXValueGetTypeID()
                || AXValueGetValue(bounds.as_CFTypeRef(), RECT, (&raw mut rect).cast()) == 0
            {
                return None;
            }
        }
        let (x, y) = (rect.origin.x as f32, rect.origin.y as f32);
        let (w, h) = (rect.size.width as f32, rect.size.height as f32);
        (w >= 0. && h > 0. && [x, y, x + w, y + h].into_iter().all(f32::is_finite))
            .then(|| Bounds::new(point(px(x), px(y)), size(px(w), px(h))))
    }
}

const RANGE: u32 = 4; // kAXValueTypeCFRange
const RECT: u32 = 3; // kAXValueTypeCGRect

// A nonactivating panel can own the keyboard while another app is frontmost.
fn external_keyboard_focus() -> bool {
    MainThreadMarker::new()
        .is_some_and(|mtm| NSApplication::sharedApplication(mtm).keyWindow().is_none())
}

pub(crate) struct Destination {
    app: Retained<NSRunningApplication>,
}

pub(crate) fn destination() -> Option<Destination> {
    if !external_keyboard_focus() {
        return None;
    }
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    (app.processIdentifier() > 0 && app != NSRunningApplication::currentApplication())
        .then_some(Destination { app })
}

// Optional popup placement only. A missing AX element or range never affects delivery.
pub(crate) fn caret() -> Option<Bounds<Pixels>> {
    autoreleasepool(|_| {
        let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
        if trusted(&app, false) != Some(true) {
            return None;
        }
        let root = Element::open(owned(unsafe {
            AXUIElementCreateApplication(app.processIdentifier())
        })?)?;
        let field = Element::open(root.query(ns_string!("AXFocusedUIElement"), None).ok()??)?;
        field.unprotected()?;
        field.insertion_bounds(field.selection()?)
    })
}

impl Destination {
    fn current(&self) -> bool {
        !self.app.isTerminated()
            && NSWorkspace::sharedWorkspace()
                .frontmostApplication()
                .as_ref()
                == Some(&self.app)
    }

    pub(crate) fn needs_access(&self) -> bool {
        // We post to a PID. A grant for just that app can be narrower than global access.
        !CGPreflightPostEventAccess()
            && !(objc2::available!(macos = 27.3) && trusted(&self.app, false) == Some(true))
    }

    pub(crate) fn request_access(&self) -> bool {
        if !external_keyboard_focus() || !self.current() {
            return false;
        }
        if objc2::available!(macos = 27.3) {
            return trusted(&self.app, true) == Some(true);
        }
        CGRequestPostEventAccess()
    }

    pub(crate) fn restore(&self, picker: &gpui::Window) -> bool {
        // Ordering out our nonactivating panel returns the keyboard to the app.
        if !self.current() {
            return false;
        }
        crate::platform::pin::set_visible(picker, false);
        true
    }

    pub(crate) fn paste(&self) -> PasteAttempt {
        if !self.current() {
            return PasteAttempt::Unavailable;
        }
        if !external_keyboard_focus() {
            return PasteAttempt::Wait;
        }
        if self.needs_access() {
            return PasteAttempt::Permission;
        }
        if !self.post(PASTE_KEY) {
            return PasteAttempt::Unavailable;
        }
        PasteAttempt::Sent
    }

    pub(crate) fn copy(&self) -> bool {
        (unsafe { IsSecureEventInputEnabled() } == 0) && self.post(COPY_KEY)
    }

    fn post(&self, code: u16) -> bool {
        // Both shortcuts use Command alone, independent of physical modifiers.
        let Some(keyboard) = CGEventSource::new(State::Private) else {
            return false;
        };
        let key = |pressed| {
            let event = CGEvent::new_keyboard_event(Some(&keyboard), code, pressed)?;
            CGEvent::set_flags(Some(&event), Flags::MaskCommand);
            Some(event)
        };
        let (Some(down), Some(up)) = (key(true), key(false)) else {
            return false;
        };
        let pid = self.app.processIdentifier();
        CGEvent::post_to_pid(pid, Some(&down));
        CGEvent::post_to_pid(pid, Some(&up));
        true
    }
}

const COPY_KEY: u16 = 8; // kVK_ANSI_C
const PASTE_KEY: u16 = 9; // kVK_ANSI_V
