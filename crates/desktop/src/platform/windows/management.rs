//! Native windows are borrowed only when constructing the dialog.
use gpui::AsyncApp;
use std::path::PathBuf;
pub(crate) async fn choose(cx: &mut AsyncApp, title: String, folder: bool) -> Option<PathBuf> {
    let dialog = cx.update(|cx| {
        crate::shell::with_library(cx, |_, w, _| {
            rfd::AsyncFileDialog::new().set_parent(w).set_title(title)
        })
    })?;
    let picked = if folder {
        dialog.pick_folder().await
    } else {
        dialog.pick_file().await
    };
    picked.map(|f| f.path().to_owned())
}
pub(crate) async fn confirm(
    cx: &mut AsyncApp,
    title: String,
    detail: String,
    button: String,
    destructive: bool,
) -> bool {
    let Some(dialog) = cx.update(|cx| {
        crate::shell::with_library(cx, |_, w, _| {
            let dialog = rfd::AsyncMessageDialog::new()
                .set_parent(w)
                .set_title(title)
                .set_description(format!("{detail}\n\n{button}"))
                .set_buttons(rfd::MessageButtons::OkCancel);
            if destructive {
                dialog.set_level(rfd::MessageLevel::Warning)
            } else {
                dialog
            }
        })
    }) else {
        return false;
    };
    dialog.show().await == rfd::MessageDialogResult::Ok
}
pub(crate) async fn show(cx: &mut AsyncApp, path: String, select: bool) -> bool {
    cx.background_executor()
        .spawn(async move {
            let Some(root) = std::env::var_os("SystemRoot")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
            else {
                return false;
            };
            let mut explorer = std::process::Command::new(root.join("explorer.exe"));
            if select {
                explorer.arg("/select,");
            }
            explorer.arg(path).spawn().is_ok()
        })
        .await
}
