use super::{editor, notify, pin, preferred_or_main, warn};
use crate::{
    clipboard,
    media_file::{self, Saved},
    preferences::Preferences,
    recording,
};
use futures_util::{FutureExt, future::LocalBoxFuture, select_biased};
use gpui::{prelude::*, *};
use gpui_component::{WindowExt, notification::Notification};
use image::RgbaImage;
use rust_i18n::t;
use std::{rc::Rc, sync::Arc};

type SavedCallback = dyn Fn(Saved, &mut App);
struct OnSaved(Rc<SavedCallback>);
impl Global for OnSaved {}

pub(super) fn on_saved(cx: &mut App, callback: impl Fn(Saved, &mut App) + 'static) {
    cx.set_global(OnSaved(Rc::new(callback)));
}

#[derive(Clone, Copy, Default)]
pub(super) struct ImageOutput {
    pub copy: bool,
    pub archive: bool,
    pub notify_saved: bool,
    pub save_as: bool,
    pub pin: Option<pin::Options>,
}

impl ImageOutput {
    pub fn copy() -> Self {
        Self {
            copy: true,
            ..Self::default()
        }
    }

    pub fn save_as() -> Self {
        Self {
            save_as: true,
            ..Self::default()
        }
    }

    pub fn pin(options: pin::Options) -> Self {
        Self {
            pin: Some(options),
            ..Self::default()
        }
    }

    pub fn save_to_library() -> Self {
        Self {
            archive: true,
            notify_saved: true,
            ..Self::default()
        }
    }

    pub fn submit(
        self,
        image: Task<Option<RgbaImage>>,
        prefix: &'static str,
        window: Option<AnyWindowHandle>,
        cx: &mut App,
    ) {
        let copy = self.copy.then(|| clipboard::begin_write(cx));
        cx.spawn(async move |cx| {
            let Some(image) = image.await else {
                return cx.update(|cx| warn(&t!("editor.render_failed"), cx));
            };
            let image = Arc::new(image);
            let needs_png = self.copy || self.archive || self.save_as;
            if let Some(options) = self.pin {
                let recovery = (window.is_none() && !needs_png).then(|| image.clone());
                let pin = cx.update(|cx| pin::open(image.clone(), options, cx));
                cx.spawn(async move |cx| {
                    if let Err(err) = pin.await {
                        cx.update(|cx| warn(&t!("image.pin_failed", error = err.to_string()), cx));
                        recover(recovery, cx).await;
                    }
                })
                .detach();
            }
            if !needs_png {
                return;
            }
            // A capture has no editor to return to if Save As was its only destination.
            let recovery = (window.is_none()
                && self.save_as
                && !self.copy
                && !self.archive
                && self.pin.is_none())
            .then(|| image.clone());
            let encoded = cx.background_spawn(async move { image_processing::encode_png(&image) });
            let name = (self.archive || self.save_as).then(|| {
                let time = jiff::Zoned::now().strftime("%Y-%m-%d %H-%M-%S-%3f");
                format!("{prefix} {time}")
            });
            let dialog = name.as_ref().filter(|_| self.save_as).map(|name| {
                let dir = dirs::picture_dir()
                    .or_else(dirs::home_dir)
                    .unwrap_or_default();
                cx.update(|cx| {
                    cx.activate(true);
                    cx.prompt_for_new_path(&dir, Some(&format!("{name}.png")))
                })
            });
            let png = match encoded.await {
                Ok(bytes) => Arc::new(bytes),
                Err(err) => {
                    if let Some(dialog) = dialog {
                        let _ = dialog.await;
                    }
                    cx.update(|cx| warn(&t!("image.encode_failed", error = err.to_string()), cx));
                    return recover(recovery, cx).await;
                }
            };
            let save_as = dialog.map(|dialog| {
                let png = png.clone();
                cx.background_spawn(async move {
                    dialog
                        .await??
                        .map(|path| media_file::save_as(path, &png))
                        .transpose()
                })
            });
            cx.update(|cx| {
                if let Some(name) = name.filter(|_| self.archive) {
                    archive(name, png.clone(), self.notify_saved, window, cx);
                }
                if let Some(copy) = copy {
                    copy.write_png(png, cx);
                }
            });
            if let Some(save) = save_as {
                match save.await {
                    Ok(Some(())) => return,
                    Ok(None) => {}
                    Err(err) => cx.update(|cx| {
                        warn(&t!("image.save_as_failed", error = err.to_string()), cx)
                    }),
                }
                recover(recovery, cx).await;
            }
        })
        .detach();
    }
}

async fn recover(image: Option<Arc<RgbaImage>>, cx: &mut AsyncApp) {
    let Some(image) = image else { return };
    let image = cx
        .background_spawn(async move { editor::from_image(Arc::unwrap_or_clone(image)) })
        .await;
    if let Some(image) = image {
        editor::open(image, cx).await;
    } else {
        cx.update(|cx| warn(&t!("editor.open_failed"), cx));
    }
}

