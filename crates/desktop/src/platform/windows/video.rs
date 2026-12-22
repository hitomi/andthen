//! Shared Windows decoder for a library player and any number of pins.
//! Keep frame delivery independent from the browser's projection, and drop
//! the previous texture as soon as the replacement is visible.
mod decoder;
pub(crate) mod library;
pub(super) use library::{close, supported};

use crate::library::label;
use andthen_application::recording::media::playback::{
    Action, File, Head, Job, Result, Sample, Ticket, timeout,
};
use decoder::{Command, Update};
use gpui::{prelude::*, *};
use std::{
    cell::Cell,
    rc::Rc,
    sync::{Arc, mpsc},
};

pub(crate) fn unavailable() -> &'static str {
    label(
        "无法播放视频，文件或解码器不可用。",
        "Can’t play this video. Check the file and codec.",
    )
}
fn changed() -> &'static str {
    label("视频已更换或无法读取。", "Video replaced or unavailable.")
}

pub(crate) struct Checked {
    pub ticket: Ticket,
    guard: Option<std::fs::File>,
}
pub(crate) struct Bound {
    pub file: File,
    _guard: std::fs::File,
}
impl Checked {
    fn bind(self) -> Result<Bound> {
        Ok(Bound {
            file: self.ticket.file()?,
            _guard: self.guard.ok_or_else(changed)?,
        })
    }
}
async fn inspect(job: Job, cx: &mut AsyncApp) -> Result<Checked> {
    use std::os::windows::fs::OpenOptionsExt;
    let reason = timeout(crate::english());
    let (tx, rx) = async_channel::bounded(1);
    let deadline = cx.background_executor().timer(job.remaining());
    let timeout_tx = tx.clone();
    let _timer = cx.background_executor().spawn(async move {
        deadline.await;
        let _ = timeout_tx.try_send(Err(reason));
    });
    // A disconnected volume must not exhaust GPUI's executor. No worker
    // owns a window or a write capability on timeout.
    std::thread::Builder::new()
        .name("AndThen video review".into())
        .spawn(move || {
            let mut guard = None;
            let ticket = job.inspect(|path, remaining, cover| {
                if remaining.is_zero() {
                    return None;
                }
                // FILE_SHARE_READ: retain this exact immutable file until the
                // decoder closes. Reject reparse points before media activation.
                let f = std::fs::OpenOptions::new()
                    .read(true)
                    .share_mode(1)
                    .custom_flags(0x00200000)
                    .open(path)
                    .ok()?;
                if !f.metadata().ok()?.is_file() {
                    return None;
                }
                guard = Some(f);
                super::recording::movie::probe(path, cover)
            });
            let _ = tx.try_send(ticket.map(|ticket| Checked { ticket, guard }));
        })
        .map_err(|_| unavailable())?;
    rx.recv().await.unwrap_or(Err(reason))
}
pub(crate) async fn check(job: Job, cx: &mut AsyncApp) -> Result<Bound> {
    inspect(job, cx).await?.bind()
}

