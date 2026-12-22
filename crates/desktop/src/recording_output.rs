//! Both the preferences pane and a single recording use the same native picker
//! and disk deadline. Only an explicit preferences edit writes the profile.
use crate::library::label;
use andthen_application::{
    recording::output::{Folder, Location},
    workspace::DesktopWorkspace,
};
use gpui::{AnyWindowHandle, AsyncApp};
use std::{io, time::Duration};

pub fn location() -> Option<Location> {
    DesktopWorkspace::application()?.recording_location(crate::platform::movies_directory())
}

pub fn display(location: Option<&Location>) -> String {
    location
        .and_then(|dir| dir.path().to_str())
        .unwrap_or_else(|| label("请选择可用目录", "Select a recording folder"))
        .to_owned()
}

pub async fn choose(
    window: AnyWindowHandle,
    cx: &mut AsyncApp,
) -> Option<Result<Folder, &'static str>> {
    let path = crate::platform::recording_picker(window, cx).await?;
    Some(check(cx, move || Folder::inspect(path)).await)
}

pub async fn check(
    cx: &AsyncApp,
    job: impl FnOnce() -> io::Result<Folder> + Send + 'static,
) -> Result<Folder, &'static str> {
    // A removable disk can take minutes to fail. Its worker owns no workspace
    // state and cannot publish a late result after the deadline or cancellation.
    let (tx, rx) = async_channel::bounded(1);
    let timed = tx.clone();
    let timer = cx.background_executor().timer(Duration::from_secs(8));
    let _timeout = cx.background_executor().spawn(async move {
        timer.await;
        let _ = timed.try_send(None);
    });
    cx.background_executor()
        .spawn(async move {
            let _ = tx.try_send(Some(job()));
        })
        .detach();
    match rx.recv().await {
        Ok(Some(Ok(folder))) => Ok(folder),
        Ok(Some(Err(_))) => Err(label(
            "目录不可写或已更换，请重新选择。",
            "Folder unavailable or changed. Select it again.",
        )),
        _ => Err(label(
            "目录检查超时，请重试或更改位置。",
            "Folder check timed out. Retry or choose another location.",
        )),
    }
}

pub fn movie_path(dir: &Folder) -> std::path::PathBuf {
    dir.path().join(crate::platform::dated_name("", "mp4"))
}
