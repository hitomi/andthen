use super::super::freeze;
use super::*;

use andthen_application::recording::{
    feed::{Failure, Feed, Settings},
    panel::{Scene, Screen, Window},
    register::take::{Span, Track, assess},
};
use std::ffi::{CStr, c_char, c_void};

#[repr(u8)]
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Op {
    Prepare,
    Construct,
    Start,
    Poll,
    UpdatePins,
    Stop,
    Review,
    Frame,
    Writing,
}
#[repr(C)]
pub(super) struct Request {
    action: Op,
    display_id: u32,
    settings: Settings,
    // Option<Box<T>> transfers a nullable owned pointer. A rejected Rust
    // dispatch drops both fields normally. Swift consumes each exactly once.
    feed: Option<Box<Feed>>,
    pub path: *const c_char,
    pub output: Option<Box<Destination>>,
    pub ticket: u64,
}
impl Request {
    pub(super) fn capture(action: Op, display_id: u32, feed: Feed) -> Self {
        Self {
            display_id,
            settings: feed.settings(),
            feed: Some(Box::new(feed)),
            ..Self::new(action)
        }
    }

    pub(super) fn new(action: Op) -> Self {
        Self {
            action,
            display_id: 0,
            settings: Settings::default(),
            feed: None,
            path: std::ptr::null(),
            output: None,
            ticket: 0,
        }
    }
}
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Ports {
    pub create: extern "C" fn(*mut Lease) -> *mut c_void,
    pub release: extern "C" fn(*mut c_void),
    pub perform: extern "C" fn(*mut c_void, Request),
    hevc: bool,
}
pub(super) unsafe fn borrow<'a, T>(ptr: *const T, n: usize) -> &'a [T] {
    if n == 0 || ptr.is_null() {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(ptr, n) }
    }
}
pub(super) unsafe fn text<'a>(ptr: *const c_char) -> &'a str {
    if ptr.is_null() {
        ""
    } else {
        unsafe { CStr::from_ptr(ptr) }.to_str().unwrap_or_default()
    }
}

thread_local! {static DEVICES:Cell<Option<Ports>>=const{Cell::new(None)};}
#[unsafe(no_mangle)]
extern "C" fn andthen_recorder_install(native: Ports) {
    DEVICES.set(Some(native));
}

