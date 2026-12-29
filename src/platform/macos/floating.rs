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
        set_passive(window, true);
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

pub fn configure_viewfinder<T: 'static>(window: &Window, toolbar: bool, cx: &mut gpui::Context<T>) {
    if let Some(panel) = native_window(window) {
        // Stay below the next screenshot session, including its frozen overlays.
        panel.setLevel(NSScreenSaverWindowLevel - if toolbar { 1 } else { 2 });
        panel.setHasShadow(toolbar);
        super::capture::exclude_window(&panel, cx);
    }
}

pub fn pointer() -> gpui::Point<Pixels> {
    let p = objc2_app_kit::NSEvent::mouseLocation();
    let top = CGDisplayBounds(CGMainDisplayID()).size.height;
    gpui::point(gpui::px(p.x as f32), gpui::px((top - p.y) as f32))
}

pub fn set_passive(window: &Window, passive: bool) {
    window.set_input_region(if passive { Some(&[]) } else { None });
}

// GPUI updates cursor rects on the key window. These panels deliberately never take focus.
pub fn frame_cursor(style: gpui::CursorStyle) {
    use gpui::CursorStyle::*;
    use objc2_app_kit::{
        NSCursor, NSCursorFrameResizeDirections as Directions,
        NSCursorFrameResizePosition as Position,
    };
    let resize = |position| {
        if objc2::available!(macos = 15.0) {
            NSCursor::frameResizeCursorFromPosition_inDirections(position, Directions::All)
        } else {
            NSCursor::crosshairCursor()
        }
    };
    let cursor = match style {
        OpenHand => NSCursor::openHandCursor(),
        ClosedHand => NSCursor::closedHandCursor(),
        ResizeLeftRight => resize(Position::Left),
        ResizeUpDown => resize(Position::Top),
        ResizeUpLeftDownRight => resize(Position::TopLeft),
        ResizeUpRightDownLeft => resize(Position::TopRight),
        _ => NSCursor::arrowCursor(),
    };
    cursor.set();
}

// GPUI reports only the size of a Mac display. AppKit also reports changes
// to its desktop origin, including a rearrangement without a resize.
pub fn observe_displays(cx: &mut App, changed: impl Fn(&mut App) + 'static) -> gpui::Subscription {
    use objc2_app_kit::NSApplicationDidChangeScreenParametersNotification;
    use objc2_foundation::NSNotificationCenter;

    let (tx, rx) = async_channel::bounded(1);
    let block = block2::RcBlock::new(move |_| {
        let _ = tx.try_send(());
    });
    let center = NSNotificationCenter::defaultCenter();
    let observer = unsafe {
        center.addObserverForName_object_queue_usingBlock(
            Some(NSApplicationDidChangeScreenParametersNotification),
            None,
            None,
            &block,
        )
    };
    let task = cx.spawn(async move |cx| {
        while rx.recv().await.is_ok() {
            cx.update(&changed);
        }
    });
    gpui::Subscription::new(move || {
        unsafe { center.removeObserver((*observer).as_ref()) };
        drop(task);
    })
}
