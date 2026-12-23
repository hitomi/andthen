//! The foreground owns all capabilities and document decisions. ImageIO
//! converts immutable buffers, never opens files or chooses where they go.
use super::{image_io, png};
use crate::{
    library::{label, routes::export_current},
    shell,
};
use andthen_application::images::vision;
use andthen_application::{
    library::{Decision, Question},
    pages::delivery::media::{File, Imported, Output},
};

use block2::RcBlock;
use gpui::{AsyncApp, WindowId};
use gpui_component::{WindowExt, notification::Notification};
use objc2::{
    MainThreadMarker, Message,
    rc::{Retained, autoreleasepool},
};
use objc2_app_kit::{NSModalResponseOK, NSOpenPanel, NSSavePanel, NSWindow};
use objc2_foundation::{NSArray, NSData, NSString, NSURL};
use objc2_uniform_type_identifiers::{UTType, UTTypeImage, UTTypePNG};
use std::path::Path;
use std::sync::Arc;
use uuid::Uuid;

pub(crate) fn recognize_image(id: Uuid, version: i64, digest: &str, markup: Option<&[u8]>) {
    let subject = vision::Subject::new(id, version, digest, markup);
    vision::start(Arc::new(subject), false, read, crate::english(), None);
}

pub(crate) fn read(
    pixels: Vec<u8>,
    markup: Option<Arc<[u8]>>,
    complete: vision::Completion,
) -> vision::Cancel {
    super::codes::read_text(pixels, markup, complete)
}

pub(crate) fn thumbnail(image: &[u8]) -> Option<(String, Vec<u8>)> {
    let data = image_io::raster(image, true)?;
    Some((
        format!("{} × {} px", data.width, data.height),
        data.thumbnail,
    ))
}

pub(crate) fn seal_image(image: &[u8], marks: &[u8]) -> Option<Vec<u8>> {
    let size = image_io::raster(image, false)?;
    andthen_application::markup::flattened(marks, size.width, size.height)
}

fn notice(message: String, success: bool, cx: &mut AsyncApp) {
    cx.update(|cx| {
        shell::with_library(cx, |_, w, cx| {
            let note = if success {
                Notification::success(message)
            } else {
                Notification::error(message)
            };
            w.push_notification(note, cx);
        });
    });
}

pub(super) fn parent(cx: &mut AsyncApp) -> Option<(MainThreadMarker, Retained<NSWindow>)> {
    let parent = cx
        .update(|cx| shell::with_library(cx, |_, w, _| super::super::popup::native(w)))
        .flatten()?;
    parent
        .attachedSheet()
        .is_none()
        .then_some((MainThreadMarker::new()?, parent))
}

/// The frozen desktop is itself a floating window. Keep the native file
/// picker above it while preserving the original capture and edit session.
pub(crate) async fn choose_watermark(cx: &mut AsyncApp) -> Result<Option<Vec<u8>>, ()> {
    use std::io::Read;
    let panel = NSOpenPanel::openPanel(MainThreadMarker::new().ok_or(())?);
    panel.setTitle(Some(&NSString::from_str(label(
        "选取水印图片",
        "Choose watermark",
    ))));
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(false);
    panel.setLevel(objc2_app_kit::NSScreenSaverWindowLevel + 6);
    // SAFETY: immutable system type identifier.
    panel.setAllowedContentTypes(&NSArray::from_slice(&[unsafe { UTTypeImage }]));
    if panel.runModal() != NSModalResponseOK {
        return Ok(None);
    }
    let url = panel.URL().ok_or(())?;
    let _scope = Access::new(&url);
    let path = url.to_file_path().ok_or(())?;
    cx.background_executor()
        .spawn(async move {
            let file = std::fs::File::open(path).ok()?;
            if !file.metadata().ok()?.is_file() {
                return None;
            }
            let mut bytes = Vec::new();
            const LIMIT: usize = 128 * 1024 * 1024;
            file.take(LIMIT as u64 + 1).read_to_end(&mut bytes).ok()?;
            if bytes.len() > LIMIT {
                return None;
            }
            png(&bytes)
        })
        .await
        .map(Some)
        .ok_or(())
}

