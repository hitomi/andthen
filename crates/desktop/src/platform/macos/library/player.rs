//! Rust owns selection, delayed loading and commands. AppKit lends the display
//! layer and the AVFoundation decoder, never a catalog row or task identity.
#[path = "player_frame.rs"]
mod player_frame;
use super::super::av_decoder;
use super::{Text, host, media};
use crate::library::label;
use crate::playback;
pub(super) use crate::playback::{choose, close};
use andthen_application::recording::media::playback::{
    Access, Action, Decode, File, Head, Job, Result, Sample, Ticket, timeout,
};
use block2::RcBlock;
use gpui::AsyncApp;
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{NSApplication, NSModalResponseOK, NSOpenPanel, NSWorkspace};
use objc2_foundation::{NSArray, NSString, NSURL};
use objc2_uniform_type_identifiers::UTTypeMovie;
pub(crate) use player_frame::frame;
use std::{
    cell::RefCell,
    ffi::c_void,
    sync::{Arc, mpsc},
    time::Duration,
};

type Response = mpsc::SyncSender<Option<Decode>>;
thread_local! {

    // Page selection owns these loads. Standalone pin commands and the menu
    // do not participate in selection cancellation.
    static DECODERS: RefCell<Vec<std::sync::Weak<Response>>> = const {RefCell::new(Vec::new())};
}
fn stop() {
    for sender in DECODERS.take().into_iter().filter_map(|s| s.upgrade()) {
        let _ = sender.try_send(None);
    }
    if let Some(device) = av_decoder::library() {
        device.stop()
    }
}
fn report(reason: &str, cx: &mut AsyncApp) {
    cx.update(|cx| crate::feedback::show(reason.to_owned(), cx));
}

#[derive(Default)]
pub(crate) struct Output;
impl Output {
    pub(crate) fn stop(&self) {
        stop();
    }
    pub(crate) fn snapshot(&self) -> Sample {
        av_decoder::library()
            .map(|d| d.snapshot())
            .unwrap_or_default()
    }
    pub(crate) fn sample(&self) -> Sample {
        av_decoder::library()
            .map(|d| d.sample())
            .unwrap_or_default()
    }
    pub(crate) fn open(
        &self,
        bound: Bound,
        autoplay: bool,
        _: &mut AsyncApp,
        _: impl FnMut(Result<Sample>, &mut AsyncApp) + 'static,
    ) -> Result<()> {
        av_decoder::library()
            .ok_or_else(playback::unavailable)?
            .open(bound.file, Head::default(), autoplay)
    }
    pub(crate) fn control(&self, action: Action) {
        if let Some(device) = av_decoder::library() {
            device.control(action)
        }
    }
}
pub(crate) struct Bound {
    pub file: File,
}
pub(crate) async fn bind(job: Job, cx: &mut AsyncApp) -> Result<Bound> {
    Ok(Bound {
        file: check(job, true, cx).await?.file()?,
    })
}
pub(crate) struct Checked {
    pub ticket: Ticket,
}
pub(crate) async fn review(job: Job, cx: &mut AsyncApp) -> Result<Checked> {
    Ok(Checked {
        ticket: check(job, false, cx).await?,
    })
}
fn decode(
    path: &str,
    remaining: Duration,
    cover: bool,
    tx: Arc<Response>,
    rx: mpsc::Receiver<Option<Decode>>,
) -> Option<Decode> {
    extern "C" fn complete(
        owner: *mut c_void,
        valid: bool,
        width: f64,
        height: f64,
        cover: *const c_void,
    ) {
        // SAFETY: native AV probe must complete exactly once, even on timeout.
        let tx = unsafe { Box::from_raw(owner.cast::<Response>()) };
        let bytes = if !valid || cover.is_null() {
            Vec::new()
        } else {
            // SAFETY: this detached AVFoundation callback lends a live CGImage.
            unsafe { super::super::recording::frame::Frame::retain(cover) }
                .and_then(|frame| frame.png())
                .unwrap_or_default()
        };
        let _ = tx.try_send(valid.then_some(Decode {
            width,
            height,
            cover: bytes,
        }));
    }
    if rx.try_recv().is_ok() || remaining.is_zero() {
        return None;
    }
    let owner = Box::into_raw(Box::new(tx.as_ref().clone())).cast();
    let task = (host().media.probe)(Text::borrow(path), cover, owner, complete);
    if task.is_null() {
        // SAFETY: null indicates no submission and therefore no callback.
        drop(unsafe { Box::from_raw(owner.cast::<Response>()) });
        return None;
    }
    let result = rx.recv_timeout(remaining).ok().flatten();
    (host().media.release_probe)(task);
    result
}

