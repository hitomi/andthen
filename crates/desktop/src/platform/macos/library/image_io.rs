//! A synchronous ImageIO decode. The source borrows its bytes for the
//! lifetime of the operation. No CGImage or provider crosses that boundary.
mod native;
use andthen_application::pages::{delivery::media::Image, preview::Pixels};
use core_foundation::{
    base::{CFType, CFTypeRef, TCFType, kCFAllocatorNull},
    boolean::CFBoolean,
    data::{CFData, CFDataCreateMutable, CFDataCreateWithBytesNoCopy},
    dictionary::CFDictionary,
    number::CFNumber,
    string::{CFString, CFStringRef},
};
use native::*;
use objc2::rc::autoreleasepool;
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use objc2_uniform_type_identifiers::UTType;
use std::ptr::null;

struct Source<'a> {
    raw: CFType,
    bytes: &'a [u8],
}
type Options = CFDictionary<CFString, CFType>;
fn owned(raw: CFTypeRef) -> Option<CFType> {
    // SAFETY: every call site supplies a Core Foundation Create result.
    (!raw.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(raw) })
}
fn key(value: CFStringRef) -> CFString {
    // SAFETY: ImageIO constants have process lifetime and are nonnull.
    unsafe { CFString::wrap_under_get_rule(value) }
}
fn flag(name: CFStringRef, value: bool) -> (CFString, CFType) {
    (key(name), CFBoolean::from(value).as_CFType())
}
impl<'a> Source<'a> {
    fn new(bytes: &'a [u8]) -> Option<Self> {
        if bytes.is_empty() {
            return None;
        }
        // SAFETY: kCFAllocatorNull means CFData cannot free the borrowed
        // bytes. ImageIO retains the data until its source is released.
        unsafe {
            let raw = CFDataCreateWithBytesNoCopy(
                null(),
                bytes.as_ptr(),
                bytes.len().try_into().ok()?,
                kCFAllocatorNull,
            );
            if raw.is_null() {
                return None;
            }
            let data = CFData::wrap_under_create_rule(raw);
            let options = Options::from_CFType_pairs(&[flag(kCGImageSourceShouldCache, false)]);
            let source = owned(CGImageSourceCreateWithData(
                data.as_concrete_TypeRef(),
                options.as_concrete_TypeRef(),
            ))?;
            Some(Self { raw: source, bytes })
        }
    }

    fn dimensions(&self) -> Option<(u32, u32, u32)> {
        // SAFETY: metadata is borrowed only while its dictionary is live.
        unsafe {
            let raw = CGImageSourceCopyPropertiesAtIndex(self.raw.as_CFTypeRef(), 0, null());
            if raw.is_null() {
                return None;
            }
            let info = Options::wrap_under_create_rule(raw);
            let read =
                |name| u32::try_from(info.find(key(name))?.downcast::<CFNumber>()?.to_i64()?).ok();
            let w = read(kCGImagePropertyPixelWidth)?;
            let h = read(kCGImagePropertyPixelHeight)?;
            let orientation = read(kCGImagePropertyOrientation).unwrap_or(1);
            (w > 0 && h > 0).then_some(if (5..=8).contains(&orientation) {
                (h, w, orientation)
            } else {
                (w, h, orientation)
            })
        }
    }

    fn readable(&self) -> bool {
        const PNG_END: &[u8] = b"\0\0\0\0IEND\xaeB\x60\x82";
        // ImageIO can make a partial thumbnail from an incomplete original.
        // Demand a recognized complete image before allowing import or use.
        unsafe {
            let source = self.raw.as_CFTypeRef();
            let id = CGImageSourceGetType(source);
            if id.is_null()
                || CGImageSourceGetCount(source) == 0
                || CGImageSourceGetStatus(source) != 0
            {
                return false;
            }
            let id = key(id).to_string();
            if (id == "public.png" && !self.bytes.ends_with(PNG_END))
                || UTType::typeWithIdentifier(&NSString::from_str(&id)).is_none()
            {
                return false;
            }
            let options = Options::from_CFType_pairs(&[flag(kCGImageSourceShouldCache, false)]);
            owned(CGImageSourceCreateImageAtIndex(
                source,
                0,
                options.as_concrete_TypeRef(),
            ))
            .is_some()
                && CGImageSourceGetStatusAtIndex(source, 0) == 0
        }
    }

