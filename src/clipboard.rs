mod listener;
mod recorder;
mod replay;
pub(crate) use recorder::{RecordedCopy, Settings, init, local_image_bytes, refresh_history};
pub(crate) use replay::{CopyMode, copy_history, try_copy_history};

use crate::platform;
use andthen_next::{Content, clipboard_history::CopyRecord};
use anyhow::Result;
use gpui::{App, AppContext, Global, Image, ImageFormat, Task};
use image::RgbaImage;
use std::{path::PathBuf, sync::Arc};

pub(crate) const MAX_ITEMS: usize = 512;
pub(crate) const MAX_TEXT: usize = 4 * 1024 * 1024;
pub(crate) const MAX_BYTES: usize = 64 * 1024 * 1024;
// Explicit pinning reads one item. Allow long screenshots without lifting history limits.
pub(crate) const PIN_BYTES: usize = 256 * 1024 * 1024;

#[derive(Default, Clone, Copy)]
pub(crate) struct WriteId {
    serial: u64,
    replay: bool,
}
impl Global for WriteId {}

/// A confirmed history write. Both newer local requests and external copies supersede it.
pub(crate) struct Published {
    serial: u64,
    sequence: u64,
}

impl Published {
    pub(crate) fn current(&self, cx: &App) -> bool {
        cx.global::<WriteId>().serial == self.serial
            && platform::clipboard::sequence() == Some(self.sequence)
    }
}

/// Claim the next copy before starting any asynchronous work.
pub(crate) fn begin_write(cx: &mut App) -> WriteId {
    let current = cx.default_global::<WriteId>();
    current.serial += 1;
    *current
}

pub fn write(content: impl Into<Content>, cx: &mut App) {
    let write = begin_write(cx);
    let content = content.into();
    if matches!(content, Content::Image { .. }) {
        write.after(async move { Ok(content.into()) }, cx).detach();
    } else if let Err(key) = write.send(&content.into(), cx) {
        crate::ui::warn(&rust_i18n::t!(key), cx);
    }
}

pub(crate) fn copy_pixels(
    pixels: impl FnOnce() -> Option<RgbaImage> + Send + 'static,
    cx: &mut App,
) {
    begin_write(cx)
        .after(
            async move {
                let pixels = pixels().ok_or("global.copy_failed")?;
                Content::png(&pixels)
                    .map(Into::into)
                    .map_err(|_| "global.copy_failed")
            },
            cx,
        )
        .detach();
}

pub(crate) fn copy_asset(path: Task<Result<PathBuf>>, cx: &mut App) {
    let id = begin_write(cx);
    id.after(
        async move {
            path.await
                .and_then(read_asset)
                .map(Into::into)
                .map_err(|_| "global.copy_failed")
        },
        cx,
    )
    .detach();
}

impl WriteId {
    pub(crate) fn write_png(self, bytes: Arc<Vec<u8>>, cx: &mut App) {
        self.after(
            async move {
                Ok(Content::Image {
                    bytes,
                    mime: "image/png",
                }
                .into())
            },
            cx,
        )
        .detach();
    }

    pub(crate) fn after(
        self,
        prepare: impl Future<Output = Result<CopyRecord, &'static str>> + Send + 'static,
        cx: &mut App,
    ) -> Task<()> {
        let pending = self.try_after(prepare, cx);
        report(pending, cx)
    }

    fn try_after(
        self,
        prepare: impl Future<Output = Result<CopyRecord, &'static str>> + Send + 'static,
        cx: &mut App,
    ) -> Task<Result<Option<Published>, &'static str>> {
        let task = cx.background_spawn(prepare);
        cx.spawn(async move |cx| {
            let mut result = task.await;
            // GPUI hashes image bytes when constructing an Image. Keep that work off the UI thread.
            let image = if let Ok(copy) = &mut result
                && let [Content::Image { bytes, mime }] = copy.parts.as_mut_slice()
                && let Some(format) = ImageFormat::from_mime_type(mime)
            {
                let bytes = std::mem::take(bytes);
                Some(
                    cx.background_spawn(async move {
                        Image::from_bytes(format, Arc::unwrap_or_clone(bytes))
                    })
                    .await,
                )
            } else {
                None
            };
            cx.update(|cx| {
                if self.serial != cx.global::<WriteId>().serial {
                    return Err("");
                }
                if let Some(image) = image {
                    let format = image.format;
                    return self.publish(cx, || {
                        cx.write_to_clipboard(image.into());
                        !self.replay || platform::clipboard::published(Some(format))
                    });
                }
                self.send(&result?, cx)
            })
        })
    }

    fn send(self, copy: &CopyRecord, cx: &mut App) -> Result<Option<Published>, &'static str> {
        self.publish(cx, || match copy.parts.as_slice() {
            [Content::Text(text)] if copy.formats.is_empty() => {
                cx.write_to_clipboard(text.to_string().into());
                !self.replay || platform::clipboard::published(None)
            }
            // GPUI has no rich text representation and ignores file lists.
            [Content::Path(_), ..] => {
                let paths: Option<Vec<_>> = copy
                    .parts
                    .iter()
                    .map(|part| match part {
                        Content::Path(path) => Some(path.clone()),
                        _ => None,
                    })
                    .collect();
                paths.is_some_and(|paths| platform::copy_files(&paths).is_ok())
            }
            _ => platform::clipboard::write_items(copy, cx).is_ok(),
        })
    }

    fn publish(
        self,
        cx: &App,
        write: impl FnOnce() -> bool,
    ) -> Result<Option<Published>, &'static str> {
        let recorder = cx.try_global::<recorder::Recorder>();
        if recorder.is_none() && !self.replay {
            return write().then_some(None).ok_or("global.copy_failed");
        }
        let before = platform::clipboard::sequence();
        if !write() {
            return Err("global.copy_failed");
        }
        let Some(sequence) = platform::clipboard::sequence().filter(|&n| Some(n) != before) else {
            return Ok(None);
        };
        if let Some(recorder) = recorder {
            recorder.last_write.set(Some(sequence));
        }
        Ok(Some(Published {
            serial: self.serial,
            sequence,
        }))
    }
}

fn read_asset(path: PathBuf) -> Result<Content> {
    let file = Content::Path(path);
    let mime = file.mime();
    if matches!(mime, "text/plain" | "text/markdown" | "text/x-markdown") {
        return file.read();
    }
    let Some(format) = ImageFormat::from_mime_type(mime) else {
        return Ok(file);
    };
    if needs_png(format)
        && let Content::Path(path) = &file
    {
        let converted = image_processing::open(path)
            .ok()
            .and_then(|image| Content::png(&image.into_rgba8()).ok());
        return Ok(converted.unwrap_or(file));
    }
    file.read()
}

// GPUI otherwise decodes and re-encodes raster images on the Windows UI thread.
fn needs_png(format: ImageFormat) -> bool {
    cfg!(windows) && !matches!(format, ImageFormat::Png | ImageFormat::Svg)
}

pub(crate) fn report<T: 'static>(pending: Task<Result<T, &'static str>>, cx: &App) -> Task<()> {
    cx.spawn(async move |cx| {
        if let Err(key) = pending.await
            && !key.is_empty()
        {
            cx.update(|cx| crate::ui::warn(&rust_i18n::t!(key), cx));
        }
    })
}

// Persist the explicitly supplied page address without credentials or URL parameters.
pub(crate) fn source_url(value: &str) -> Option<String> {
    if value.len() > 8192 || value.chars().any(char::is_control) {
        return None;
    }
    let mut url = url::Url::parse(value.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    url.set_query(None);
    url.set_fragment(None);
    Some(url.to_string())
}