async fn picker(cx: &mut AsyncApp) -> Option<Vec<Retained<NSURL>>> {
    let (mtm, parent) = parent(cx)?;
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setTitle(Some(&NSString::from_str(label(
        "导入图片",
        "Import Images",
    ))));
    panel.setPrompt(Some(&NSString::from_str(label("导入", "Import"))));
    panel.setCanChooseDirectories(false);
    panel.setCanChooseFiles(true);
    panel.setAllowsMultipleSelection(true);
    // SAFETY: immutable system type constant.
    panel.setAllowedContentTypes(&NSArray::from_slice(&[unsafe { UTTypeImage }]));
    let (tx, rx) = async_channel::bounded(1);
    let done = RcBlock::new(move |response| {
        let _ = tx.try_send(response);
    });
    panel.beginSheetModalForWindow_completionHandler(&parent, &done);
    drop(done);
    if rx.recv().await.ok() != Some(NSModalResponseOK) {
        return None;
    }
    Some(panel.URLs().to_vec())
}

pub(super) struct Access(Option<Retained<NSURL>>);
impl Access {
    pub(super) fn new(url: &NSURL) -> Self {
        // SAFETY: the selected URL is retained for exactly the acquired grant.
        Self(unsafe { url.startAccessingSecurityScopedResource() }.then(|| url.retain()))
    }
}
impl Drop for Access {
    fn drop(&mut self) {
        if let Some(url) = self.0.take() {
            // SAFETY: a successful access has a single matching release.
            unsafe { url.stopAccessingSecurityScopedResource() }
        }
    }
}
pub(super) struct Mac;
impl crate::library::routes::Presentation for Mac {
    fn encode(image: &[u8]) -> Option<Vec<u8>> {
        png(image)
    }
    fn flatten(image: &[u8], marks: &[u8]) -> Option<Vec<u8>> {
        seal_image(image, marks)
    }
    fn clipboard_bytes(_: &andthen_application::pages::delivery::media::Ready) -> Option<Vec<u8>> {
        Some(Vec::new())
    }
    fn write(
        item: &Output,
        _: &[u8],
        ticket: andthen_application::input::output::CopyIntent,
    ) -> andthen_application::input::output::Write {
        super::super::clipboard::publish_library_checked(item, ticket)
    }
    async fn save(data: Output, window: WindowId, cx: &mut AsyncApp) {
        save(data, window, cx).await
    }
    fn capture() {
        super::super::hotkey::activate("截图", None)
    }
    fn record() {
        super::super::hotkey::activate("录屏", None)
    }
    fn paste_access(_: &mut AsyncApp) {
        super::super::permissions::paste()
    }
    fn playback(cx: &mut AsyncApp) {
        crate::playback::changed(cx)
    }

    fn ask(&self, question: Question<'_>) -> Decision {
        let code = match question {
            Question::Delete(name) => crate::platform::editor_choice(true, name),
            Question::Save(name) => crate::platform::editor_choice(false, name),
            Question::StopScript => {
                use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn};
                let Some(mtm) = MainThreadMarker::new() else {
                    return Decision::Cancel;
                };
                let alert = NSAlert::new(mtm);
                alert.setMessageText(&NSString::from_str(label(
                    "脚本正在运行。停止脚本并继续？",
                    "A script is running. Stop it and continue?",
                )));
                alert.addButtonWithTitle(&NSString::from_str(label(
                    "停止并继续",
                    "Stop and Continue",
                )));
                alert.addButtonWithTitle(&NSString::from_str(label("取消", "Cancel")));
                i32::from(alert.runModal() == NSAlertFirstButtonReturn)
            }
        };
        match code {
            1 => Decision::Accept,
            2 => Decision::Discard,
            _ => Decision::Cancel,
        }
    }
    fn publish(cx: &mut AsyncApp, failed: bool) {
        super::publish(cx, failed)
    }
    async fn export_location(cx: &mut AsyncApp) -> Option<std::path::PathBuf> {
        super::super::storage::export_location(cx).await
    }
    type Selection = Retained<NSURL>;
    type Grant = Access;
    async fn choose(
        paths: Option<Vec<std::path::PathBuf>>,
        cx: &mut AsyncApp,
    ) -> Vec<Self::Selection> {
        match paths {
            Some(paths) => paths
                .into_iter()
                .filter_map(NSURL::from_file_path)
                .collect(),
            None => picker(cx).await.unwrap_or_default(),
        }
    }
    fn access(url: Self::Selection) -> Option<(std::path::PathBuf, Self::Grant)> {
        let grant = Access::new(&url);
        Some((url.to_file_path()?, grant))
    }
    fn import(file: File) -> Result<Imported, String> {
        file.publish(image_io::inspect)
    }
}