    fn scaled(&self, limit: u32) -> Option<CFType> {
        // SAFETY: orientation is applied by ImageIO before conversion to sRGB.
        unsafe {
            let options = Options::from_CFType_pairs(&[
                flag(kCGImageSourceCreateThumbnailFromImageAlways, true),
                flag(kCGImageSourceCreateThumbnailWithTransform, true),
                flag(kCGImageSourceShouldCacheImmediately, true),
                (
                    key(kCGImageSourceThumbnailMaxPixelSize),
                    CFNumber::from(i64::from(limit)).as_CFType(),
                ),
            ]);
            owned(CGImageSourceCreateThumbnailAtIndex(
                self.raw.as_CFTypeRef(),
                0,
                options.as_concrete_TypeRef(),
            ))
        }
    }
    fn full_frame(&self) -> Option<CFType> {
        let (w, h, orientation) = self.dimensions()?;
        let frame = if (2..=8).contains(&orientation) {
            self.scaled(w.max(h))?
        } else {
            unsafe {
                owned(CGImageSourceCreateImageAtIndex(
                    self.raw.as_CFTypeRef(),
                    0,
                    null(),
                ))?
            }
        };
        Some(frame)
    }
    fn export(&self) -> Option<Vec<u8>> {
        encode(&self.full_frame()?, "public.png", None)
    }
    fn thumbnail(&self) -> Option<Vec<u8>> {
        let frame = self.scaled(440)?;
        // Only check the reduced image. Transparent screenshot gaps must
        // remain transparent when the original volume is later disconnected.
        let opaque = matches!(
            unsafe { CGImageGetAlphaInfo(frame.as_CFTypeRef()) },
            0 | 5 | 6
        ) || draw(&frame, false)
            .is_some_and(|p| p.bgra.as_chunks::<4>().0.iter().all(|c| c[3] == 255));
        let png = encode(&frame, "public.png", None);
        if !opaque {
            return png;
        }
        let options = Options::from_CFType_pairs(&[(
            key(unsafe { kCGImageDestinationLossyCompressionQuality }),
            CFNumber::from(0.78).as_CFType(),
        )]);
        let jpg = encode(&frame, "public.jpeg", Some(options));
        match (png, jpg) {
            (Some(p), Some(j)) => Some(if p.len() < j.len() { p } else { j }),
            (p, j) => p.or(j),
        }
    }
    fn raster(&self, preview: bool, import: bool) -> Option<Image> {
        let (width, height, _) = self.dimensions()?;
        if import
            && (!(1..=32768).contains(&width)
                || !(1..=32768).contains(&height)
                || u64::from(width) * u64::from(height) > 96_000_000
                || !self.readable())
        {
            return None;
        }
        let thumbnail = if import {
            self.thumbnail()?
        } else if preview {
            self.thumbnail().unwrap_or_default()
        } else {
            Vec::new()
        };
        Some(Image {
            width,
            height,
            thumbnail,
        })
    }
}

fn encode(frame: &CFType, format: &str, options: Option<Options>) -> Option<Vec<u8>> {
    let format = CFString::new(format);
    // SAFETY: the mutable data outlives the encoder; the immutable result
    // is copied only after successful finalization and destination drop.
    unsafe {
        let raw = CFDataCreateMutable(null(), 0);
        if raw.is_null() {
            return None;
        }
        let data = CFData::wrap_under_create_rule(raw);
        let target = owned(CGImageDestinationCreateWithData(
            raw,
            format.as_concrete_TypeRef(),
            1,
            null(),
        ))?;
        CGImageDestinationAddImage(
            target.as_CFTypeRef(),
            frame.as_CFTypeRef(),
            options.as_ref().map_or(null(), TCFType::as_CFTypeRef),
        );
        let ok = CGImageDestinationFinalize(target.as_CFTypeRef()) != 0;
        drop(target);
        (ok && !data.is_empty()).then(|| data.bytes().to_owned())
    }
}
fn draw(frame: &CFType, straight: bool) -> Option<Pixels> {
    draw_frame(frame, straight, 3072)
}

// The ColorSync adapter borrows the original CGImage and its profile for
// this synchronous conversion. The source buffer is held until it returns.
pub(crate) fn with_image<T>(
    bytes: &[u8],
    call: impl FnOnce(*const std::ffi::c_void) -> T,
) -> Option<T> {
    autoreleasepool(|_| {
        let source = Source::new(bytes)?;
        let (width, height, _) = source.dimensions()?;
        if !andthen_core::canvas::andthen_image_size_valid(width.into(), height.into()) {
            return None;
        }
        let image = source.full_frame()?;
        Some(call(image.as_CFTypeRef()))
    })
}

