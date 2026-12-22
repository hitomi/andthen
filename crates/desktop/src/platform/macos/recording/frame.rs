//! Transfer the immutable SCK image once, without encoding or copying a
//! full-resolution PNG on the main thread. ImageIO keeps its native color
//! space and alpha. A failed or expired capture releases its image normally.
use andthen_application::recording::snapshot::Still;
use core_foundation::{
    base::{CFType, CFTypeRef, TCFType},
    data::{CFData, CFDataCreateMutable, CFMutableDataRef},
    string::{CFString, CFStringRef},
};
use std::{
    ffi::c_void,
    ptr::{self, NonNull},
};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGImageRetain(image: *const c_void) -> *mut c_void;
    fn CGImageRelease(image: *const c_void);
    fn CGImageGetWidth(image: *const c_void) -> usize;
    fn CGImageGetHeight(image: *const c_void) -> usize;
}
#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageDestinationCreateWithData(
        data: CFMutableDataRef,
        format: CFStringRef,
        count: usize,
        options: CFTypeRef,
    ) -> CFTypeRef;
    fn CGImageDestinationAddImage(sink: CFTypeRef, image: *const c_void, properties: CFTypeRef);
    fn CGImageDestinationFinalize(sink: CFTypeRef) -> u8;
}

pub(in crate::platform::macos) struct Frame(NonNull<c_void>);
// SAFETY: the platform supplies immutable SCK or cropped CGImages. We own
// this retain and hand it to a single worker, never sharing a mutable buffer.
unsafe impl Send for Frame {}
impl Drop for Frame {
    fn drop(&mut self) {
        unsafe { CGImageRelease(self.0.as_ptr()) }
    }
}
impl Frame {
    pub(in crate::platform::macos) fn borrowed(&self) -> *mut c_void {
        self.0.as_ptr()
    }
    pub(in crate::platform::macos) unsafe fn retain(image: *const c_void) -> Option<Self> {
        NonNull::new(unsafe { CGImageRetain(image) }).map(Self)
    }
    pub(in crate::platform::macos) fn png<T: for<'a> From<&'a [u8]>>(&self) -> Option<T> {
        let format = CFString::new("public.png");
        // SAFETY: a private mutable data object outlives the ImageIO destination.
        // Both Create results are consumed exactly once under the CF create rule.
        unsafe {
            let raw = CFDataCreateMutable(ptr::null(), 0);
            if raw.is_null() {
                return None;
            }
            let data = CFData::wrap_under_create_rule(raw);
            let sink =
                CGImageDestinationCreateWithData(raw, format.as_concrete_TypeRef(), 1, ptr::null());
            if sink.is_null() {
                return None;
            }
            let owner = CFType::wrap_under_create_rule(sink);
            CGImageDestinationAddImage(sink, self.0.as_ptr(), ptr::null());
            let ok = CGImageDestinationFinalize(sink) != 0;
            drop(owner);
            (ok && !data.is_empty()).then(|| T::from(data.bytes()))
        }
    }
    pub(in crate::platform::macos) fn pixels<T: for<'a> From<&'a [u8]>>(
        self,
    ) -> Option<(u32, u32, T)> {
        // SAFETY: this image was retained before the native callback returned.
        let width = unsafe { CGImageGetWidth(self.0.as_ptr()) }
            .try_into()
            .ok()?;
        let height = unsafe { CGImageGetHeight(self.0.as_ptr()) }
            .try_into()
            .ok()?;
        Some((width, height, self.png()?))
    }
    pub(super) fn encode(self) -> Option<Still> {
        let (width, height, png) = self.pixels::<Vec<u8>>()?;
        let thumbnail = crate::platform::window_thumbnail(&png)
            .map(|(_, thumbnail)| thumbnail)
            .unwrap_or_default();
        Some(Still {
            png,
            thumbnail,
            width,
            height,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGColorSpaceCreateDeviceRGB() -> CFTypeRef;
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits: usize,
            stride: usize,
            space: CFTypeRef,
            info: u32,
        ) -> CFTypeRef;
        fn CGBitmapContextCreateImage(context: CFTypeRef) -> *const c_void;
    }

    #[test]
    fn retained_image_encodes_odd_pixel_dimensions_after_callback_ends() {
        // Synthetic frame only. Dropping both the context and the caller's
        // image reference before transfer exercises the actual ownership path.
        let frame = unsafe {
            let rgb = CGColorSpaceCreateDeviceRGB();
            assert!(!rgb.is_null());
            let _space = CFType::wrap_under_create_rule(rgb);
            let context = CGBitmapContextCreate(ptr::null_mut(), 3, 5, 8, 12, rgb, 1);
            assert!(!context.is_null());
            let _bitmap = CFType::wrap_under_create_rule(context);
            let image = CGBitmapContextCreateImage(context);
            assert!(!image.is_null());
            let frame = Frame::retain(image).unwrap();
            CGImageRelease(image);
            frame
        };
        let (width, height, bytes) =
            std::thread::spawn(move || frame.pixels::<std::sync::Arc<[u8]>>().unwrap())
                .join()
                .unwrap();
        assert_eq!((width, height), (3, 5));
        let decoded = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (3, 5));
    }
}
