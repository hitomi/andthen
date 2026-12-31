mod target;
use super::{bitmap, native_view, native_window, screen};
use anyhow::{Context, Result, anyhow};
use block2::RcBlock;
use gpui::{Bounds, DisplayId, FutureExt, Pixels, Window};
use objc2::{
    class, msg_send,
    rc::{Allocated, Retained},
    runtime::AnyObject,
};
use objc2_app_kit::{
    NSRunningApplication, NSScreenSaverWindowLevel, NSWindow, NSWindowAnimationBehavior,
    NSWindowStyleMask, NSWorkspace,
};
use objc2_core_graphics::CGImage;
use objc2_foundation::{MainThreadMarker, NSArray, NSError, NSPoint, NSRect, NSSize};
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

    let Some(panel) = native_window(window) else {
        return;
    };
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

pub fn density(id: DisplayId) -> f32 {
    screen(id).map_or(1., |screen| screen.backingScaleFactor() as f32)
}

// Each stream only needs the latest set, even if several panels open at once.
struct Exclusions {
    ids: Vec<u32>,
    streams: Vec<async_channel::Sender<Vec<u32>>>,
}

static EXCLUDED: parking_lot::Mutex<Exclusions> = parking_lot::Mutex::new(Exclusions {
    ids: Vec::new(),
    streams: Vec::new(),
});

pub(crate) fn recording_exclusions() -> async_channel::Receiver<Vec<u32>> {
    let (tx, rx) = async_channel::bounded(1);
    let mut excluded = EXCLUDED.lock();
    excluded.streams.retain(|tx| !tx.is_closed());
    let _ = tx.try_send(excluded.ids.clone());
    excluded.streams.push(tx);
    rx
}

fn update_exclusions(change: impl FnOnce(&mut Vec<u32>)) {
    let Exclusions { ids, streams } = &mut *EXCLUDED.lock();
    change(ids);
    streams.retain(|tx| tx.force_send(ids.clone()).is_ok());
}

pub(super) fn exclude_window<T: 'static>(window: &NSWindow, cx: &mut gpui::Context<T>) {
    if let Ok(id) = u32::try_from(window.windowNumber()) {
        update_exclusions(|ids| ids.push(id));
        cx.on_release(move |_, _| update_exclusions(|ids| ids.retain(|&n| n != id)))
            .detach();
    }
}

// Use a single SCShareableContent snapshot for every display and its exclusions.
pub(crate) async fn display_filters(
    ids: &[u64],
    excluded: &[u32],
    on_screen_only: bool,
) -> Result<Vec<Retained<AnyObject>>> {
    let (tx, rx) = async_channel::bounded(1);
    let ready = RcBlock::new(
        move |content: *mut AnyObject, error: *const NSError| unsafe {
            let result = match error.as_ref() {
                Some(error) => Err(anyhow!("{}", error.localizedDescription())),
                None => Retained::retain(content).context("Missing screen capture sources"),
            };
            let _ = tx.try_send(result);
        },
    );
    unsafe {
        let _: () = msg_send![class!(SCShareableContent),
            getShareableContentExcludingDesktopWindows: false,
            onScreenWindowsOnly: on_screen_only,
            completionHandler: &*ready
        ];
    }
    let content = rx.recv().await??;
    unsafe {
        let displays: Retained<NSArray<AnyObject>> = msg_send![&*content, displays];
        let windows: Retained<NSArray<AnyObject>> = msg_send![&*content, windows];
        let hidden = windows
            .iter()
            .filter(|w| {
                let id: u32 = msg_send![&**w, windowID];
                excluded.contains(&id)
            })
            .collect::<Vec<_>>();
        let hidden = NSArray::from_retained_slice(&hidden);
        ids.iter()
            .map(|&id| {
                let display = displays
                    .iter()
                    .find(|d| {
                        let value: u32 = msg_send![&**d, displayID];
                        u64::from(value) == id
                    })
                    .context("Capture display not found")?;
                let alloc: Allocated<AnyObject> = msg_send![class!(SCContentFilter), alloc];
                let filter: Retained<AnyObject> =
                    msg_send![alloc, initWithDisplay: &*display, excludingWindows: &*hidden];
                Ok(filter)
            })
            .collect()
    }
}

pub async fn freeze(
    regions: &[(DisplayId, Bounds<Pixels>)],
    excluded: &[u32],
    cx: &gpui::AsyncApp,
) -> Option<Vec<image::RgbaImage>> {
    // A missing ScreenCaptureKit callback must not keep the capture session alive.
    capture_displays(regions, excluded)
        .with_timeout(std::time::Duration::from_secs(5), cx.background_executor())
        .await
        .ok()
        .flatten()
}

async fn capture_displays(
    regions: &[(DisplayId, Bounds<Pixels>)],
    excluded: &[u32],
) -> Option<Vec<image::RgbaImage>> {
    // Read NSScreen on the main thread. Each receiver keeps its display's
    // position in the result even when captures finish out of order.
    let ids = regions
        .iter()
        .map(|&(id, _)| u64::from(id))
        .collect::<Vec<_>>();
    let mut hidden = EXCLUDED.lock().ids.clone();
    hidden.extend_from_slice(excluded);
    let filters = display_filters(&ids, &hidden, true).await.ok()?;
    let mut receivers = Vec::new();
    for (&(id, region), filter) in regions.iter().zip(filters) {
        let scale = screen(id)?.backingScaleFactor();
        let bounds = desktop(id);
        // ScreenCaptureKit crops in display-local points and outputs physical pixels.
        let size = NSSize::new(region.size.width.into(), region.size.height.into());
        let source = (region != bounds).then(|| {
            let origin = region.origin - bounds.origin;
            NSRect::new(NSPoint::new(origin.x.into(), origin.y.into()), size)
        });
        let width = (size.width * scale).round() as usize;
        let height = (size.height * scale).round() as usize;
        let (result, rx) = async_channel::bounded(1);
        receivers.push(rx);
        unsafe {
            let config: Retained<AnyObject> = msg_send![class!(SCStreamConfiguration), new];
            if let Some(source) = source {
                let _: () = msg_send![&*config, setSourceRect: source];
            }
            let _: () = msg_send![&*config, setWidth: width];
            let _: () = msg_send![&*config, setHeight: height];
            let _: () = msg_send![&*config, setCaptureResolution: 1isize];
            let _: () = msg_send![&*config, setShowsCursor: false];
            let _: () = msg_send![&*config, setIgnoreShadowsDisplay: false];
            let _: () = msg_send![&*config, setIgnoreShadowsSingleWindow: false];
            let done = RcBlock::new(move |image: *const CGImage, error: *const AnyObject| {
                if result.is_closed() {
                    return;
                }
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
    }
    let mut frames = Vec::new();
    for rx in receivers {
        frames.push(rx.recv().await.ok()??);
    }
    Some(frames)
}

pub fn overlay(window: &Window) -> Option<u32> {
    native_window(window)?.windowNumber().try_into().ok()
}

pub fn place(window: &Window, id: DisplayId) {
    let (Some(panel), Some(screen)) = (native_window(window), screen(id)) else {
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
    // Changing the style mask can resign both key status and the GPUI view.
    focus(window);
}

pub fn focus(window: &Window) {
    if let Some(view) = native_view(window)
        && let Some(panel) = view.window()
    {
        if !panel.isKeyWindow() {
            window.activate_window();
        }
        panel.makeFirstResponder(Some(view));
    }
}