pub(super) fn recognition_pixels(bytes: &[u8]) -> Option<Pixels> {
    autoreleasepool(|_| {
        let source = Source::new(bytes)?;
        let (width, height, _) = source.dimensions()?;
        if !andthen_core::canvas::andthen_image_size_valid(width.into(), height.into())
            || !source.readable()
        {
            return None;
        }
        draw_frame(&source.full_frame()?, false, 32768)
    })
}

pub(crate) fn decode_full(bytes: &[u8]) -> Option<image::RgbaImage> {
    autoreleasepool(|_| {
        let source = Source::new(bytes)?;
        let (width, height, _) = source.dimensions()?;
        if !valid_size(width as usize, height as usize, 16384) || !source.readable() {
            return None;
        }
        let mut frame = draw_frame(&source.full_frame()?, true, 16384)?;
        if (frame.width, frame.height) != (width, height) {
            return None;
        }
        for px in frame.bgra.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        image::RgbaImage::from_raw(width, height, frame.bgra)
    })
}

pub(in crate::platform::macos) fn screen_pixels(
    image: &super::super::recording::frame::Frame,
) -> Option<Pixels> {
    // SAFETY: the device retained this immutable CGImage before the SCK callback returned.
    let cf = unsafe { CFType::wrap_under_get_rule(image.borrowed()) };
    draw_frame(&cf, true, 16384)
}

fn valid_size(w: usize, h: usize, limit: usize) -> bool {
    (1..=limit).contains(&w) && (1..=limit).contains(&h) && w * h <= 134_217_728
}

fn draw_frame(frame: &CFType, straight: bool, limit: usize) -> Option<Pixels> {
    // SAFETY: draw synchronously into the final Rust allocation. The
    // bitmap context is released before vImage unpremultiplies in place.
    unsafe {
        let image = frame.as_CFTypeRef();
        let (w, h) = (CGImageGetWidth(image), CGImageGetHeight(image));
        if !valid_size(w, h, limit) {
            return None;
        }
        let mut bgra = vec![0u8; w * h * 4];
        let color = owned(CGColorSpaceCreateWithName(kCGColorSpaceSRGB))?;
        // kCGBitmapByteOrder32Little | kCGImageAlphaPremultipliedFirst
        let context = owned(CGBitmapContextCreate(
            bgra.as_mut_ptr().cast(),
            w,
            h,
            8,
            w * 4,
            color.as_CFTypeRef(),
            0x2002,
        ))?;
        CGContextDrawImage(
            context.as_CFTypeRef(),
            NSRect::new(NSPoint::default(), NSSize::new(w as f64, h as f64)),
            image,
        );
        drop(context);
        if straight {
            let src = Buffer {
                data: bgra.as_mut_ptr().cast(),
                height: h,
                width: w,
                stride: w * 4,
            };
            let mut dst = src;
            if vImageUnpremultiplyData_RGBA8888(&src, &mut dst, 0) != 0 {
                return None;
            }
        }
        Some(Pixels {
            width: w as u32,
            height: h as u32,
            bgra,
        })
    }
}

pub(crate) fn preview_pixels(bytes: &[u8], limit: u32, original: bool) -> Option<Pixels> {
    autoreleasepool(|_| {
        if limit == 0 {
            return None;
        }
        let src = Source::new(bytes)?;
        if original && !src.readable() {
            return None;
        }
        draw(&src.scaled(limit.min(3072))?, true)
    })
}
#[cfg(test)]
pub(super) fn original_size(bytes: &[u8]) -> Option<andthen_core::Point> {
    let src = Source::new(bytes)?;
    if !src.readable() {
        return None;
    }
    let (w, h, _) = src.dimensions()?;
    Some(andthen_core::Point::new(w.into(), h.into()))
}

pub(crate) fn readable_image(bytes: &[u8]) -> bool {
    autoreleasepool(|_| Source::new(bytes).is_some_and(|source| source.readable()))
}
pub(crate) fn png(bytes: &[u8]) -> Option<Vec<u8>> {
    autoreleasepool(|_| Source::new(bytes)?.export())
}
pub(crate) fn raster(bytes: &[u8], preview: bool) -> Option<Image> {
    autoreleasepool(|_| Source::new(bytes)?.raster(preview, false))
}
pub(super) fn inspect(bytes: &[u8]) -> Option<Image> {
    autoreleasepool(|_| Source::new(bytes)?.raster(true, true))
}

#[cfg(test)]
mod tests;
