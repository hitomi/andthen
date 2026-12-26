use super::{native_window, screen};
use gpui::{App, Bounds, Pixels, PlatformDisplay, Window};
use objc2_app_kit::{NSFloatingWindowLevel, NSWindowAnimationBehavior, NSWindowStyleMask};
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize};

pub fn configure(window: &Window, shadow: bool) {
    let Some(panel) = native_window(window) else {
        return;
    };
    panel.setStyleMask(NSWindowStyleMask::NonactivatingPanel);
    panel.setLevel(NSFloatingWindowLevel);
    panel.setHidesOnDeactivate(false);
    panel.setHasShadow(shadow);
    panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
}

pub fn set_shadow(window: &Window, enabled: bool) {
    if let Some(panel) = native_window(window) {
        panel.setHasShadow(enabled);
    }
}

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

pub fn set_visible(window: &Window, visible: bool) {
    if let Some(panel) = native_window(window) {
        if visible {
            panel.orderFrontRegardless();
        } else {
            panel.orderOut(None);
        }
    }
}

pub fn set_bounds(
    window: &Window,
    display: &dyn PlatformDisplay,
    bounds: Bounds<Pixels>,
    cx: &App,
) {
    let Some(panel) = native_window(window) else {
        return;
    };
    let Some(screen) = screen(display.id()) else {
        return;
    };
    // GPUI uses the current screen's top left, AppKit the desktop's bottom left.
    let screen = screen.frame();
    let frame = NSRect::new(
        NSPoint::new(
            screen.origin.x + bounds.left().to_f64(),
            screen.origin.y + screen.size.height - bounds.bottom().to_f64(),
        ),
        NSSize::new(bounds.size.width.to_f64(), bounds.size.height.to_f64()),
    );
    // Native resizing can synchronously call back into GPUI.
    cx.foreground_executor()
        .spawn(async move {
            panel.setFrame_display(frame, true);
        })
        .detach();
}
