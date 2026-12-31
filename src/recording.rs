use anyhow::{Result, bail, ensure};
use async_channel::{Receiver, Sender};
use async_io::Timer;
use futures_util::{
    FutureExt,
    future::{LocalBoxFuture, Shared},
    select_biased,
};
use std::{path::PathBuf, rc::Rc, time::Duration};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "macos")]
use macos::Recorder;
#[cfg(windows)]
use windows::Recorder;

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Options {
    pub fps: u32,
    pub show_cursor: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            fps: 30,
            show_cursor: true,
        }
    }
}

/// Physical pixels relative to the top-left of a single display.
/// H.264 requires positive, even output dimensions.
#[derive(Clone, Copy, Debug)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Region {
    fn check_bounds(self, width: u32, height: u32) -> Result<()> {
        ensure!(
            self.width <= width.saturating_sub(self.x)
                && self.height <= height.saturating_sub(self.y),
            "Recording region exceeds display bounds"
        );
        Ok(())
    }
}

pub(crate) const START_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

enum Event {
    Started,
    Stopping(Option<String>),
    Finished(Result<()>),
}

// Only a destination error can be retried at another path.
#[derive(Debug)]
pub struct CreateFile;

impl std::fmt::Display for CreateFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Could not create recording file")
    }
}

type Completion = Shared<LocalBoxFuture<'static, Result<Option<String>, String>>>;

#[must_use = "Poll finished from startup to process stream events and finalize the file"]
#[derive(Clone)]
pub struct Recording {
    recorder: Rc<Recorder>,
    events: Sender<Event>,
    completion: Completion,
}

/// Record silent H.264 directly to a new fragmented MP4 on a single display.
pub async fn start(
    display: u64,
    region: Region,
    path: PathBuf,
    options: Options,
) -> Result<Recording> {
    ensure!(
        region.width > 0
            && region.height > 0
            && region.width.is_multiple_of(2)
            && region.height.is_multiple_of(2),
        "Recording dimensions must be positive and even"
    );
    ensure!(options.fps > 0, "Recording frame rate must be positive");
    let (events, rx) = async_channel::unbounded();
    let start = async {
        let recorder = Recorder::start(display, region, path, options, events.clone()).await?;
        match rx.recv().await? {
            Event::Started => Ok(Rc::new(recorder)),
            Event::Stopping(Some(error)) => bail!(error),
            Event::Finished(Err(error)) => Err(error),
            _ => bail!("Recording ended before startup"),
        }
    };
    let recorder = select_biased! {
        started = start.fuse() => started?,
        _ = Timer::after(START_TIMEOUT).fuse() => bail!("Timed out waiting for the first recording frame"),
    };
    let completion = finish(recorder.clone(), rx)
        .map(|r| r.map_err(|e| format!("{e:#}")))
        .boxed_local()
        .shared();
    Ok(Recording {
        recorder,
        events,
        completion,
    })
}

impl Recording {
    pub fn stop(&self, reason: Option<String>) {
        let _ = self.events.try_send(Event::Stopping(reason));
        self.recorder.stop();
    }

    /// A stream interruption is a warning if the encoder still finalized the file.
    pub fn finished(&self) -> Completion {
        self.completion.clone()
    }
}

async fn finish(recorder: Rc<Recorder>, events: Receiver<Event>) -> Result<Option<String>> {
    #[cfg(target_os = "macos")]
    let updates = recorder.follow_exclusions().fuse();
    #[cfg(target_os = "macos")]
    futures_util::pin_mut!(updates);
    #[cfg(windows)]
    let mut updates = futures_util::future::pending::<()>();
    let mut deadline = Timer::never();
    let mut warning = None;
    loop {
        select_biased! {
            event = events.recv().fuse() => match event? {
                Event::Stopping(reason) => {
                    if !deadline.will_fire() {
                        deadline.set_after(STOP_TIMEOUT);
                    }
                    if reason.is_some() && warning.is_none() {
                        recorder.stop();
                        warning = reason;
                    }
                }
                Event::Finished(result) => return result.map(|_| warning),
                Event::Started => unreachable!(),
            },
            _ = (&mut deadline).fuse() => bail!("Recording file completion was not confirmed"),
            _ = updates => {}
        }
    }
}
