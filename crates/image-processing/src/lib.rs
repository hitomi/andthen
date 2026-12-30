use fast_image_resize::{
    FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer,
    images::{Image, ImageRef},
};
use image::{DynamicImage, ImageDecoder, ImageReader, RgbImage, RgbaImage};
use std::path::Path;

pub mod stitch;

// GPUI uses BGRA, while image and the editor use RGBA.
pub fn swap_red_blue(image: &mut RgbaImage) {
    for pixel in image.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}

// A desktop capture is opaque even when the platform leaves alpha undefined.
pub fn screen_rgba(image: &mut RgbaImage) {
    for p in image.as_chunks_mut::<4>().0 {
        *p = [p[2], p[1], p[0], 255];
    }
}

#[cfg(windows)]
pub fn opaque_bgra(image: &mut RgbaImage) {
    for p in image.as_chunks_mut::<4>().0 {
        p[3] = 255;
    }
}

// Sample the center of each output pixel in the source tile. All positions
// and spans are in output pixels, including fractional display boundaries.
pub fn blit_screen(
    output: &mut RgbaImage,
    [left, top, right, bottom]: [u32; 4],
    source: &[u8],
    (width, height): (usize, usize),
    [x, y, w, h]: [f32; 4],
) {
    let sample = |origin: f32, span: f32, count: usize| {
        let ratio = count as f32 / span;
        move |i: u32| (((i as f32 + 0.5 - origin) * ratio) as usize).min(count - 1)
    };
    let columns = (left..right).map(sample(x, w, width)).collect::<Vec<_>>();
    let row = sample(y, h, height);
    let stride = output.width() as usize;
    for i in top..bottom {
        let start = i as usize * stride + left as usize;
        let dst = &mut output.as_mut()[start * 4..(start + columns.len()) * 4];
        let src = &source[row(i) * width * 4..];
        for (pixel, &column) in dst.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            let n = column * 4;
            *pixel = [src[n + 2], src[n + 1], src[n], 255];
        }
    }
}

pub fn encode_png(pixels: &RgbaImage) -> image::ImageResult<Vec<u8>> {
    let mut bytes = Vec::new();
    pixels.write_with_encoder(image::codecs::png::PngEncoder::new(&mut bytes))?;
    Ok(bytes)
}

pub fn check_rgba(width: u32, height: u32) -> image::ImageResult<()> {
    image::Limits::default().reserve_buffer(width, height, image::ColorType::Rgba8)
}

pub fn open(path: impl AsRef<Path>) -> image::ImageResult<DynamicImage> {
    decode(ImageReader::open(path)?.into_decoder()?)
}

pub fn from_bytes(bytes: &[u8]) -> image::ImageResult<DynamicImage> {
    decode(
        ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()?
            .into_decoder()?,
    )
}

fn decode(mut decoder: impl ImageDecoder) -> image::ImageResult<DynamicImage> {
    let (width, height) = decoder.dimensions();
    check_rgba(width, height)?;
    let mut limits = image::Limits::default();
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

fn resize(src: ImageRef<'_>, (w, h): (u32, u32), options: ResizeOptions) -> Option<Vec<u8>> {
    let mut dst = Image::new(w, h, src.pixel_type());
    // Both decoded files and GPUI pixels have straight alpha. Skip the
    // premultiply pass (and its full-size buffer) for opaque images.
    let transparent =
        src.pixel_type() == PixelType::U8x4 && src.buffer().chunks_exact(4).any(|p| p[3] != 255);
    let options = options
        .resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3))
        .use_alpha(transparent);
    Resizer::new().resize(&src, &mut dst, &options).ok()?;
    Some(dst.into_vec())
}

pub fn thumbnail(image: DynamicImage, edge: u32) -> Option<DynamicImage> {
    let (sw, sh) = (image.width(), image.height());
    let scale = edge as f64 / sw.max(sh) as f64;
    let dim = |v| ((v as f64 * scale).round() as u32).max(1);
    let (w, h) = (dim(sw), dim(sh));
    let (image, ty) = match image {
        DynamicImage::ImageRgb8(_) => (image, PixelType::U8x3),
        other => (
            DynamicImage::ImageRgba8(other.into_rgba8()),
            PixelType::U8x4,
        ),
    };
    let src = ImageRef::new(sw, sh, image.as_bytes(), ty).ok()?;
    let bytes = resize(src, (w, h), ResizeOptions::new())?;
    if ty == PixelType::U8x3 {
        Some(RgbImage::from_raw(w, h, bytes)?.into())
    } else {
        Some(RgbaImage::from_raw(w, h, bytes)?.into())
    }
}

// Borrow GPUI's BGRA pixels and crop in the resizer, without copying the original.
pub fn resize_bgra(
    bytes: &[u8],
    (sw, sh): (u32, u32),
    (w, h): (u32, u32),
    center_crop: bool,
) -> Option<RgbaImage> {
    let ty = PixelType::U8x4;
    let src = ImageRef::new(sw, sh, bytes, ty).ok()?;
    let options = if center_crop {
        ResizeOptions::new().fit_into_destination(None)
    } else {
        ResizeOptions::new()
    };
    RgbaImage::from_raw(w, h, resize(src, (w, h), options)?)
}