fn archive(
    name: String,
    png: Arc<Vec<u8>>,
    notify_saved: bool,
    window: Option<AnyWindowHandle>,
    cx: &mut App,
) {
    let save = cx.background_spawn(async move { media_file::save(&name, &png) });
    cx.spawn(async move |cx| {
        let saved = match save.await {
            Ok(saved) => saved,
            Err(err) => {
                return cx.update(|cx| warn(&t!("image.save_failed", error = err.to_string()), cx));
            }
        };
        let show = notify_saved || !matches!(saved, Saved::Indexed(_));
        cx.update(|cx| saved_notice(saved, show, window, cx));
    })
    .detach();
}

pub(super) fn recording(
    display: u64,
    region: recording::Region,
    cx: &mut App,
) -> LocalBoxFuture<'static, anyhow::Result<recording::Recording>> {
    let options = cx.global::<Preferences>().recording;
    let cx = cx.to_async();
    // Poll startup in the caller's task so cancellation cannot strand a running recorder.
    Box::pin(async move {
        let (recording, target) = start_recording(display, region, options, &cx).await?;
        let finished = recording.finished();
        let on_quit = recording.clone();
        let quit = cx.update(|cx| {
            cx.on_app_quit(move |_| {
                on_quit.stop(None);
                on_quit.finished().map(|_| ())
            })
        });
        // Keep processing stream events and finalize the file independently of the window.
        cx.spawn(async move |cx| {
            let result = finished.await;
            drop(quit);
            let path = target.path.clone();
            let notice = match &result {
                Err(error) => Notification::warning(error.clone())
                    .title(t!("capture.recording_incomplete").into_owned())
                    .autohide(false),
                Ok(Some(error)) => Notification::warning(
                    t!("capture.recording_interrupted", error = error).into_owned(),
                ),
                Ok(None) if target.is_local_fallback() => {
                    Notification::info(t!("library.staged").into_owned())
                }
                Ok(None) => Notification::success(t!("capture.recording_saved").into_owned()),
            }
            .on_click(move |_, _, cx| cx.reveal_path(&path));
            cx.update(|cx| notify(notice, cx));
            if result.is_ok() {
                let saved = cx
                    .background_spawn(async move { media_file::save_recording(target) })
                    .await;
                let show = matches!(saved, Saved::Unindexed(_));
                cx.update(|cx| saved_notice(saved, show, None, cx));
            }
        })
        .detach();
        Ok(recording)
    })
}

async fn start_recording(
    display: u64,
    region: recording::Region,
    options: recording::Options,
    cx: &AsyncApp,
) -> anyhow::Result<(recording::Recording, media_file::RecordingPath)> {
    // A stalled network mount must not keep the viewfinder in Starting.
    let library = select_biased! {
        result = cx.background_spawn(async { media_file::recording_path() }).fuse() => result.ok(),
        _ = cx.background_executor().timer(recording::START_TIMEOUT).fuse() => None,
    };
    let start = async |target: media_file::RecordingPath| {
        let recording = recording::start(display, region, target.path.clone(), options).await?;
        anyhow::Ok((recording, target))
    };
    if let Some(target) = library {
        match start(target).await {
            Err(error) if error.is::<recording::CreateFile>() => {}
            result => return result,
        }
    }
    let local = cx
        .background_spawn(async { media_file::local_recording_path() })
        .await?;
    start(local).await
}

fn saved_notice(saved: Saved, notify_saved: bool, window: Option<AnyWindowHandle>, cx: &mut App) {
    if notify_saved {
        show_saved(&saved, window, cx);
    }
    if let Some(callback) = cx.try_global::<OnSaved>().map(|handler| handler.0.clone()) {
        callback(saved, cx);
    }
}

fn show_saved(saved: &Saved, window: Option<AnyWindowHandle>, cx: &mut App) {
    let notice = match saved {
        Saved::Indexed(_) => Notification::success(t!("image.saved").into_owned()),
        Saved::Local(path) => {
            let path = path.clone();
            Notification::info(t!("library.staged").into_owned())
                .on_click(move |_, _, cx| cx.reveal_path(&path))
        }
        Saved::Unindexed(path) => {
            let path = path.clone();
            Notification::warning(t!("library.unindexed", path = path.display()).into_owned())
                .on_click(move |_, _, cx| cx.reveal_path(&path))
        }
    };
    if let Some(target) = preferred_or_main(window, cx).filter(|w| Some(*w) == cx.active_window()) {
        let _ = target.update(cx, |_, window, cx| {
            window.push_notification(notice.id::<Saved>(), cx)
        });
    } else {
        notify(notice, cx);
    }
}
