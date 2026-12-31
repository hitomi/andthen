use super::{MAX_BYTES, MAX_ITEMS, MAX_TEXT, begin_write};
use andthen_next::{
    Content,
    clipboard_history::{CopyRecord, History},
};
use gpui::{App, Task};
use std::{fs, path::Path};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CopyMode {
    Original,
    PlainText,
    Image,
    Files,
    Paths,
}

const MISSING: &str = "clipboard.item_unavailable";
const FILE: &str = "clipboard.file_unavailable";
const FORMAT: &str = "clipboard.original_unavailable";

pub(crate) fn copy_history(item: i64, event: i64, mode: CopyMode, cx: &mut App) -> Task<()> {
    let pending = try_copy_history(item, event, mode, cx);
    super::report(pending, cx)
}

pub(crate) fn try_copy_history(
    item: i64,
    event: i64,
    mode: CopyMode,
    cx: &mut App,
) -> Task<Result<super::Published, &'static str>> {
    let mut write = begin_write(cx);
    write.replay = true;
    let pending = write.try_after(
        async move {
            let history = History::local().map_err(|_| MISSING)?;
            let copy = history
                .replay(item, event, mode == CopyMode::Original)
                .map_err(|_| FORMAT)?
                .ok_or(MISSING)?;
            prepare(copy, mode)
        },
        cx,
    );
    cx.spawn(async move |_| pending.await?.ok_or("global.copy_failed"))
}

fn prepare(mut copy: CopyRecord, mode: CopyMode) -> Result<CopyRecord, &'static str> {
    if !(1..=MAX_ITEMS).contains(&copy.parts.len()) {
        return Err(MISSING);
    }
    let mut lines = Vec::new();
    let mut paths = 0;
    let mut remaining = MAX_BYTES;
    for part in &copy.parts {
        match part {
            Content::Text(text) => {
                if text.is_empty() || text.contains('\0') || text.len() > MAX_TEXT {
                    return Err(MISSING);
                }
                remaining = remaining.checked_sub(text.len()).ok_or(FORMAT)?;
                if mode == CopyMode::PlainText {
                    lines.push(text.as_ref());
                }
            }
            Content::Path(_) if mode == CopyMode::PlainText => continue,
            Content::Path(path) => {
                let name = path.to_str().ok_or(FILE)?;
                if !path.is_absolute() || name.contains('\0') {
                    return Err(FILE);
                }
                paths += 1;
                if mode == CopyMode::Paths {
                    lines.push(name);
                }
            }
            Content::Image { bytes, .. } => {
                remaining = remaining.checked_sub(bytes.len()).ok_or(FILE)?;
            }
        }
    }
    // A literal export never opens files or contacts their volume.
    if matches!(mode, CopyMode::PlainText | CopyMode::Paths) {
        if lines.is_empty() {
            return Err(MISSING);
        }
        return Ok(Content::from(lines.join("\n")).into());
    }
    if mode == CopyMode::Files
        || (mode == CopyMode::Original && paths == copy.parts.len() && copy.image_parts.is_empty())
    {
        for part in &copy.parts {
            let Content::Path(path) = part else {
                return Err(FILE);
            };
            let meta = path.metadata().map_err(|_| FILE)?;
            if !meta.is_file() && !meta.is_dir() {
                return Err(FILE);
            }
        }
        return Ok(copy);
    }
    if mode == CopyMode::Image {
        let [Content::Path(path)] = copy.parts.as_slice() else {
            return Err(FILE);
        };
        return image(path).map(Into::into);
    }

    // Only paths recorded as image data are read back as images.
    if paths != copy.image_parts.len() {
        return Err(FORMAT);
    }
    let mut previous = None;
    for format in &copy.formats {
        let index = format.part();
        if !matches!(copy.parts.get(index), Some(Content::Text(_)))
            || previous.is_some_and(|i| i >= index)
        {
            return Err(FORMAT);
        }
        previous = Some(index);
        for text in format.rtf().into_iter().chain(format.html()) {
            if text.len() > MAX_TEXT {
                return Err(FORMAT);
            }
            remaining = remaining.checked_sub(text.len()).ok_or(FORMAT)?;
        }
    }
    for index in copy.image_parts.drain(..) {
        let Some(Content::Path(path)) = copy.parts.get(index) else {
            return Err(FORMAT);
        };
        let metadata = path.metadata().map_err(|_| FILE)?;
        if !metadata.is_file() || metadata.len() == 0 || metadata.len() > remaining as u64 {
            return Err(FILE);
        }
        let loaded = copy.parts[index].clone().read().map_err(|_| FILE)?;
        let Content::Image { bytes, .. } = &loaded else {
            return Err(FILE);
        };
        remaining = remaining.checked_sub(bytes.len()).ok_or(FILE)?;
        copy.parts[index] = loaded;
    }
    Ok(copy)
}

fn image(path: &Path) -> Result<Content, &'static str> {
    let metadata = path.metadata().map_err(|_| FILE)?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_BYTES as u64 {
        return Err(FILE);
    }
    let (mime, bytes) = match mime_guess::from_path(path).first_raw() {
        #[cfg(target_os = "macos")]
        Some("image/heic" | "image/heif") => (
            "image/tiff",
            crate::platform::heic_tiff(&fs::read(path).map_err(|_| FILE)?).ok_or(FILE)?,
        ),
        Some("image/svg+xml") => ("image/svg+xml", fs::read(path).map_err(|_| FILE)?),
        _ => {
            let pixels = image_processing::open(path).map_err(|_| FILE)?.into_rgba8();
            (
                "image/png",
                image_processing::encode_png(&pixels).map_err(|_| FILE)?,
            )
        }
    };
    Ok(Content::Image {
        mime,
        bytes: bytes.into(),
    })
}