pub(crate) struct Plane(Option<Arc<RenderImage>>);
impl Plane {
    pub(crate) fn frame(&self, radius: Pixels) -> Div {
        div()
            .size_full()
            .rounded(radius)
            .bg(black())
            .children(self.0.clone().map(|frame| {
                img(frame)
                    .size_full()
                    .rounded(radius)
                    .object_fit(ObjectFit::Contain)
            }))
    }
}
impl Render for Plane {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.frame(px(0.))
    }
}
struct Owner {
    sender: mpsc::Sender<Command>,
    plane: Entity<Plane>,
    last: Cell<Sample>,
    visible: Cell<bool>,
    frame_ready: Cell<bool>,
}
impl Drop for Owner {
    fn drop(&mut self) {
        let _ = self.sender.send(Command::Close);
    }
}
pub(crate) struct Engine(Rc<Owner>);
impl Engine {
    pub(crate) fn open(
        source: Bound,
        head: Head,
        autoplay: bool,
        cx: &mut AsyncApp,
        mut event: impl FnMut(Result<Sample>, &mut AsyncApp) + 'static,
    ) -> Result<Self> {
        let (sender, commands) = mpsc::channel();
        let (output, rx) = async_channel::bounded(3);
        let owner = Rc::new(Owner {
            sender: sender.clone(),
            plane: cx.update(|cx| {
                cx.new(|cx| {
                    cx.on_release(|plane: &mut Plane, cx| {
                        if let Some(old) = plane.0.take() {
                            cx.drop_image(old, None)
                        }
                    })
                    .detach();
                    Plane(None)
                })
            }),
            last: Default::default(),
            visible: Cell::new(true),
            frame_ready: Cell::new(false),
        });
        let weak = Rc::downgrade(&owner);
        std::thread::Builder::new()
            .name("AndThen video player".into())
            .spawn(move || {
                let request = decoder::Request {
                    head,
                    autoplay,
                    source,
                    commands,
                    sender,
                    output: output.clone(),
                };
                if decoder::play(request).is_err() {
                    let _ = output.send_blocking(Update::Failed);
                }
            })
            .map_err(|_| unavailable())?;
        cx.spawn(async move |cx| {
            while let Ok(update) = rx.recv().await {
                let Some(owner) = weak.upgrade() else { break };
                match update {
                    Update::Frame(image) => {
                        let frame = Arc::new(RenderImage::new([image::Frame::new(image)]));
                        owner.plane.update(cx, |view, cx| {
                            if let Some(old) = view.0.replace(frame) {
                                cx.drop_image(old, None)
                            }
                            cx.notify()
                        });
                        owner.frame_ready.set(true);
                    }
                    Update::State(sample) => {
                        owner.last.set(sample);
                        event(Ok(sample), cx)
                    }
                    Update::Failed => {
                        event(Err(unavailable()), cx);
                        break;
                    }
                }
            }
        })
        .detach();
        Ok(Self(owner))
    }
    pub(crate) fn frame_ready(&self) -> bool {
        self.0.frame_ready.get()
    }
    pub(crate) fn present(&self, visible: bool) {
        if self.0.visible.replace(visible) != visible {
            let _ = self.0.sender.send(Command::Visible(visible));
        }
    }
    pub(crate) fn control(&self, action: Action) {
        let _ = self.0.sender.send(Command::Control(action));
    }
    pub(crate) fn sample(&self) -> Sample {
        self.0.last.get()
    }
    pub(crate) fn plane(&self) -> Entity<Plane> {
        self.0.plane.clone()
    }
}

pub(crate) use library::plane;

#[cfg(test)]
mod tests {
    use super::{
        Bound, Head, Job,
        decoder::{Command, Request, Update, play},
        mpsc,
    };
    use crate::platform::recording::{
        movie::{Runtime, Sink, probe, review},
        source::Pixels,
    };
    use andthen_application::recording::output::Folder;
    use std::{fs, time::Duration};

    #[test]
    #[ignore = "Requires the native Windows Media Foundation H.264 codec and WinRT video playback"]
    fn synthetic_movie_round_trip_no_overwrite_and_decoder_frame() {
        let root = std::env::temp_dir().join(format!("AndThen-Windows-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let folder = Folder::inspect(root.clone()).unwrap();
        let path = root.join("测试文件.mp4");
        {
            let _runtime = Runtime::start().unwrap();
            let pixels = Pixels {
                width: 320,
                height: 240,
                bgra: [80, 140, 230, 255].repeat(320 * 240),
            };
            let sink = Sink::open(&folder, &path, &pixels, false).unwrap();
            for index in 0..30 {
                sink.append(&pixels, index * 333_333, 333_333).unwrap();
            }
            let proof = sink.finish().unwrap();
            assert!(review(&path, proof, false).is_some());
            let bytes = fs::read(&path).unwrap();
            assert!(!bytes.is_empty());
            assert!(Sink::open(&folder, &path, &pixels, false).is_none());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
        let job = Job::external(path.to_str().unwrap().into(), true);
        let file = job
            .inspect(|path, _, _| probe(path, true))
            .unwrap()
            .file()
            .unwrap();
        let source = Bound {
            file,
            _guard: fs::File::open(&path).unwrap(),
        };
        let (tx, commands) = mpsc::channel();
        let (output, rx) = async_channel::bounded(3);
        let request = Request {
            source,
            head: Head::default(),
            autoplay: true,
            commands,
            sender: tx.clone(),
            output,
        };
        let worker = std::thread::spawn(move || play(request));
        let deadline = std::time::Instant::now() + Duration::from_secs(12);
        loop {
            if let Ok(Update::Frame(frame)) = rx.try_recv() {
                assert_eq!(frame.dimensions(), (320, 240));
                break;
            }
            assert!(
                !worker.is_finished() && std::time::Instant::now() < deadline,
                "No video frame"
            );
            std::thread::sleep(Duration::from_millis(15));
        }
        tx.send(Command::Close).unwrap();
        worker.join().unwrap().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}
