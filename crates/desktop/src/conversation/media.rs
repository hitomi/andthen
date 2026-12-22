//! The platform chooses paths. Decoding runs on a worker and publishes the
//! entire selection only if the originating conversation is still editable.
use super::current;
use andthen_application::ai::runner::Image;
use gpui::{App, PathPromptOptions};
use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use std::{
    io::{Cursor, Read},
    path::PathBuf,
};

const MAX_BYTES: usize = 128 << 20;
fn invalid() -> String {
    if crate::english() {
        "Cannot read this image. Check its format and size."
    } else {
        "无法读取图片，请检查格式和大小。"
    }
    .into()
}

pub(crate) fn decode(bytes: &[u8]) -> Result<DynamicImage, String> {
    if bytes.len() > MAX_BYTES {
        return Err(invalid());
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| invalid())?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(32768);
    limits.max_image_height = Some(32768);
    limits.max_alloc = Some(384 << 20);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| invalid())?;
    use image::ImageDecoder;
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| invalid())?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    Ok(image)
}

fn png(image: &DynamicImage) -> Result<Vec<u8>, String> {
    let mut out = Cursor::new(Vec::new());
    image
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|_| invalid())?;
    if out.get_ref().len() > MAX_BYTES {
        return Err(invalid());
    }
    Ok(out.into_inner())
}

pub(super) fn thumbnail(bytes: &[u8]) -> Option<std::sync::Arc<[u8]>> {
    let image = decode(bytes).ok()?;
    Some(png(&image.thumbnail(320, 320)).ok()?.into())
}

pub(super) fn convert(bytes: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let image = decode(bytes)?;
    if matches!(image::guess_format(bytes), Ok(ImageFormat::Png)) {
        return Ok(None);
    }
    png(&image).map(Some)
}

fn read(paths: Vec<PathBuf>) -> Result<Vec<Image>, String> {
    let mut remaining = MAX_BYTES;
    let mut result = Vec::new();
    for path in paths {
        let file = std::fs::File::open(&path).map_err(|_| invalid())?;
        if !file
            .metadata()
            .is_ok_and(|info| info.is_file() && info.len() <= remaining as u64)
        {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        file.take(remaining as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| invalid())?;
        remaining = remaining.checked_sub(bytes.len()).ok_or_else(invalid)?;
        let image = decode(&bytes)?;
        let thumb = png(&image.thumbnail(320, 320))?;
        result.push(Image {
            title: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            bytes: bytes.into(),
            thumbnail: Some(thumb.into()),
        });
    }
    Ok(result)
}

pub(super) fn select(token: u64, cx: &mut App) {
    if current(token).is_none() {
        return;
    }
    let selected = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: None,
    });
    cx.spawn(async move |cx| {
        let result = match selected.await {
            Ok(Ok(Some(paths))) => {
                cx.background_executor()
                    .spawn(async move { read(paths) })
                    .await
            }
            Ok(Ok(None)) => Ok(Vec::new()),
            _ => Err(invalid()),
        };
        let Some(session) = current(token) else {
            return;
        };
        session.selecting.set(false);
        match result {
            Ok(items) if items.is_empty() => return,
            Ok(items) => {
                if !session.runner.borrow_mut().add_images(items) {
                    return;
                }
            }
            Err(reason) => session.runner.borrow_mut().attachment_error(reason),
        }
        session.update();
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn upload_validates_png_and_reencodes_other_formats() {
        let image = DynamicImage::new_rgb8(6, 4);
        let source = png(&image).unwrap();
        assert!(convert(&source).unwrap().is_none());
        assert!(convert(&source[..16]).is_err());
        let mut bmp = Cursor::new(Vec::new());
        image.write_to(&mut bmp, ImageFormat::Bmp).unwrap();
        let result = convert(bmp.get_ref()).unwrap().unwrap();
        assert_eq!(image::guess_format(&result).unwrap(), ImageFormat::Png);
        assert_eq!(decode(&result).unwrap().width(), 6);
    }
}