fn name(title: Option<&str>) -> String {
    let fallback = if title.is_some() {
        label("截图", "Screenshot")
    } else {
        label("图片", "Image")
    };
    let stem = title
        .and_then(|name| {
            let path = Path::new(name);
            let kind = UTType::typeWithFilenameExtension(&NSString::from_str(
                path.extension()?.to_str()?,
            ))?;
            // SAFETY: immutable image type identifier.
            if !kind.conformsToType(unsafe { UTTypeImage }) {
                return None;
            }
            let stem = path.file_stem()?.to_str()?;
            (!stem.is_empty() && stem.len() <= 220).then(|| stem.replace(':', "-"))
        })
        .unwrap_or_else(|| fallback.into());
    let timestamp = crate::platform::dated_name("", "png");
    format!("{stem} {}", timestamp.trim_start_matches("AndThen "))
}
fn png_panel(mtm: MainThreadMarker, title: Option<&str>) -> Retained<NSSavePanel> {
    let panel = NSSavePanel::savePanel(mtm);
    panel.setNameFieldStringValue(&NSString::from_str(&name(title)));
    panel.setCanCreateDirectories(true);
    // SAFETY: immutable PNG type identifier.
    panel.setAllowedContentTypes(&NSArray::from_slice(&[unsafe { UTTypePNG }]));
    panel
}

/// The capture has no parent window after suspension. Start the native
/// dialog outside GPUI input dispatch; retain the granted URL through I/O.
pub(crate) fn choose_capture() -> andthen_application::capture::delivery::PngChooser {
    use andthen_application::capture::delivery::PngWriter;
    Box::pin(async {
        let panel = png_panel(MainThreadMarker::new()?, Some(""));
        let (tx, rx) = async_channel::bounded(1);
        let done = RcBlock::new(move |response| {
            let _ = tx.try_send(response);
        });
        panel.beginWithCompletionHandler(&done);
        drop(done);
        if rx.recv().await.ok()? != NSModalResponseOK {
            return None;
        }
        let url = panel.URL()?;
        let scope = Access::new(&url);
        let write: PngWriter = Box::new(move |bytes| {
            let _scope = scope;
            autoreleasepool(|_| NSData::with_bytes(bytes).writeToURL_atomically(&url, true))
        });
        Some(write)
    })
}

async fn save(data: Output, window: WindowId, cx: &mut AsyncApp) {
    let Some(input) = data.selected_image else {
        return;
    };
    let Some((mtm, parent)) = parent(cx) else {
        return;
    };
    if !export_current(window, &input) {
        return;
    }
    let panel = png_panel(mtm, data.title.as_deref());
    let (tx, rx) = async_channel::bounded(1);
    let done = RcBlock::new(move |response| {
        let _ = tx.try_send(response);
    });
    panel.beginSheetModalForWindow_completionHandler(&parent, &done);
    drop(done);
    if rx.recv().await.ok() != Some(NSModalResponseOK) || shell::library_window() != Some(window) {
        return;
    }
    let Some(url) = panel.URL() else {
        return;
    };
    let _scope = Access::new(&url);
    if !export_current(window, &input) {
        return;
    }
    let saved = cx
        .background_executor()
        .spawn(async move {
            autoreleasepool(|_| {
                let png = NSData::with_bytes(&data.composite);
                input.valid().then(|| png.writeToURL_atomically(&url, true))
            })
        })
        .await;
    if saved == Some(false) && shell::library_window() == Some(window) {
        notice(
            label("无法保存图片。", "Could not save image.").into(),
            false,
            cx,
        );
    }
}
