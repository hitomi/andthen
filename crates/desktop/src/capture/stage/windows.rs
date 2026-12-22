//! The live target list is sampled only while Space is held. Frozen capture
//! and the actual SCK acquisition use separate immutable snapshots.
use andthen_core::Rect;
use core_foundation::{
    array::{CFArray, CFArrayRef},
    base::{CFType, TCFType},
    dictionary::{CFDictionary, CFDictionaryRef},
    number::CFNumber,
    string::{CFString, CFStringRef},
};
use objc2::MainThreadMarker;
use objc2_app_kit::NSScreen;
use objc2_foundation::NSRect;

pub(super) fn displays() -> Vec<(Rect, Rect)> {
    let Some(main) = MainThreadMarker::new() else {
        return Vec::new();
    };
    let rect = |r: NSRect| Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height);
    NSScreen::screens(main)
        .iter()
        .map(|s| (rect(s.frame()), rect(s.visibleFrame())))
        .collect()
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCopyWindowInfo(options: u32, relative: u32) -> CFArrayRef;
    fn CGRectMakeWithDictionaryRepresentation(dict: CFDictionaryRef, rect: *mut NSRect) -> bool;
    static kCGWindowNumber: CFStringRef;
    static kCGWindowOwnerPID: CFStringRef;
    static kCGWindowOwnerName: CFStringRef;
    static kCGWindowAlpha: CFStringRef;
    static kCGWindowLayer: CFStringRef;
    static kCGWindowBounds: CFStringRef;
}

pub(crate) fn current(top: f64) -> Vec<(u32, i32, Rect, String, bool)> {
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
            kCGWindowOwnerName,
            kCGWindowAlpha,
            kCGWindowLayer,
            kCGWindowBounds,
        ]
        .map(|key| CFString::wrap_under_get_rule(key))
    };
    let [id, pid, name, alpha, layer, bounds] = &keys;
    let pins = crate::pin::managed::window_ids(false);
    let controls = crate::pin::managed::window_ids(true);
    list.iter()
        .filter_map(|row| {
            let number = |key: &CFString| row.find(key)?.downcast::<CFNumber>();
            let id = u32::try_from(number(id)?.to_i64()?).ok()?;
            let pid = number(pid)?.to_i32()?;
            let own = pid as u32 == std::process::id();
            let pin = own && pins.contains(&id);
            if (own && controls.contains(&id))
                || (!pin && number(layer)?.to_i32()? != 0)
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
            let frame = Rect::new(
                rect.origin.x,
                top - rect.origin.y - rect.size.height,
                rect.size.width,
                rect.size.height,
            );
            let owner = row
                .find(name)
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| s.to_string())
                .unwrap_or_default();
            Some((id, pid, frame, owner, pin))
        })
        .collect()
}
