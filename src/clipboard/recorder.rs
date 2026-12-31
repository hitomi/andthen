use super::listener::{Activity, Preview, listen};
use crate::{platform::clipboard as native, preferences::Preferences, ui::warn};
use andthen::{
    Content,
    clipboard_history::{CopyRecord, History},
    library::Libraries,
};
use anyhow::Result;
use async_channel::Sender;
use gpui::{App, AppContext, AsyncApp, FutureExt, Global, Task};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

/// A notification only. Clipboard content stays out of application globals.
pub(crate) struct RecordedCopy {
    pub image: bool,
}
impl Global for RecordedCopy {}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    pub enabled: bool,
    pub poll_interval_ms: u64,
    pub pin_hint: bool,
    pub pin_hint_duration_ms: u64,
    // Native application identifier -> display name. Never match on the label.
    pub excluded_apps: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            poll_interval_ms: 100,
            pin_hint: false,
            pin_hint_duration_ms: 2000,
            excluded_apps: BTreeMap::new(),
        }
    }
}

pub(super) struct Recorder {
    pub(super) last_write: Cell<Option<u64>>,
    refresh: Sender<Sender<()>>,
    queue: Sender<Activity>,
    _listener: Task<()>,
    _writer: Task<()>,
}

impl Global for Recorder {}

impl Drop for Recorder {
    fn drop(&mut self) {
        // Dropping a task alone cannot interrupt an already running native read.
        self.queue.close();
    }
}

/// Allow automatic paste only after the requested clipboard change has settled.
pub(crate) fn refresh_history(cx: &App) -> Task<bool> {
    if !cx.global::<Preferences>().clipboard.enabled {
        return Task::ready(true);
    }
    let Some(recorder) = cx.try_global::<Recorder>() else {
        return Task::ready(false);
    };
    let sequence = native::sequence();
    let refresh = recorder.refresh.clone();
    cx.spawn(async move |_| {
        let (done, ready) = async_channel::bounded(1);
        refresh.send(done).await.is_ok()
            && ready.recv().await.is_ok()
            && native::sequence() == sequence
    })
}

fn permitted(app: &str, excluded: &BTreeMap<String, String>) -> bool {
    !app.trim().is_empty() && !excluded.keys().any(|id| id.eq_ignore_ascii_case(app))
}

pub(crate) fn init(preview: Preview, cx: &mut App) {
    let mut previous = cx.global::<Preferences>().clipboard.clone();
    start(&previous, preview, cx);
    cx.observe_global::<Preferences>(move |cx| {
        let settings = &cx.global::<Preferences>().clipboard;
        // The live reader already picks up poll interval and preview changes.
        if settings.enabled != previous.enabled
            || (!settings.enabled && settings.pin_hint != previous.pin_hint)
            || settings.excluded_apps != previous.excluded_apps
        {
            previous = settings.clone();
            start(&previous, preview, cx);
        }
    })
    .detach();
}

fn start(settings: &Settings, preview: Preview, cx: &mut App) {
    if cx.has_global::<Recorder>() {
        cx.remove_global::<Recorder>();
    }
    if !settings.enabled && !settings.pin_hint {
        return;
    }
    let excluded = settings.excluded_apps.clone();
    // Serialize disk writes without blocking the next clipboard read. Keep a
    // hard bound on pending images if the selected volume stalls.
    let (queue, changes) = async_channel::bounded(2);
    let session = queue.clone();
    let allowed = Arc::new(move |app: &str| !session.is_closed() && permitted(app, &excluded));
    let (refresh, incoming) = async_channel::bounded(1);
    let listener = listen(allowed, incoming, queue.clone(), preview, cx);
    let session = queue.clone();
    let writer = cx.spawn(async move |cx| {
        let mut failed = false;
        while let Ok(activity) = changes.recv().await {
            let (time_ms, change) = match activity {
                Activity::Flush(done) => {
                    if !failed {
                        let _ = done.try_send(());
                    }
                    continue;
                }
                Activity::Copy { time_ms, change } => (time_ms, change),
            };
            let result = record(change, time_ms, session.clone(), cx).await;
            if session.is_closed() {
                break;
            }
            match result {
                Ok(image) => cx.update(|cx| cx.set_global(RecordedCopy { image })),
                Err(_) if !failed => {
                    cx.update(|cx| warn(&rust_i18n::t!("settings.clipboard_record_failed"), cx))
                }
                _ => {}
            }
            failed = result.is_err();
        }
    });
    cx.set_global(Recorder {
        last_write: Cell::new(None),
        refresh,
        queue,
        _listener: listener,
        _writer: writer,
    });
}

// A file can already exist on disk before its history row is committed.
static ASSETS: Mutex<()> = Mutex::new(());

pub(crate) fn local_image_bytes(clean: bool) -> Result<u64> {
    if !clean {
        return Libraries::local_clipboard_images(None);
    }
    let _guard = ASSETS.lock();
    let keep = History::local()?.referenced_paths()?;
    Libraries::local_clipboard_images(Some(&keep))
}

async fn record(
    mut copy: CopyRecord,
    time_ms: i64,
    session: Sender<Activity>,
    cx: &mut AsyncApp,
) -> Result<bool> {
    // A network volume may stop responding. Keep at most one such write in
    // flight and finish this copy locally so later text keeps its place.
    static ARCHIVE: Mutex<()> = Mutex::new(());
    const WAIT: Duration = Duration::from_millis(350);
    let deadline = Instant::now() + WAIT;
    let mut local = Vec::new();
    for (index, part) in copy.parts.iter_mut().enumerate() {
        if let Content::Image { mime, bytes } = part {
            let extension = if *mime == "image/heic" {
                "heic"
            } else {
                gpui::ImageFormat::from_mime_type(mime)
                    .ok_or_else(|| anyhow::anyhow!("Unsupported clipboard image"))?
                    .extension()
            };
            copy.image_parts.push(index);
            let bytes = bytes.clone();
            let active = session.clone();
            let write = cx.background_spawn(async move {
                let _guard = ARCHIVE.try_lock()?;
                let library = Libraries::clipboard_destination()?;
                Libraries::save_clipboard_asset(Some(&library), extension, &bytes, || {
                    !active.is_closed() && Instant::now() < deadline
                })
                .ok()
            });
            let remaining = deadline.saturating_duration_since(Instant::now());
            if let Ok(Some(path)) = write
                .with_timeout(remaining, cx.background_executor())
                .await
            {
                *part = Content::Path(path);
            } else {
                local.push((index, extension));
            }
        }
    }
    cx.background_spawn(async move {
        let current = || !session.is_closed();
        let history = History::local()?;
        let _guard = copy
            .parts
            .iter()
            .any(|part| !matches!(part, Content::Text(_)))
            .then(|| ASSETS.lock());
        for (index, extension) in local {
            if let Content::Image { bytes, .. } = &copy.parts[index] {
                let path = Libraries::save_clipboard_asset(None, extension, bytes, current)?;
                copy.parts[index] = Content::Path(path);
            }
        }
        history.record_copy_at_if(&copy, time_ms, current)?;
        Ok(!copy.image_parts.is_empty())
    })
    .await
}