pub(super) fn open() -> Option<Rc<Driver>> {
    let cx = app()?;
    if current().is_some() {
        return None;
    }
    let native = DEVICES.get()?;
    let layout = freeze::screens();
    let app = DesktopWorkspace::application()?;
    let session = app.recorder.open(None)?;
    // A callback reference addresses just this stream, even after retirement.
    let raw = Box::into_raw(Box::new(session.take.callback()));
    let context = (native.create)(raw);
    if context.is_null() {
        // SAFETY: creation failed without taking the lease.
        drop(unsafe { Box::from_raw(raw) });
        app.recorder.release(&session);
        return None;
    }

    Some(Driver::install(
        cx,
        session,
        Device {
            layout,
            native,
            context,
            previous: Default::default(),
            frozen: Default::default(),
            failure: Default::default(),
            tools: Default::default(),
            output: Default::default(),
        },
    ))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn andthen_recorder_failure(lease: &Lease, kind: u8, description: *const c_char) {
    let Some(d) = driver(lease) else {
        return;
    };
    // SAFETY: the native service lends this string for this synchronous call.
    let reason = unsafe { text(description) };
    d.failure(kind, reason);
}

impl Driver {
    pub(super) fn failure(self: &Rc<Self>, kind: u8, reason: &str) {
        self.device.failure.replace(Some((kind, reason.into())));
        if self.take.display() == Display::Preview {
            self.retire(Exit::Retry)
        } else {
            self.drive(Signal::SetupFailed, reason, 0)
        }
    }
}

impl Driver {
    pub(super) fn frozen_scene(self: &Rc<Self>, s: Rc<freeze::FrozenDesktop>) {
        let d = self;
        if d.device.layout != s.displays {
            return d.layout_failure();
        }
        let screens: Vec<_> = s
            .rasters
            .iter()
            .map(|r| Screen {
                frame: r.frame,
                scale: r.scale,
                width: r.width as u32,
                height: r.height as u32,
                valid: true,
            })
            .collect();
        let Some(primary) = screens.first() else {
            return d.failure(0, Failure::Missing.message(crate::english()));
        };
        let mut owners: std::collections::HashMap<_, _> =
            crate::capture::stage::live_windows(primary.frame.top())
                .into_iter()
                .filter(|w| !w.4)
                .map(|(id, pid, _, name, _)| (id, (pid, name)))
                .collect();
        let windows = s
            .windows
            .iter()
            .filter(|w| !w.4)
            .filter_map(|w| {
                let (owner, name) = owners.remove(&w.0)?;
                Some(Window {
                    id: w.0,
                    frame: w.2,
                    captured: (w.1 > 0).then_some(w.1),
                    owner,
                    name: if name.is_empty() {
                        label("窗口", "Window").into()
                    } else {
                        name
                    },
                })
            })
            .collect();
        if !d.bound() {
            return;
        }
        let handoff = d.target();
        let scene = Scene {
            screens,
            windows,
            cursor: super::super::pin_panel::mouse(),
            inherit: handoff.map(|h| (h.bounds, h.window)),
            pins_available: s.pins_available(),
            hevc: d.device.native.hevc,
        };
        d.device.frozen.replace(Some(s));
        if let Err(issue) = d.show_scene(scene, handoff.is_some()) {
            d.failure(0, issue.message(crate::english()))
        }
    }
    fn show_scene(&self, scene: Scene, inherited: bool) -> Result<(), Failure> {
        let mut panel = Panel::new(scene).map_err(|code| match code {
            1 => Failure::Missing,
            2 => Failure::Area,
            _ => Failure::Target,
        })?;
        panel.microphone(microphone());
        let plan = if inherited {
            Some(panel.plan().ok_or(Failure::Target)?)
        } else {
            None
        };
        self.panel.replace(Some(panel));
        if !self.show(plan, false) {
            return Err(Failure::Target);
        }
        Ok(())
    }
    pub(super) fn present_current(&self) {
        match self.take.display() {
            Display::Preview if self.ready.get() => self.focus(),
            Display::Preview => {
                toast(label("正在准备录屏预览，请稍候。", "Preparing recording preview…").into())
            }
            state if state.saving() => toast(
                label(
                    "正在保存上一段录屏，请稍候。",
                    "Saving the previous recording…",
                )
                .into(),
            ),
            _ => toast(
                label(
                    "录制正在进行，请在录屏工具条或菜单栏停止。",
                    "A recording is in progress. Stop it from the toolbar or menu bar.",
                )
                .into(),
            ),
        }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn andthen_recorder_event(
    lease: &Lease,
    device: *mut c_void,
    signal: u8,
    message: *const c_char,
) {
    let Some(s) = Signal::from_device(signal) else {
        return;
    };
    if let Some(d) = driver(lease) {
        if s == Signal::Unverified {
            d.review_failed(true)
        } else {
            d.drive(s, unsafe { text(message) }, 0)
        }
        return;
    }
    // A late successful start after timeout still owns its original stream.
    // The callback lends that exact device until this stack frame returns.
    if matches!(s, Signal::Started | Signal::StreamEnded)
        && lease
            .run(s, Evidence::default(), "", "", 0, crate::english())
            .stop
        && !device.is_null()
        && let Some(port) = DEVICES.get()
    {
        (port.perform)(device, Request::new(Op::Stop))
    }
}
#[repr(C)]
struct Reviewed {
    cover: *const c_void,
    video: Span,
    tracks: *const Track,
    count: usize,
    loaded: bool,
}

#[unsafe(no_mangle)]
unsafe extern "C" fn andthen_recording_playable(lease: &Lease, review: Reviewed) {
    let Some(d) = driver(lease) else { return };
    let Some(output) = d.device.output.borrow().clone().filter(|o| d.checking(o)) else {
        return;
    };
    // AVFoundation lends the CGImage and track array for this callback.
    // Retain only the immutable frame for background encoding.
    if review.cover.is_null()
        || review.count > isize::MAX as usize / size_of::<Track>()
        || (review.count != 0 && review.tracks.is_null())
    {
        return d.review_failed(true);
    }
    let Some(cover) = (unsafe { super::frame::Frame::retain(review.cover) }) else {
        return d.review_failed(true);
    };
    let tracks = if review.count == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(review.tracks, review.count) }
    };
    let sound = assess(review.video, review.loaded, tracks);
    let Some(app) = app() else {
        return d.retire(Exit::Return);
    };
    let weak = Rc::downgrade(&d);
    app.spawn(async move |cx| {
        let source = output.clone();
        let movie = cx
            .background_executor()
            .spawn(async move { source.decoded(cover.png().unwrap_or_default()) })
            .await;
        let Some(d) = weak.upgrade().filter(|d| d.checking(&output)) else {
            return;
        };
        let Some(movie) = movie else {
            return d.review_failed(true);
        };
        d.register(movie, sound);
    })
    .detach()
}
