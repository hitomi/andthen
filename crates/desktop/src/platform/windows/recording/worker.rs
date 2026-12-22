use super::{
    audio::{Inputs, Issue},
    movie,
    source::{FrameSource, Pixels, Source},
};
use andthen_application::recording::{
    output::Folder,
    register::take::{Audio, Verified},
};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::RecvTimeoutError,
    },
    time::{Duration, Instant},
};

pub type Reviewed = Option<(Box<Verified>, Audio)>;
pub enum Progress {
    Started(Instant),
    Lost(Option<Issue>),
    Setup(Issue),
    Finished(async_channel::Receiver<Reviewed>),
}
#[derive(Default)]
pub struct Control {
    stop: OnceLock<Instant>,
    latest: Mutex<Option<Arc<Pixels>>>,
}
impl Control {
    pub fn stop(&self) {
        self.stop.get_or_init(Instant::now);
    }
    pub fn stopped(&self) -> bool {
        self.stop.get().is_some()
    }
    pub fn elapsed(&self, start: Instant) -> i64 {
        let end = self.stop.get().copied().unwrap_or_else(Instant::now);
        (end.saturating_duration_since(start).as_nanos() / 100) as i64
    }
    pub fn frame(&self) -> Option<Arc<Pixels>> {
        self.latest.lock().ok()?.clone()
    }
}
// Keep the quit and re-entry guard alive through device cleanup and sink
// finalization, even if a UI deadline has already retired this capture.
static ACTIVE: AtomicBool = AtomicBool::new(false);
pub struct Permit(());
impl Permit {
    pub fn acquire() -> Option<Self> {
        ACTIVE
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(()))
    }
    pub fn busy() -> bool {
        ACTIVE.load(Ordering::Acquire)
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        ACTIVE.store(false, Ordering::Release);
    }
}
pub fn sample(source: Source) -> Option<Arc<Pixels>> {
    let frames = FrameSource::open(source)?;
    let frame = frames.rx.recv_timeout(Duration::from_secs(4)).ok()?;
    source.current()?;
    Some(frame)
}

// Backpressure never queues another bitmap behind the pending frame. The
// clock uses elapsed time, so a stationary desktop or encoder stall cannot
// turn a minute of recording into a few seconds of playback.
pub fn record(
    _permit: Permit,
    source: Source,
    options: andthen_core::recording::draft::Options,
    dir: Folder,
    path: PathBuf,
    control: Arc<Control>,
    tx: async_channel::Sender<Progress>,
) -> Option<()> {
    let setup = |issue| {
        let _ = tx.try_send(Progress::Setup(issue));
        None
    };
    if control.stopped() {
        return setup(Issue::Cancelled);
    }
    let _com = movie::Runtime::start()?;
    let frames = FrameSource::open(source)?;
    let deadline = Instant::now() + Duration::from_secs(6);
    let initial = loop {
        if control.stopped() {
            return setup(Issue::Cancelled);
        }
        match frames.rx.recv_timeout(Duration::from_millis(50)) {
            Ok(frame) => break frame,
            Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => continue,
            Err(_) => return None,
        }
    };
    source.current()?;
    let audio = match Inputs::prepare(options, control.clone()) {
        Ok(stream) => stream,
        Err(issue) => return setup(issue),
    };
    if control.stopped() {
        return setup(Issue::Cancelled);
    }
    let audible = audio.is_some();
    let Some(writer) = movie::Sink::open(&dir, &path, &initial, audible) else {
        if audible {
            return setup(Issue::Encoder);
        }
        return None;
    };
    if control.stopped() {
        return setup(Issue::Cancelled);
    }
    source.current()?;
    let mut audio = audio;
    let start = match &mut audio {
        Some(session) => match session.start() {
            Ok(start) => start,
            Err(issue) => return setup(issue),
        },
        None => Instant::now(),
    };
    let elapsed = || control.elapsed(start);
    let mut last = initial;
    let mut stamp = 0;
    control.latest.lock().ok()?.replace(last.clone());
    let _ = tx.try_send(Progress::Started(start));
    let mut probe = Instant::now();
    let mut sound_fault = None;
    while !control.stopped() {
        if let Some(session) = &audio
            && let Err(issue) = session.drain(&writer)
        {
            sound_fault = Some(issue);
            break;
        }
        if probe.elapsed() >= Duration::from_millis(250) {
            if frames.ended() || source.current().is_none() {
                let _ = tx.try_send(Progress::Lost(None));
                break;
            }
            probe = Instant::now()
        }
        // When audio is enabled, advance the video track on a static
        // desktop as well. Don't let a throttled muxer wait on the other input.
        let (wait, refresh) = if audible {
            (20, 1_000_000)
        } else {
            (65, 10_000_000)
        };
        let next = match frames.rx.recv_timeout(Duration::from_millis(wait)) {
            Ok(frame) => frame,
            Err(RecvTimeoutError::Timeout) if elapsed() - stamp < refresh => continue,
            Err(RecvTimeoutError::Timeout) => last.clone(),
            Err(RecvTimeoutError::Disconnected) => {
                let _ = tx.try_send(Progress::Lost(None));
                break;
            }
        };
        let now = elapsed().max(stamp + 1);
        if writer.append(&last, stamp, now - stamp).is_err() {
            let _ = tx.try_send(Progress::Lost(None));
            break;
        }
        stamp = now;
        control.latest.lock().ok()?.replace(next.clone());
        frames.recycle(std::mem::replace(&mut last, next));
    }
    control.stop();
    let end = elapsed().max(stamp + 1).max(333_333);
    let mixed = audio.and_then(|session| match session.finish(&writer) {
        Ok(inputs) => Some(inputs),
        Err(issue) => {
            sound_fault.get_or_insert(issue);
            None
        }
    });
    if let Some(issue) = sound_fault {
        let _ = tx.try_send(Progress::Lost(Some(issue)));
    }
    drop(frames);
    let witness = if writer.append(&last, stamp, end - stamp).is_ok() {
        writer.finish()
    } else {
        let _ = writer.finish();
        None
    };
    let (review, rx) = async_channel::bounded(1);
    tx.try_send(Progress::Finished(rx)).ok()?;
    let movie = witness.and_then(|file| movie::review(&path, file, sound_fault.is_some()));
    let _ = review.try_send(movie.map(|(file, audio)| {
        let audio = match mixed {
            Some(inputs) => audio.with_mix(inputs),
            None => audio,
        };
        (Box::new(file), audio)
    }));
    Some(())
}

#[cfg(test)]
#[test]
fn muted_and_cancelled_takes_open_no_audio_clients_and_drop_the_exclusive_permit() {
    use andthen_core::recording::draft::Options;
    let permit = Permit::acquire().unwrap();
    assert!(Permit::acquire().is_none());
    let control = Arc::new(Control::default());
    assert!(
        Inputs::prepare(Options::default(), control.clone())
            .unwrap()
            .is_none()
    );
    let start = Instant::now();
    control.stop();
    let elapsed = control.elapsed(start);
    let requested = Options {
        system: true,
        microphone: true,
        ..Default::default()
    };
    assert!(matches!(
        Inputs::prepare(requested, control.clone()),
        Err(Issue::Cancelled)
    ));
    assert_eq!(control.elapsed(start), elapsed);
    drop(permit);
    assert!(Permit::acquire().is_some());
}
