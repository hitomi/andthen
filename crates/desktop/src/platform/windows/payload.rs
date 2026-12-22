//! Win32 wire formats. No OS state, so both directions can be tested on either host.
use crate::platform::input::{ClipboardContent, ReadError};
use image::{
    DynamicImage, ImageDecoder, ImageFormat,
    codecs::{bmp::BmpDecoder, png::PngDecoder},
};
use std::io::Cursor;
pub(super) const MAX_IMAGE: usize = 64 * 1024 * 1024;
pub(super) const MAX_TEXT: usize = 4 * 1024 * 1024;

pub(super) enum Payload {
    Text(Vec<u8>),
    Png(Vec<u8>),
    Dib(Vec<u8>),
}

impl Payload {
    pub(super) fn decode(self) -> Result<ClipboardContent, ReadError> {
        let image = match self {
            Self::Text(bytes) => {
                let words: Vec<_> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| u16::from_le_bytes(*pair))
                    .take_while(|&c| c != 0)
                    .collect();
                if words.is_empty() || words.len() == bytes.len() / 2 {
                    return Err(ReadError::Unsupported);
                }
                let text = String::from_utf16(&words).map_err(|_| ReadError::Unsupported)?;
                if text.len() > MAX_TEXT {
                    return Err(ReadError::TooLarge);
                }
                return Ok(ClipboardContent::Text(text));
            }
            Self::Dib(bytes) => {
                decode_image(BmpDecoder::new_without_file_header(Cursor::new(bytes)))?
            }
            Self::Png(bytes) => decode_image(PngDecoder::new(Cursor::new(bytes)))?,
        };
        // Drop unused allocation padding, trailing bytes and unrelated metadata.
        let mut output = Cursor::new(Vec::new());
        image
            .write_to(&mut output, ImageFormat::Png)
            .map_err(|_| ReadError::Unsupported)?;
        Ok(ClipboardContent::Png(output.into_inner()))
    }
}

pub(super) fn decode_image(
    decoder: image::ImageResult<impl ImageDecoder>,
) -> Result<DynamicImage, ReadError> {
    let decoder = decoder.map_err(|_| ReadError::Unsupported)?;
    let (width, height) = decoder.dimensions();
    if width > 16384
        || height > 16384
        || width as u64 * height as u64 > 16_777_216
        || decoder.total_bytes() > MAX_IMAGE as u64
    {
        return Err(ReadError::TooLarge);
    }
    DynamicImage::from_decoder(decoder).map_err(|_| ReadError::Unsupported)
}

// CF_DIB carries bottom-up BGRX on white for legacy consumers.
// Registered PNG carries the exact export, including any alpha channel.
pub(super) fn dib(png: &[u8]) -> Option<Vec<u8>> {
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    Some(rgba_dib(&image))
}

pub(super) fn rgba_dib(image: &image::RgbaImage) -> Vec<u8> {
    let (width, height) = image.dimensions();
    let mut data = Vec::with_capacity(40 + image.len());
    for field in [
        40u32,
        width,
        height,
        (32 << 16) | 1,
        0,
        width * height * 4,
        0,
        0,
        0,
        0,
    ] {
        data.extend(field.to_le_bytes());
    }
    for row in image.as_raw().rchunks_exact(4 * width as usize) {
        for pixel in row.as_chunks::<4>().0 {
            let alpha = pixel[3] as u16;
            let matte = |c: u8| (255 - ((255 - c as u16) * alpha + 127) / 255) as u8;
            data.extend([matte(pixel[2]), matte(pixel[1]), matte(pixel[0]), 255]);
        }
    }
    data
}

// DROPFILES with fWide set and a double-NUL-terminated UTF-16 list.
// The OS receives only path references, never the contents of the files.
#[cfg(any(windows, test))]
pub(super) fn filenames(paths: &[String]) -> Option<Vec<u8>> {
    if paths.is_empty() || paths.len() > 512 {
        return None;
    }
    let mut data = vec![0u8; 20];
    data[0] = 20;
    data[16] = 1;
    for path in paths {
        if path.is_empty() || path.contains('\0') || path.encode_utf16().count() > 32767 {
            return None;
        }
        data.extend(path.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    }
    data.extend(0u16.to_le_bytes());
    Some(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_reference_wire_layout_is_unicode_and_never_adds_a_path() {
        let value = filenames(&["D:\\文件".into(), "E:\\next".into()]).unwrap();
        assert_eq!(value[0], 20);
        assert_eq!(value[16], 1);
        let raw = value[20..]
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect::<Vec<_>>();
        assert_eq!(String::from_utf16(&raw).unwrap(), "D:\\文件\0E:\\next\0\0");
        assert!(filenames(&["one\0two".into()]).is_none());
    }
    #[test]
    fn unicode_text_stops_at_the_first_terminator() {
        let bytes = "明天 🌊\0padding"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert!(
            matches!(Payload::Text(bytes).decode(), Ok(ClipboardContent::Text(t)) if t == "明天 🌊")
        );
        for invalid in [vec![0, 0xd8, 0, 0], vec![b'a', 0], vec![0, 0]] {
            assert!(matches!(
                Payload::Text(invalid).decode(),
                Err(ReadError::Unsupported)
            ));
        }
    }

    #[test]
    fn clipboard_png_preserves_alpha_and_dib_preserves_color_and_order() {
        let mut image = image::RgbaImage::new(1, 2);
        image.put_pixel(0, 0, image::Rgba([255, 10, 3, 255]));
        image.put_pixel(0, 1, image::Rgba([2, 4, 96, 0]));
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, ImageFormat::Png).unwrap();
        let mut png = bytes.into_inner();
        png.extend_from_slice(b"unused data");
        let ClipboardContent::Png(normalized) = Payload::Png(png).decode().unwrap() else {
            panic!("expected PNG");
        };
        assert_eq!(
            image::load_from_memory(&normalized).unwrap().into_rgba8(),
            image
        );
        assert!(!normalized.ends_with(b"unused data"));
        let bitmap = dib(&normalized).unwrap();
        assert_eq!(&bitmap[40..], &[255, 255, 255, 255, 3, 10, 255, 255]);
        let ClipboardContent::Png(restored) = Payload::Dib(bitmap).decode().unwrap() else {
            panic!("expected bitmap");
        };
        let rows = image::load_from_memory(&restored).unwrap().into_rgb8();
        assert_eq!(rows.as_raw(), &[255, 10, 3, 255, 255, 255]);
    }
}
