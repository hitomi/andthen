use super::bitmap;
use crate::platform::WindowTarget;
use block2::RcBlock;
use core_foundation::{
    array::{CFArray, CFArrayRef},
    base::{CFType, TCFType},
    dictionary::{CFDictionary, CFDictionaryRef},
    number::CFNumber,
    string::{CFString, CFStringRef},
};
use gpui::{Bounds, DisplayId, Pixels, point, px, size};
use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
use objc2_core_graphics::{CGDisplayBounds, CGImage};
use objc2_foundation::{NSArray, NSRect};

fn frame_bounds(rect: NSRect) -> Bounds<Pixels> {
    Bounds::new(
        point(px(rect.origin.x as f32), px(rect.origin.y as f32)),
        size(px(rect.size.width as f32), px(rect.size.height as f32)),
    )
}

pub fn desktop(id: DisplayId) -> Bounds<Pixels> {
    frame_bounds(CGDisplayBounds(u64::from(id) as u32))
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCopyWindowInfo(options: u32, relative: u32) -> CFArrayRef;
    fn CGRectMakeWithDictionaryRepresentation(dict: CFDictionaryRef, rect: *mut NSRect) -> bool;
    static kCGWindowNumber: CFStringRef;
    static kCGWindowOwnerPID: CFStringRef;
    static kCGWindowAlpha: CFStringRef;
    static kCGWindowLayer: CFStringRef;
    static kCGWindowBounds: CFStringRef;
}

pub fn targets() -> Vec<WindowTarget> {
    const ON_SCREEN: u32 = 1;
    const EXCLUDE_DESKTOP: u32 = 1 << 4;
    // SAFETY: CoreGraphics returns a retained array of window dictionaries
    // in front-to-back order. No entries or pointers escape this read.
    let raw = unsafe { CGWindowListCopyWindowInfo(ON_SCREEN | EXCLUDE_DESKTOP, 0) };
    if raw.is_null() {
        return Vec::new();
    }
    type Row = CFDictionary<CFString, CFType>;
    let list = unsafe { CFArray::<Row>::wrap_under_create_rule(raw) };
    let keys = unsafe {
        [
            kCGWindowNumber,
            kCGWindowOwnerPID,
            kCGWindowAlpha,
            kCGWindowLayer,
            kCGWindowBounds,
        ]
        .map(|key| CFString::wrap_under_get_rule(key))
    };
    let [id, pid, alpha, layer, bounds] = &keys;
    list.iter()
        .filter_map(|row| {
            let number = |key: &CFString| row.find(key)?.downcast::<CFNumber>();
            let id = u32::try_from(number(id)?.to_i64()?).ok()?;
            let pid = number(pid)?.to_i32()?;
            if number(layer)?.to_i32()? != 0
                || number(alpha)
                    .and_then(|n| n.to_f64())
                    .is_some_and(|a| a <= 0.)
            {
                return None;
            }
            let dict = row.find(bounds)?.downcast::<CFDictionary>()?;
            let mut rect = NSRect::default();
            // SAFETY: CGRect is NSRect on macOS and the dictionary is retained.
            if !unsafe {
                CGRectMakeWithDictionaryRepresentation(dict.as_concrete_TypeRef(), &mut rect)
            } || rect.size.width < 12.
                || rect.size.height < 12.
            {
                return None;
            }
            Some(WindowTarget {
                id: id as usize,
                pid: pid as u32,
                bounds: frame_bounds(rect),
            })
        })
        .collect()
}

pub async fn capture_window(target: WindowTarget) -> Option<image::RgbaImage> {
    let (tx, rx) = async_channel::bounded(1);
    {
        let result = tx.clone();
        // ScreenCaptureKit lends the output and SDR image only during completion.
        let done = RcBlock::new(move |output: *const AnyObject, _: *const AnyObject| {
            let image = unsafe { output.as_ref() }.and_then(|output| unsafe {
                let cg: *const CGImage = msg_send![output, sdrImage];
                let mut rgba = bitmap(cg.as_ref()?)?;
                for pixel in rgba.pixels_mut() {
                    pixel.0.swap(0, 2);
                    let alpha = u16::from(pixel[3]);
                    if alpha > 0 && alpha < 255 {
                        for c in &mut pixel.0[..3] {
                            *c = ((u16::from(*c) * 255 + alpha / 2) / alpha).min(255) as u8;
                        }
                    }
                }
                Some(rgba)
            });
            let _ = result.try_send(image);
        });
        let ready = RcBlock::new(
            move |content: *const AnyObject, _: *const AnyObject| unsafe {
                let source = content.as_ref().and_then(|content| {
                    let windows: Retained<NSArray<AnyObject>> = msg_send![content, windows];
                    windows.iter().find(|w| {
                        let id: u32 = msg_send![&**w, windowID];
                        if id as usize != target.id {
                            return false;
                        }
                        let owner: *const AnyObject = msg_send![&**w, owningApplication];
                        owner.as_ref().is_some_and(|app| {
                            let pid: i32 = msg_send![app, processID];
                            pid as u32 == target.pid
                        })
                    })
                });
                let Some(source) = source else {
                    let _ = tx.try_send(None);
                    return;
                };
                let alloc: objc2::rc::Allocated<AnyObject> =
                    msg_send![class!(SCContentFilter), alloc];
                let filter: Retained<AnyObject> =
                    msg_send![alloc,initWithDesktopIndependentWindow:&*source];
                let config: Retained<AnyObject> = msg_send![class!(SCScreenshotConfiguration), new];
                let _: () = msg_send![&*config,setShowsCursor:false];
                let _: () = msg_send![&*config,setIgnoreShadows:false];
                let _: () = msg_send![&*config,setIncludeChildWindows:false];
                let _: () = msg_send![class!(SCScreenshotManager), captureScreenshotWithFilter:&*filter,configuration:&*config,completionHandler:&*done];
            },
        );
        unsafe {
            let _: () = msg_send![class!(SCShareableContent),getShareableContentExcludingDesktopWindows:false,onScreenWindowsOnly:true,completionHandler:&*ready];
        }
    }
    rx.recv().await.ok()?
}
