use crate::{platform::clipboard as native, preferences::Preferences};
use andthen_next::{Content, clipboard_history::CopyRecord};
use async_channel::{Receiver, Sender};
use gpui::{App, AppContext, FutureExt, Task};
use jiff::Timestamp;
use std::{sync::Arc, time::Duration};

pub(crate) type Preview = fn(u64, &[Content], &mut App);

pub(super) enum Activity {
    Flush(Sender<()>),
    Copy { time_ms: i64, change: CopyRecord },
}

/// The timer and Quick Paste share one reader so each copy is recorded once.
pub(super) fn listen(
    allowed: Arc<impl Fn(&str) -> bool + Send + Sync + 'static>,
    refresh: Receiver<Sender<()>>,
    queue: Sender<Activity>,
    preview: Preview,
    cx: &mut App,
) -> Task<()> {
    #[cfg(target_os = "macos")]
    let sources = native::Sources::observe();
    let mut previous = native::sequence();
    let mut pending = None;
    cx.spawn(async move |cx| {
        loop {
            let ms = cx.read_global::<Preferences, _>(|p, _| p.clipboard.poll_interval_ms);
            let interval = Duration::from_millis(ms.clamp(50, 1000));
            let done = match refresh
                .recv()
                .with_timeout(interval, cx.background_executor())
                .await
            {
                Ok(Ok(done)) => Some(done),
                Ok(Err(_)) => break,
                Err(_) => None,
            };
            let Some(sequence) = native::sequence() else {
                continue;
            };
            if previous != Some(sequence) {
                previous = Some(sequence);
                let own = cx.read_global::<super::recorder::Recorder, _>(|r, _| r.last_write.get());
                pending = if own == Some(sequence) {
                    None
                } else {
                    let time_ms = Timestamp::now().as_millisecond();
                    #[cfg(target_os = "macos")]
                    let source = sources.for_change(sequence);
                    #[cfg(windows)]
                    let source = cx.background_spawn(async { native::source() }).await;
                    Some((time_ms, source, 0u8))
                };
            }
            if let Some((time_ms, source, attempts)) = &mut pending {
                // Retry a slow provider on the next tick and when Quick Paste opens.
                // Don't poll unsupported or excluded content indefinitely.
                if *attempts >= 2 && done.is_none() {
                    continue;
                }
                *attempts = attempts.saturating_add(1);
                let Some(source) = source.clone() else {
                    continue;
                };
                let filter = allowed.clone();
                let change = cx
                    .background_spawn(
                        async move { native::read(sequence, filter.as_ref(), source) },
                    )
                    .await;
                let Some(change) = change else { continue };
                if !change.source.app.as_deref().is_some_and(&*allowed) {
                    continue;
                }
                let time_ms = *time_ms;
                pending = None;
                // Preview the filtered copy directly, even when history is off or a write fails.
                cx.update(|cx| preview(sequence, &change.parts, cx));
                if !cx.read_global::<Preferences, _>(|p, _| p.clipboard.enabled) {
                    continue;
                }
                let copy = Activity::Copy { time_ms, change };
                if queue.send(copy).await.is_err() {
                    break;
                }
            }
            // An unchanged clipboard can still have a pending history write.
            if let Some(done) = done
                && queue.send(Activity::Flush(done)).await.is_err()
            {
                break;
            }
        }
    })
}