async fn check(job: Job, follow_selection: bool, cx: &mut AsyncApp) -> Result<Ticket> {
    let (tx, rx) = mpsc::sync_channel(1);
    let tx = Arc::new(tx);
    if follow_selection {
        DECODERS.with_borrow_mut(|pending| {
            pending.retain(|sender| sender.strong_count() > 0);
            pending.push(Arc::downgrade(&tx));
        });
    }
    let reason = timeout(crate::english());
    let (done, reply) = async_channel::bounded(1);
    let executor = cx.background_executor();
    let timer = executor.timer(job.remaining());
    let watchdog = done.clone();
    let _deadline = executor.spawn(async move {
        timer.await;
        let _ = watchdog.try_send(Err(reason));
    });
    executor
        .spawn(async move {
            let result =
                job.inspect(move |path, remaining, cover| decode(path, remaining, cover, tx, rx));
            let _ = done.try_send(result);
        })
        .detach();
    reply.recv().await.unwrap_or(Err(reason))
}

pub(crate) async fn verify_pin_movie(job: Job, cx: &mut AsyncApp) -> Result<File> {
    check(job, false, cx).await?.file()
}

pub(crate) fn deliver(destination: Access, file: File, cx: &mut AsyncApp) {
    let url = NSURL::fileURLWithPath(&NSString::from_str(file.path()));
    let workspace = NSWorkspace::sharedWorkspace();
    if destination == Access::Reveal {
        workspace.activateFileViewerSelectingURLs(&NSArray::from_slice(&[&*url]));
    } else if !workspace.openURL(&url) {
        report(
            label(
                "无法用默认播放器打开，请在访达中检查视频。",
                "Could not open the movie. Check the file in Finder.",
            ),
            cx,
        );
    }
}

async fn picker(relink: bool, cx: &mut AsyncApp) -> Option<Retained<NSURL>> {
    let mtm = MainThreadMarker::new()?;
    let panel = NSOpenPanel::openPanel(mtm);
    let (title, prompt) = if relink {
        panel.setMessage(Some(&NSString::from_str(label("选择移动后的视频。确认后将更新位置和封面，保留原来的标签、备注与收藏。","Choose the moved file. Its path and cover will be updated without changing tags, notes or favorites."))));
        (
            label("重新关联录屏", "Relink Recording"),
            label("重新关联", "Relink"),
        )
    } else {
        (label("贴视频", "Pin Video"), label("贴屏", "Pin"))
    };
    panel.setTitle(Some(&NSString::from_str(title)));
    panel.setPrompt(Some(&NSString::from_str(prompt)));
    panel.setCanChooseDirectories(false);
    panel.setCanChooseFiles(true);
    // SAFETY: immutable platform movie type.
    panel.setAllowedContentTypes(&NSArray::from_slice(&[unsafe { UTTypeMovie }]));
    let (tx, rx) = async_channel::bounded(1);
    let done = RcBlock::new(move |response| {
        let _ = tx.try_send(response);
    });
    if relink {
        let (_, parent) = media::parent(cx)?;
        panel.beginSheetModalForWindow_completionHandler(&parent, &done);
    } else {
        NSApplication::sharedApplication(mtm).activate();
        panel.beginWithCompletionHandler(&done);
    }
    drop(done);
    if rx.recv().await.ok() != Some(NSModalResponseOK) {
        return None;
    }
    panel.URL()
}

pub(crate) struct Picked {
    pub path: String,
    _access: media::Access,
}
pub(crate) async fn pick(relink: bool, cx: &mut AsyncApp) -> Result<Option<Picked>> {
    let Some(url) = picker(relink, cx).await else {
        return Ok(None);
    };
    let access = media::Access::new(&url);
    let path = url
        .path()
        .ok_or_else(|| label("请选择本机文件。", "Choose a local file."))?;
    Ok(Some(Picked {
        path: path.to_string(),
        _access: access,
    }))
}

pub(in crate::platform::macos) use crate::playback::pin_video;
