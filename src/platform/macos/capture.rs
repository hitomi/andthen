mod target;
use block2::RcBlock;
use gpui::{DisplayId, Window};
use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{
    NSRunningApplication, NSScreen, NSScreenSaverWindowLevel, NSView, NSWindow,
    NSWindowAnimationBehavior, NSWindowStyleMask, NSWorkspace,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGDisplayBounds, CGImage,
};
use objc2_foundation::{MainThreadMarker, NSArray, NSRect, ns_string};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
pub use target::{capture_window, desktop, targets};

#[link(name = "ScreenCaptureKit", kind = "framework")]
unsafe extern "C" {}

// Nonactivating panels can receive keys while another app still owns the cursor.
pub fn activate_capture(cx: &gpui::App) -> Option<Retained<NSRunningApplication>> {
    if NSRunningApplication::currentApplication().isActive() {
        return None;
    }
    let previous = NSWorkspace::sharedWorkspace().frontmostApplication();
    cx.activate(true);
    previous
}

pub fn restore_focus(previous: Retained<NSRunningApplication>) {
    if NSRunningApplication::currentApplication().isActive() {
        previous.activateWithOptions(objc2_app_kit::NSApplicationActivationOptions::empty());
    }
}

pub fn live_cursor(window: &Window, live: bool, camera: bool) {
    use objc2::AnyThread;
    use objc2_app_kit::{NSCursor, NSImage};
    use objc2_foundation::{NSData, NSPoint, NSSize};

    let Some(panel) = native(window) else { return };
    // GPUI installs a standard cursor rect over the entire view.
    if !live {
        if !panel.areCursorRectsEnabled() {
            panel.enableCursorRects();
            NSCursor::crosshairCursor().set();
        }
        return;
    }
    if panel.areCursorRectsEnabled() {
        panel.disableCursorRects();
    }
    if camera {
        thread_local! {
            static CAMERA: Retained<NSCursor> = {
                let bytes = NSData::with_bytes(include_bytes!("../../../assets/icons/camera.svg"));
                let image = NSImage::initWithData(NSImage::alloc(), &bytes).expect("camera SVG");
                image.setSize(NSSize::new(24., 24.));
                NSCursor::initWithImage_hotSpot(NSCursor::alloc(), &image, NSPoint::new(12., 12.5))
            };
        }
        CAMERA.with(|cursor| cursor.set());
    } else {
        NSCursor::crosshairCursor().set();
    }
}

pub fn current_key() -> Option<u16> {
    use objc2_app_kit::{NSApplication, NSEventType};
    let event = NSApplication::sharedApplication(MainThreadMarker::new()?).currentEvent()?;
    (event.r#type() == NSEventType::KeyDown).then(|| event.keyCode())
}

pub fn key_pressed(key: u16) -> bool {
    use objc2_core_graphics::{CGEventSource, CGEventSourceStateID};
    CGEventSource::key_state(CGEventSourceStateID::CombinedSessionState, key)
}

pub fn request_access(cx: &gpui::App) -> bool {
    use objc2_core_graphics::{CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess};

    if CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess() {
        return true;
    }
    cx.open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture");
    false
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

pub async fn freeze(
    displays: &[(DisplayId, Option<u32>)],
    _cx: &gpui::AsyncApp,
) -> Option<Vec<image::RgbaImage>> {
    // Read NSScreen on the main thread. Each receiver keeps its display's
    // position in the result even when captures finish out of order.
    let mut requests = Vec::new();
    let mut receivers = Vec::new();
    for &(id, overlay) in displays {
        let scale = screen(id)?.backingScaleFactor();
        let rect = CGDisplayBounds(u64::from(id) as u32);
        let width = (rect.size.width * scale).round() as usize;
        let height = (rect.size.height * scale).round() as usize;
        let (tx, rx) = async_channel::bounded(1);
        requests.push((id, overlay, width, height, tx));
        receivers.push(rx);
    }

    // ScreenCaptureKit lends one shareable-content snapshot to the whole batch.
    let ready = RcBlock::new(
        move |content: *const AnyObject, _: *const AnyObject| unsafe {
            let Some(content) = content.as_ref() else {
                for (_, _, _, _, tx) in &requests {
                    let _ = tx.try_send(None);
                }
                return;
            };
            let sources: Retained<NSArray<AnyObject>> = msg_send![content, displays];
            let windows: Retained<NSArray<AnyObject>> = msg_send![content, windows];
            for (id, overlay, width, height, tx) in &requests {
                let Some(display) = sources.iter().find(|d| {
                    let value: u32 = msg_send![&**d, displayID];
                    u64::from(value) == u64::from(*id)
                }) else {
                    let _ = tx.try_send(None);
                    continue;
                };
                let excluded = if let Some(number) = overlay {
                    let Some(hidden) = windows.iter().find(|w| {
                        let value: u32 = msg_send![&**w, windowID];
                        value == *number
                    }) else {
                        let _ = tx.try_send(None);
                        continue;
                    };
                    NSArray::from_retained_slice(&[hidden])
                } else {
                    NSArray::new()
                };
                let alloc: objc2::rc::Allocated<AnyObject> =
                    msg_send![class!(SCContentFilter), alloc];
                let filter: Retained<AnyObject> =
                    msg_send![alloc, initWithDisplay: &*display, excludingWindows: &*excluded];
                let config: Retained<AnyObject> = msg_send![class!(SCStreamConfiguration), new];
                let _: () = msg_send![&*config, setWidth: *width];
                let _: () = msg_send![&*config, setHeight: *height];
                let _: () = msg_send![&*config, setCaptureResolution: 1isize];
                let _: () = msg_send![&*config, setShowsCursor: false];
                let _: () = msg_send![&*config, setIgnoreShadowsDisplay: false];
                let _: () = msg_send![&*config, setIgnoreShadowsSingleWindow: false];
                let result = tx.clone();
                let done = RcBlock::new(move |image: *const CGImage, error: *const AnyObject| {
                    let frame = if error.is_null() {
                        image.as_ref().and_then(bitmap)
                    } else {
                        None
                    };
                    let _ = result.try_send(frame);
                });
                let _: () = msg_send![class!(SCScreenshotManager),
                    captureImageWithFilter: &*filter,
                    configuration: &*config,
                    completionHandler: &*done
                ];
            }
        },
    );
    unsafe {
        let _: () = msg_send![class!(SCShareableContent),
            getShareableContentExcludingDesktopWindows: false,
            onScreenWindowsOnly: true,
            completionHandler: &*ready
        ];
    }
    let mut frames = Vec::new();
    for rx in receivers {
        frames.push(rx.recv().await.ok()??);
    }
    Some(frames)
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

fn native(window: &Window) -> Option<Retained<NSWindow>> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    // GPUI owns the NSView for the lifetime of the borrowed window handle.
    unsafe { handle.ns_view.cast::<NSView>().as_ref() }.window()
}

pub fn overlay(window: &Window) -> Option<u32> {
    native(window)?.windowNumber().try_into().ok()
}

pub fn place(window: &Window, id: DisplayId) {
    let (Some(panel), Some(screen)) = (native(window), screen(id)) else {
        return;
    };
    // GPUI 0.3 keeps Titled even without a titlebar. AppKit constrains titled
    // windows below the menu bar regardless of their level.
    panel.setStyleMask(NSWindowStyleMask::NonactivatingPanel);
    panel.setLevel(NSScreenSaverWindowLevel);
    panel.setHasShadow(false);
    panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
    panel.setAcceptsMouseMovedEvents(true);
    panel.setFrame_display(screen.frame(), true);
}
