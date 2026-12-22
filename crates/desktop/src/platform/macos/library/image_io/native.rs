//! Narrow synchronous SDK bindings for ImageIO and the final GPUI pixel pass.
use core_foundation::{
    base::CFTypeRef,
    data::{CFDataRef, CFMutableDataRef},
    dictionary::CFDictionaryRef,
    string::CFStringRef,
};
use objc2_foundation::NSRect;
use std::ffi::c_void;

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Buffer {
    pub data: *mut c_void,
    pub height: usize,
    pub width: usize,
    pub stride: usize,
}
#[link(name = "Accelerate", kind = "framework")]
unsafe extern "C" {
    pub fn vImageUnpremultiplyData_RGBA8888(
        src: *const Buffer,
        dst: *mut Buffer,
        flags: u32,
    ) -> isize;
}
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    pub static kCGColorSpaceSRGB: CFStringRef;
    pub fn CGColorSpaceCreateWithName(name: CFStringRef) -> CFTypeRef;
    pub fn CGImageGetWidth(image: CFTypeRef) -> usize;
    pub fn CGImageGetHeight(image: CFTypeRef) -> usize;
    pub fn CGImageGetAlphaInfo(image: CFTypeRef) -> u32;
    pub fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits: usize,
        stride: usize,
        space: CFTypeRef,
        info: u32,
    ) -> CFTypeRef;
    pub fn CGContextDrawImage(context: CFTypeRef, rect: NSRect, image: CFTypeRef);
}
#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    pub static kCGImagePropertyPixelWidth: CFStringRef;
    pub static kCGImagePropertyPixelHeight: CFStringRef;
    pub static kCGImagePropertyOrientation: CFStringRef;
    pub static kCGImageSourceShouldCache: CFStringRef;
    pub static kCGImageSourceShouldCacheImmediately: CFStringRef;
    pub static kCGImageSourceCreateThumbnailFromImageAlways: CFStringRef;
    pub static kCGImageSourceCreateThumbnailWithTransform: CFStringRef;
    pub static kCGImageSourceThumbnailMaxPixelSize: CFStringRef;
    pub static kCGImageDestinationLossyCompressionQuality: CFStringRef;
    pub fn CGImageSourceCreateWithData(data: CFDataRef, options: CFDictionaryRef) -> CFTypeRef;
    pub fn CGImageSourceGetType(source: CFTypeRef) -> CFStringRef;
    pub fn CGImageSourceGetCount(source: CFTypeRef) -> usize;
    pub fn CGImageSourceGetStatus(source: CFTypeRef) -> i32;
    pub fn CGImageSourceGetStatusAtIndex(source: CFTypeRef, index: usize) -> i32;
    pub fn CGImageSourceCopyPropertiesAtIndex(
        source: CFTypeRef,
        index: usize,
        options: CFDictionaryRef,
    ) -> CFDictionaryRef;
    pub fn CGImageSourceCreateImageAtIndex(
        source: CFTypeRef,
        index: usize,
        options: CFDictionaryRef,
    ) -> CFTypeRef;
    pub fn CGImageSourceCreateThumbnailAtIndex(
        source: CFTypeRef,
        index: usize,
        options: CFDictionaryRef,
    ) -> CFTypeRef;
    pub fn CGImageDestinationCreateWithData(
        data: CFMutableDataRef,
        kind: CFStringRef,
        count: usize,
        options: CFTypeRef,
    ) -> CFTypeRef;
    pub fn CGImageDestinationAddImage(target: CFTypeRef, frame: CFTypeRef, properties: CFTypeRef);
    pub fn CGImageDestinationFinalize(target: CFTypeRef) -> u8;
}
