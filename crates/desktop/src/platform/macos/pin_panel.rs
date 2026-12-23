//! GPUI owns each window. AppKit only translates global desktop points and
//! applies non-activating panel style, visibility and mouse hit testing.
use super::popup::native;
use andthen_application::pins::registry::managed::Monitor;
use andthen_core::{Point, Rect};
use core_foundation::{
    base::TCFType,
    string::CFString,
    uuid::{CFUUID, CFUUIDCreateString, CFUUIDRef},
};
use objc2::{MainThreadMarker, msg_send, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{
    NSEvent, NSFloatingWindowLevel, NSMainMenuWindowLevel, NSPanel, NSScreen, NSWindow,
    NSWindowCollectionBehavior as Behavior, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, ns_string};
use std::ptr::null;

pub(crate) fn output(
    parent: gpui::AnyWindowHandle,
    bytes: Vec<u8>,
    copy: Option<andthen_application::input::output::CopyIntent>,
) -> bool {
    super::send(super::Request::PinOutput(parent, bytes, copy))
}

fn rect(r: NSRect) -> Rect {
    Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
}
fn display_id(screen: &NSScreen) -> String {
    unsafe extern "C" {
        fn CGDisplayCreateUUIDFromDisplayID(id: u32) -> CFUUIDRef;
    }
    // SAFETY: AppKit's NSScreenNumber is an NSNumber containing CGDirectDisplayID.
    // Use the hardware UUID rather than the current connection index.
    unsafe {
        let description: Retained<AnyObject> = msg_send![screen, deviceDescription];
        let Some(number): Option<Retained<AnyObject>> =
            msg_send![&description,objectForKey:ns_string!("NSScreenNumber")]
        else {
            return screen.localizedName().to_string();
        };
        let id: u32 = msg_send![&number, unsignedIntValue];
        let uuid = CGDisplayCreateUUIDFromDisplayID(id);
        if uuid.is_null() {
            return id.to_string();
        }
        let uuid = CFUUID::wrap_under_create_rule(uuid);
        let name = CFUUIDCreateString(null(), uuid.as_concrete_TypeRef());
        if name.is_null() {
            return id.to_string();
        }
        CFString::wrap_under_create_rule(name).to_string()
    }
}
/// The host only supplies work areas and backing factors. GPUI chooses
/// the preferred screen and places the editor.
pub(crate) fn drawing_displays() -> Vec<(Rect, Rect, f64)> {
    let Some(main) = MainThreadMarker::new() else {
        return Vec::new();
    };
    NSScreen::screens(main)
        .iter()
        .map(|s| {
            (
                rect(s.frame()),
                rect(s.visibleFrame()),
                s.backingScaleFactor(),
            )
        })
        .collect()
}

pub(crate) fn screens() -> Vec<Monitor> {
    let Some(main) = MainThreadMarker::new() else {
        return Vec::new();
    };
    NSScreen::screens(main)
        .iter()
        .map(|s| {
            let r = rect(s.visibleFrame());
            Monitor::new(
                display_id(&s),
                Rect::new(r.x + 6., r.y + 6., r.width - 12., r.height - 12.),
                rect(s.frame()),
            )
        })
        .collect()
}
pub(crate) fn mouse() -> Point {
    let point = NSEvent::mouseLocation();
    Point::new(point.x, point.y)
}
pub(crate) fn pressed() -> bool {
    NSEvent::pressedMouseButtons() & 1 != 0
}
pub(crate) fn modifiers() -> u8 {
    use objc2_app_kit::NSEventModifierFlags as Flag;
    let current = NSEvent::modifierFlags_class();
    [Flag::Command, Flag::Shift, Flag::Option, Flag::Control]
        .into_iter()
        .enumerate()
        .fold(0, |bits, (i, flag)| {
            bits | (u8::from(current.contains(flag)) << i)
        })
}
#[derive(Clone)]
pub(crate) struct Panel(Retained<NSWindow>);
impl Panel {
    pub(crate) fn for_tooltip(window: &gpui::Window) -> Option<Self> {
        native(window).map(Self)
    }
    pub(crate) fn editor(window: &gpui::Window) -> Option<Self> {
        let native = native(window)?;
        native.setTitle(&objc2_foundation::NSString::from_str(
            crate::library::label("编辑标注", "Edit capture"),
        ));
        native.setAcceptsMouseMovedEvents(true);
        Some(Self(native))
    }
    pub(crate) fn bring_forward(&self) {
        self.0.makeKeyAndOrderFront(None);
    }
    pub(crate) fn borrowed(&self) -> *mut std::ffi::c_void {
        Retained::as_ptr(&self.0).cast_mut().cast()
    }
    pub(crate) fn attach(w: &gpui::Window, layer: isize) -> Option<Self> {
        let panel = native(w)?;
        panel.setHidesOnDeactivate(false);
        panel.setCanHide(false);
        panel.setLevel(NSFloatingWindowLevel + layer);
        panel.setHasShadow(true);
        panel.setOpaque(false);
        panel.setCollectionBehavior(
            Behavior::CanJoinAllSpaces | Behavior::FullScreenAuxiliary | Behavior::IgnoresCycle,
        );
        if let Some(p) = panel.downcast_ref::<NSPanel>() {
            p.setBecomesKeyOnlyIfNeeded(true);
        }
        Some(Self(panel))
    }
    pub(crate) fn level(&self) -> isize {
        self.0.level()
    }
    pub(crate) fn set_level(&self, level: isize) {
        if self.level() != level {
            self.0.setLevel(level);
        }
    }
    pub(crate) fn align_image_level(&self, frame: Rect) {
        // Even a borderless floating panel is pushed down on orderFront if
        // its frame overlaps the menu bar. Restore the usual level on move.
        let Some(main) = MainThreadMarker::new() else {
            return;
        };
        let overlaps_menu = NSScreen::screens(main).iter().any(|screen| {
            rect(screen.frame())
                .intersection(frame)
                .is_some_and(|part| part.top() > rect(screen.visibleFrame()).top())
        });
        self.set_level(if overlaps_menu {
            NSMainMenuWindowLevel
        } else {
            NSFloatingWindowLevel
        });
    }
    pub(crate) fn borderless(&self) {
        // GPUI 0.3 keeps Titled even with a hidden title bar. AppKit then
        // constrains the frame below the menu bar, shifting screen content.
        self.0.setStyleMask(NSWindowStyleMask::NonactivatingPanel);
    }
    pub(crate) fn capture(&self, key: bool, screen: bool) {
        if screen {
            self.borderless();
        }
        self.input_panel(key);
        // These transparent canvases have no native chrome. In particular,
        // AppKit must not outline the loupe's transparent bounding box.
        self.0.setHasShadow(false);
        self.0
            .setAnimationBehavior(objc2_app_kit::NSWindowAnimationBehavior::None);
        if screen {
            self.0.setAcceptsMouseMovedEvents(true);
            self.0.setCollectionBehavior(
                Behavior::CanJoinAllSpaces
                    | Behavior::FullScreenAuxiliary
                    | Behavior::Stationary
                    | Behavior::IgnoresCycle,
            );
        }
    }
    #[cfg(feature = "editor-probe")]
    pub(crate) fn has_shadow(&self) -> bool {
        self.0.hasShadow()
    }
    #[cfg(feature = "editor-probe")]
    pub(crate) fn is_main(&self) -> bool {
        self.0.isMainWindow()
    }
    #[cfg(feature = "editor-probe")]
    pub(crate) fn is_key(&self) -> bool {
        self.0.isKeyWindow()
    }
    pub(crate) fn precise(&self, r: Rect) {
        let frame = NSRect::new(NSPoint::new(r.x, r.y), NSSize::new(r.width, r.height));
        if self.0.frame() != frame {
            self.0.setFrame_display(frame, true);
        }
    }
    pub(crate) fn screen_rect(&self, r: Rect) -> Rect {
        rect(self.0.convertRectToScreen(NSRect::new(
            NSPoint::new(r.x, r.y),
            NSSize::new(r.width, r.height),
        )))
    }
    pub(crate) fn mount(&self, child: &Self) {
        // The child is a freshly opened GPUI panel with no prior parent.
        unsafe {
            self.0
                .addChildWindow_ordered(&child.0, objc2_app_kit::NSWindowOrderingMode::Above)
        };
    }
    pub(crate) fn detach(&self, child: &Self) {
        let focus = child.0.isKeyWindow();
        if child.0.parentWindow().is_some() {
            self.0.removeChildWindow(&child.0);
        }
        if focus && self.0.isVisible() {
            self.0.makeKeyWindow();
        }
    }
    pub(crate) fn input_panel(&self, key: bool) {
        self.0.setMovable(false);
        if let Some(native) = self.0.downcast_ref::<NSPanel>() {
            native.setBecomesKeyOnlyIfNeeded(!key);
        }
    }
    pub(crate) fn screen_id(&self) -> Option<u32> {
        (self.0.isVisible() && self.0.isOnActiveSpace())
            .then(|| u32::try_from(self.0.windowNumber()).ok())
            .flatten()
            .filter(|v| *v > 0)
    }
    pub(crate) fn area(&self) -> Option<Rect> {
        let a = rect(self.0.screen()?.visibleFrame());
        Some(Rect::new(a.x + 6., a.y + 6., a.width - 12., a.height - 12.))
    }
    // Both the screen work area and GPUI layout use AppKit points.
    // The Retina backing scale is only needed for rasterization.
    pub(crate) fn dpi_ratio(&self) -> f64 {
        1.
    }
    pub(crate) fn scale(&self) -> f64 {
        self.0.backingScaleFactor()
    }
    pub(crate) fn frame(&self) -> Rect {
        rect(self.0.frame())
    }
    pub(crate) fn place(&self, frame: Rect) {
        let target = NSRect::new(
            NSPoint::new(frame.x.round(), frame.y.round()),
            NSSize::new(frame.width.round(), frame.height.round()),
        );
        if self.0.frame() != target {
            self.0.setFrame_display(target, true)
        }
    }
    pub(crate) fn show(&self, visible: bool, opacity: f64, transparent: bool, editing: bool) {
        if self.0.ignoresMouseEvents() != transparent {
            self.0.setIgnoresMouseEvents(transparent)
        }
        if self.0.alphaValue() != opacity {
            self.0.setAlphaValue(opacity)
        }
        if visible {
            // GPUI's popup class can become main even for a nonactivating
            // NSPanel. The display needs keys, but the document should stay main.
            let document = (editing
                && !self.0.isKeyWindow()
                && self.0.collectionBehavior().contains(Behavior::Stationary))
            .then(|| {
                objc2_app_kit::NSApplication::sharedApplication(MainThreadMarker::new()?)
                    .mainWindow()
            })
            .flatten()
            .filter(|w| w.isVisible() && w.downcast_ref::<NSPanel>().is_none());
            if !self.0.isVisible() {
                self.0.orderFrontRegardless()
            }
            if editing && !self.0.isKeyWindow() {
                self.0.makeKeyWindow()
            }
            if let Some(document) = document
                && self.0.isMainWindow()
                && document.isVisible()
            {
                document.makeMainWindow();
            }
        } else if self.0.isVisible() {
            self.0.orderOut(None)
        }
    }
}

pub(crate) fn view(w: &gpui::Window) -> *mut std::ffi::c_void {
    super::view(w)
}
