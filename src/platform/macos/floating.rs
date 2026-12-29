use super::native_window;
use gpui::{App, Bounds, Pixels, Task, Window};
use objc2_app_kit::{NSScreenSaverWindowLevel, NSWindowAnimationBehavior, NSWindowStyleMask};
use objc2_core_graphics::{CGDisplayBounds, CGMainDisplayID};
use objc2_foundation::{NSPoint, NSRect, NSSize};

pub fn configure(window: &Window, passive: bool) {
    let Some(panel) = native_window(window) else {
        return;
    };
    panel.setStyleMask(NSWindowStyleMask::NonactivatingPanel);
    panel.setLevel(NSScreenSaverWindowLevel + if passive { 2 } else { 1 });
    // GPUI creates WindowKind::PopUp as an NSPanel.
    unsafe {
        let _: () = objc2::msg_send![&*panel, setBecomesKeyOnlyIfNeeded: true];
    }
    panel.setHasShadow(!passive);
    panel.setHidesOnDeactivate(false);
    panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
    panel.setAcceptsMouseMovedEvents(!passive);
    if passive {
        window.set_input_region(Some(&[]));
    }
}

pub fn place(window: &Window, bounds: Option<Bounds<Pixels>>, cx: &App) -> Option<Task<()>> {
    let panel = native_window(window)?;
    // Native resizing can call back into GPUI synchronously.
    Some(cx.foreground_executor().spawn(async move {
        let Some(bounds) = bounds else {
            panel.orderOut(None);
            return;
        };
        let top = CGDisplayBounds(CGMainDisplayID()).size.height;
        let origin = NSPoint::new(bounds.left().to_f64(), top - bounds.bottom().to_f64());
        let size = NSSize::new(bounds.size.width.to_f64(), bounds.size.height.to_f64());
        if panel.frame().size == size {
            panel.setFrameOrigin(origin);
        } else {
            panel.setFrame_display(NSRect::new(origin, size), true);
        }
        if !panel.isVisible() {
            panel.orderFrontRegardless();
        }
    }))
}
