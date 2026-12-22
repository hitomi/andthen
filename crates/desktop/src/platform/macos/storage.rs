//! Storage dialogs are attached to the owning GPUI window. No catalog, grant
//! or pending operation is reachable through a native callback.
use super::popup::native;
use block2::RcBlock;
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSModalResponseOK, NSOpenPanel, NSWindow};
use objc2_foundation::{NSString, ns_string};
use std::path::Path;

async fn picker(
    mtm: MainThreadMarker,
    parent: Retained<NSWindow>,
    title: String,
    folder: bool,
) -> Option<std::path::PathBuf> {
    // GPUI's generic file prompt has no parent or directory creation
    // controls on this version. Keep an actual sheet on the library.
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setTitle(Some(&NSString::from_str(&title)));
    panel.setCanCreateDirectories(folder);
    panel.setCanChooseDirectories(folder);
    panel.setCanChooseFiles(!folder);
    panel.setAllowsMultipleSelection(false);
    let (tx, rx) = async_channel::bounded(1);
    let done = RcBlock::new(move |response| {
        let _ = tx.try_send(response);
    });
    panel.beginSheetModalForWindow_completionHandler(&parent, &done);
    drop(done);
    if rx.recv().await.ok() != Some(NSModalResponseOK) {
        return None;
    }
    panel.URL()?.to_file_path()
}

pub(super) async fn export_location(cx: &mut gpui::AsyncApp) -> Option<std::path::PathBuf> {
    let parent = cx
        .update(|cx| crate::shell::with_library(cx, |_, w, _| native(w)))
        .flatten()?;
    if parent.attachedSheet().is_some() {
        return None;
    }
    picker(
        MainThreadMarker::new()?,
        parent,
        crate::library::label("导出到文件夹", "Export to folder").into(),
        true,
    )
    .await
}

fn parent(cx: &mut gpui::AsyncApp) -> Option<(MainThreadMarker, Retained<NSWindow>)> {
    let window = cx
        .update(|cx| crate::shell::with_library(cx, |_, w, _| native(w)))
        .flatten()?;
    window
        .attachedSheet()
        .is_none()
        .then_some((MainThreadMarker::new()?, window))
}

pub(crate) async fn choose(
    cx: &mut gpui::AsyncApp,
    title: String,
    folder: bool,
) -> Option<std::path::PathBuf> {
    let (mtm, window) = parent(cx)?;
    picker(mtm, window, title, folder).await
}

pub(crate) async fn show(cx: &mut gpui::AsyncApp, path: String, select: bool) -> bool {
    cx.update(|cx| {
        if select {
            cx.reveal_path(Path::new(&path))
        } else {
            cx.open_with_system(Path::new(&path))
        }
    });
    true
}

pub(crate) async fn confirm(
    cx: &mut gpui::AsyncApp,
    title: String,
    detail: String,
    button: String,
    destructive: bool,
) -> bool {
    let Some((mtm, parent)) = parent(cx) else {
        return false;
    };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(&title));
    alert.setInformativeText(&NSString::from_str(&detail));
    let primary = alert.addButtonWithTitle(&NSString::from_str(&button));
    let cancel =
        alert.addButtonWithTitle(&NSString::from_str(crate::library::label("取消", "Cancel")));
    if destructive {
        primary.setHasDestructiveAction(true);
        primary.setKeyEquivalent(ns_string!(""));
        cancel.setKeyEquivalent(ns_string!("\r"));
    }
    let (tx, rx) = async_channel::bounded(1);
    let done = RcBlock::new(move |response| {
        let _ = tx.try_send(response);
    });
    alert.beginSheetModalForWindow_completionHandler(&parent, Some(&done));
    drop(done);
    rx.recv().await.ok() == Some(NSAlertFirstButtonReturn)
}

pub(crate) fn movies_directory() -> Option<std::path::PathBuf> {
    use objc2_foundation::{NSFileManager, NSSearchPathDirectory, NSSearchPathDomainMask};
    NSFileManager::defaultManager()
        .URLsForDirectory_inDomains(
            NSSearchPathDirectory::MoviesDirectory,
            NSSearchPathDomainMask::UserDomainMask,
        )
        .firstObject()?
        .to_file_path()
}

pub(crate) async fn recording_picker(
    window: gpui::AnyWindowHandle,
    cx: &mut gpui::AsyncApp,
) -> Option<std::path::PathBuf> {
    let parent = window.update(cx, |_, w, _| native(w)).ok()??;
    if parent.attachedSheet().is_some() {
        return None;
    }
    picker(
        MainThreadMarker::new()?,
        parent,
        crate::library::label("选取录屏目录", "Choose Recording Folder").into(),
        true,
    )
    .await
}
