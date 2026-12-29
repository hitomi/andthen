use crate::platform;
use anyhow::{Context, Result};
use gpui::{App, AppContext, Global, Image, ImageFormat, Task};
use image::RgbaImage;
use std::{fs, path::PathBuf, sync::Arc};

pub enum Content {
    Text(String),
    Image(Image),
    Pixels(RgbaImage),
    File(PathBuf),
}

impl From<&str> for Content {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

impl From<String> for Content {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<Image> for Content {
    fn from(image: Image) -> Self {
        Self::Image(image)
    }
}

impl From<RgbaImage> for Content {
    fn from(image: RgbaImage) -> Self {
        Self::Pixels(image)
    }
}

#[derive(Default, Clone, Copy)]
pub(crate) struct WriteId(u64);
impl Global for WriteId {}

/// Claim the next copy before starting any asynchronous work.
pub(crate) fn begin_write(cx: &mut App) -> WriteId {
    let current = cx.default_global::<WriteId>();
    current.0 += 1;
    *current
}

pub fn write(content: impl Into<Content>, cx: &mut App) {
    begin_write(cx).send(content.into(), cx);
}

pub(crate) fn copy_pixels(
    pixels: impl FnOnce() -> Option<RgbaImage> + Send + 'static,
    cx: &mut App,
) {
    begin_write(cx).encode(move || pixels().context("Missing image pixels"), cx);
}

pub(crate) fn copy_asset(path: Task<Result<PathBuf>>, cx: &mut App) {
    let id = begin_write(cx);
    let read = cx.background_spawn(async move { read_asset(path.await?) });
    id.after(read, cx);
}

impl WriteId {
    pub(crate) fn write_png(self, bytes: Arc<Vec<u8>>, cx: &mut App) {
        let image = cx.background_spawn(async move {
            Ok(Image::from_bytes(ImageFormat::Png, Arc::unwrap_or_clone(bytes)).into())
        });
        self.after(image, cx);
    }

    fn encode(self, pixels: impl FnOnce() -> Result<RgbaImage> + Send + 'static, cx: &mut App) {
        let image = cx.background_spawn(async move { png(pixels()?) });
        self.after(image, cx);
    }

    fn after(self, task: Task<Result<Content>>, cx: &mut App) {
        cx.spawn(async move |cx| {
            let result = task.await;
            cx.update(|cx| {
                if self.0 != cx.global::<WriteId>().0 {
                    return;
                }
                match result {
                    Ok(content) => self.send(content, cx),
                    Err(_) => copy_failed(),
                }
            });
        })
        .detach();
    }

    fn send(self, content: Content, cx: &mut App) {
        match content {
            Content::Text(text) => cx.write_to_clipboard(text.into()),
            Content::File(path) => {
                // GPUI ignores ExternalPaths when writing on both desktop platforms.
                if platform::copy_file(&path).is_err() {
                    copy_failed();
                }
            }
            Content::Pixels(pixels) => self.encode(move || Ok(pixels), cx),
            Content::Image(image) if needs_png(image.format) => self.encode(
                move || Ok(image::load_from_memory(&image.bytes)?.into_rgba8()),
                cx,
            ),
            Content::Image(image) => cx.write_to_clipboard(image.into()),
        }
    }
}

fn png(pixels: RgbaImage) -> Result<Content> {
    Ok(Image::from_bytes(ImageFormat::Png, image_processing::encode_png(&pixels)?).into())
}

fn read_asset(path: PathBuf) -> Result<Content> {
    let mime = mime_guess::from_path(&path).first_or_octet_stream();
    if matches!(mime.essence_str(), "text/plain" | "text/markdown") {
        return Ok(fs::read_to_string(path)?.into());
    }
    let Some(format) = ImageFormat::from_mime_type(mime.essence_str()) else {
        return Ok(Content::File(path));
    };
    if needs_png(format) {
        let converted = image_processing::open(&path)
            .ok()
            .and_then(|image| png(image.into_rgba8()).ok());
        return Ok(converted.unwrap_or(Content::File(path)));
    }
    Ok(Image::from_bytes(format, fs::read(path)?).into())
}

// GPUI otherwise decodes and re-encodes raster images on the Windows UI thread.
fn needs_png(format: ImageFormat) -> bool {
    cfg!(windows) && !matches!(format, ImageFormat::Png | ImageFormat::Svg)
}

fn copy_failed() {
    platform::show_warning(&rust_i18n::t!("global.copy_failed"));
}
