//! WGC capture handles, Media Foundation receipts and Win32 surfaces.
//! The same foreground recorder as macOS owns the take and the toolbar.
mod audio;
pub(super) mod movie;
pub(super) mod source;
mod windows;
mod worker;
pub(crate) use crate::recorder::driver::{busy, inherit, shortcut, stop};
use crate::{
    library::label,
    overlay,
    recorder::driver::{
        Driver, current,
        still::{acquired, complete},
        toast,
    },
};
use andthen_application::{
    capture::scene::{Lease as Capture, RecordingTarget, movie::Issue},
    recording::{
        control::Display,
        driver::Exit,
        output::Folder,
        panel::{Intent, Panel, Snapshot, Surface as PanelSurface},
        run::{Evidence, Signal},
        snapshot::Input,
    },
    workspace::DesktopWorkspace,
};
use andthen_core::recording::draft::Plan;
use gpui::AsyncApp;
use source::Source;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
pub(crate) use windows::ready;
pub(super) use worker::sample as still;
use worker::{Control, Progress};

thread_local! {static APP:std::cell::OnceCell<AsyncApp>=const{std::cell::OnceCell::new()};}
pub(crate) fn app() -> Option<AsyncApp> {
    APP.with(|a| a.get().cloned())
}
pub(crate) fn device_busy() -> bool {
    worker::Permit::busy()
}
pub(super) fn install(cx: &AsyncApp) {
    APP.with(|a| {
        let _ = a.set(cx.clone());
    });
}
fn failed() -> String {
    label(
        "无法录制。请检查屏幕采集支持、录制目标和保存位置。",
        "Couldn’t record. Check capture support, the target and output folder.",
    )
    .into()
}

pub(crate) const NOTIFY_SAVED: Option<fn(&str)> = None;
pub(crate) struct Device {
    fault: RefCell<Option<String>>,
    result: RefCell<Option<async_channel::Receiver<worker::Reviewed>>>,
    monitors: Vec<Source>,
    inherited: Option<(andthen_core::Rect, bool)>,
    chooser: u64,
    border: Cell<u64>,
    surface: windows::Surface,
    source: Cell<Option<Source>>,
    options: Cell<andthen_core::recording::draft::Options>,
    permission: Cell<u64>,
    output: RefCell<Option<(Folder, std::path::PathBuf)>>,
    generation: Cell<u64>,
    previewing: Cell<bool>,
    start: Cell<Option<Instant>>,
    control: Arc<Control>,
}

pub(crate) fn from_scene(scene: &Capture, target: RecordingTarget) -> Result<Rc<Driver>, Issue> {
    let target = super::freeze::record_target(scene, target).ok_or(Issue::Missing)?;
    create(Some(target))
}
pub(super) fn open() -> bool {
    if let Some(d) = current() {
        d.device.surface.focus();
        return true;
    }
    if worker::Permit::busy() {
        toast(
            label(
                "上一次录制仍在结束，请稍后再试。",
                "The previous recording is still finishing. Try again shortly.",
            )
            .into(),
        );
        return false;
    }

    match create(None) {
        Ok(d) => d.show_chooser(),
        Err(_) => {
            toast(failed());
            false
        }
    }
}

fn create(target: Option<(andthen_core::Rect, Option<(u32, i32)>)>) -> Result<Rc<Driver>, Issue> {
    let workspace = DesktopWorkspace::application().ok_or(Issue::Inactive)?;
    let cx = app().ok_or(Issue::Inactive)?;
    let (mut scene, monitors) = source::scene().ok_or(Issue::Missing)?;
    scene.inherit = target;
    let panel = Panel::new(scene).map_err(|_| Issue::Missing)?;
    let session = workspace.recorder.open(Some(panel)).ok_or(Issue::Busy)?;
    let chooser = overlay::reserve();
    let d = Driver::install(
        cx,
        session,
        Device {
            fault: Default::default(),
            result: Default::default(),
            monitors,
            inherited: target.map(|(bounds, id)| (bounds, id.is_some())),
            chooser,
            border: Cell::new(0),
            surface: Default::default(),
            source: Default::default(),
            options: Default::default(),
            permission: Default::default(),
            output: Default::default(),
            generation: Default::default(),
            previewing: Default::default(),
            start: Default::default(),
            control: Default::default(),
        },
    );
    d.token.set(chooser);
    Ok(d)
}
impl Driver {
    pub(crate) fn preview_scene(self: &Rc<Self>, _: &Capture) {
        self.show_chooser();
    }
    fn open_border(&self) -> bool {
        let token = self.device.border.get();
        if token != 0 {
            overlay::refresh(token);
            return true;
        }
        let token = overlay::reserve();
        self.device.border.set(token);
        overlay::recording(token, false, 200., 200.)
    }
    fn show_chooser(self: &Rc<Self>) -> bool {
        let chooser = self.device.chooser;
        let target = self.device.inherited;
        let (width, height) = if target.is_some() {
            (540., 68.)
        } else {
            (680., 505.)
        };
        if (target.is_some() && !self.open_border())
            || !overlay::recording(chooser, target.is_none(), width, height)
        {
            self.fail();
            return false;
        }
        true
    }
}
pub(crate) const ISOLATED_WINDOWS: bool = true;
pub(crate) fn border(token: u64) -> Option<Snapshot> {
    let d = current()?;
    (token != 0 && token == d.device.border.get()).then(|| Snapshot {
        surface: PanelSurface::Outline {
            live: d.token.get() != d.device.chooser,
        },
        ..Default::default()
    })
}
pub(crate) fn allow_close(token: u64) -> bool {
    if let Some(d) = current()
        && (token == d.token.get() || token == d.device.border.get())
        && d.take.display() != Display::Preview
    {
        if d.take.display().can_stop() {
            d.later(0, |d| d.drive(Signal::Stop, "", 0))
        }
        return false;
    }
    true
}
pub(crate) fn closed(token: u64) {
    if let Some(d) = current()
        && (token == d.token.get() || token == d.device.border.get())
    {
        d.later(0, |_| stop())
    }
}
impl Driver {
    pub(crate) fn dispose(&self) {
        self.device.control.stop();
        for id in [
            self.device.chooser,
            self.token.get(),
            self.device.border.get(),
        ] {
            if id != 0 {
                overlay::close(id)
            }
        }
    }
    pub(crate) fn show_error(&self) {
        if let Some(message) = self.device.fault.take() {
            toast(message)
        }
    }
    fn fail(&self) {
        toast(failed());
        self.retire(Exit::Return)
    }
    pub(crate) fn bitmap(self: &Rc<Self>) {
        let generation = self.device.generation.get().wrapping_add(1);
        self.device.generation.set(generation);
        let Some((display, pins)) = self.panel.borrow().as_ref().and_then(Panel::bitmap) else {
            return;
        };
        if self.device.previewing.replace(true) {
            return;
        }
        let source = self.device.monitors[display];
        let guard = match super::pin_visibility::Scope::acquire(pins) {
            Ok(scope) => scope,
            Err(message) => {
                self.retire(Exit::Return);
                return toast(message.into());
            }
        };
        let weak = Rc::downgrade(self);
        self.cx
            .spawn(async move |cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { worker::sample(source) })
                    .await;
                drop(guard);
                let Some(d) = weak
                    .upgrade()
                    .filter(|d| d.bound() && d.token.get() == d.device.chooser)
                else {
                    return;
                };
                d.device.previewing.set(false);
                if d.device.generation.get() != generation {
                    return d.bitmap();
                }
                let Some(p) = result.and_then(Arc::into_inner) else {
                    d.fail();
                    return;
                };
                let mut bgra = p.bgra;
                for pixel in bgra.as_chunks_mut::<4>().0 {
                    pixel[3] = 255
                }
                if let Some(image) = image::RgbaImage::from_raw(p.width, p.height, bgra) {
                    crate::raster::put(
                        d.device.chooser,
                        0,
                        Arc::new(gpui::RenderImage::new([image::Frame::new(image)])),
                    );
                    d.new_frame.set(true);
                    d.refresh()
                }
            })
            .detach()
    }
    pub(crate) fn microphone(self: &Rc<Self>, settings: bool) {
        let ticket = self.device.permission.get().wrapping_add(1);
        self.device.permission.set(ticket);
        let weak = Rc::downgrade(self);
        self.cx
            .spawn(async move |cx| {
                let active = || {
                    weak.upgrade().filter(|d| {
                        d.bound()
                            && d.device.permission.get() == ticket
                            && d.take.display() == Display::Preview
                    })
                };
                if settings && active().is_some() {
                    cx.update(|cx| cx.open_url("ms-settings:privacy-microphone"));
                }
                for _ in 0..60 {
                    if settings {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                    }
                    if active().is_none() {
                        return;
                    }
                    let status = cx
                        .background_executor()
                        .spawn(async { audio::probe() })
                        .await;
                    let Some(d) = active() else {
                        return;
                    };
                    if settings && status == Err(audio::Issue::Denied) {
                        continue;
                    }
                    // A permission change only clears the blocked state. It must
                    // never opt a recording into microphone input on its own.
                    let update = match status {
                        Ok(()) if settings => 1,
                        Ok(()) => 6,
                        Err(audio::Issue::Denied) => 7,
                        Err(issue) => {
                            toast(issue.message().into());
                            if settings { 1 } else { 8 }
                        }
                    };
                    if let Some(panel) = d.panel.borrow_mut().as_mut() {
                        panel.microphone(update);
                    }
                    d.refresh();
                    break;
                }
            })
            .detach();
    }

    pub(crate) fn admit(&self, op: Intent) -> bool {
        // The chooser is disabled while a native modal picker owns the thread.
        !matches!(op, Intent::Toggle | Intent::Snapshot) || self.device.surface.enabled()
    }
    fn selected(&self, plan: Plan) -> Option<Source> {
        let display = self.panel.borrow().as_ref()?.display();
        self.device.monitors.get(display)?.select(plan)
    }
    pub(crate) fn preflight(&self) -> bool {
        // Re-resolve the selected HWND and process against the frozen scene.
        let target = self.panel.borrow().as_ref().and_then(Panel::plan);
        if target.is_some_and(|plan| self.selected(plan).is_none()) {
            self.fail();
            return false;
        }
        true
    }
    pub(crate) fn prepare(&self, plan: Plan, dir: Folder, path: std::path::PathBuf) -> bool {
        let Some(source) = self.selected(plan) else {
            self.fail();
            return false;
        };
        self.device.output.replace(Some((dir, path)));
        self.device.source.set(Some(source));
        self.device.options.set(plan.options);
        true
    }
    pub(crate) fn await_controls(&self) {
        self.token.set(overlay::reserve());
        if !self.open_border() || !overlay::recording(self.token.get(), false, 330., 52.) {
            self.fail()
        }
    }
    pub(crate) fn construct(self: &Rc<Self>) {
        // WGC creates its COM objects on the worker, after both windows
        // confirmed display affinity. Never create a second stream here.
        self.drive(Signal::Constructed, "", 0)
    }
    pub(crate) fn evidence(&self) -> Evidence {
        let begin = self.device.start.get();
        Evidence {
            writer: begin.is_some(),
            seconds: begin.map_or(0., |t| t.elapsed().as_secs_f64()),
            retry: self.device.fault.borrow().is_some(),
            ..Default::default()
        }
    }
    pub(crate) fn stop_stream(&self) {
        self.device.control.stop()
    }
    pub(crate) fn finish_stream(&self) {
        // Also interrupt a WGC session waiting for its initial frame.
        self.device.control.stop()
    }
    pub(crate) fn start_stream(self: &Rc<Self>) {
        let Some((dir, path)) = self.device.output.take() else {
            return self.fail();
        };
        let Some(source) = self.device.source.get() else {
            return self.fail();
        };

        let (tx, rx) = async_channel::unbounded();
        let control = self.device.control.clone();
        let weak = Rc::downgrade(self);
        let options = self.device.options.get();
        let Some(permit) = worker::Permit::acquire() else {
            return self.fail();
        };
        let visibility = match source.visibility() {
            Ok(scope) => scope.map(|lease| lease.until_worker_returns(&self.cx)),
            Err(message) => {
                self.retire(Exit::Return);
                return toast(message.into());
            }
        };
        let worker = std::thread::Builder::new()
            .name("AndThen screen capture".into())
            .spawn(move || {
                let _visibility = visibility;
                worker::record(permit, source, options, dir, path, control, tx)
            });
        if worker.is_err() {
            return self.fail();
        }
        self.cx
            .spawn(async move |_| {
                loop {
                    let progress = rx.recv().await;
                    let Some(d) = weak.upgrade().filter(|d| d.bound()) else {
                        return;
                    };
                    match progress {
                        Ok(Progress::Started(start)) => {
                            d.device.start.set(Some(start));

                            d.drive(Signal::Started, "", 0);
                        }
                        Ok(Progress::Setup(issue)) => {
                            let reason = if issue == audio::Issue::Cancelled {
                                ""
                            } else {
                                issue.message()
                            };
                            d.setup_failed(reason);
                            break;
                        }
                        Ok(Progress::Lost(issue)) => {
                            d.drive(
                                Signal::TargetLost,
                                issue.map(audio::Issue::message).unwrap_or_else(|| {
                                    label(
                                        "录制目标或编码器已不可用。",
                                        "Recording target or encoder unavailable.",
                                    )
                                }),
                                0,
                            );
                        }
                        Ok(Progress::Finished(result)) => {
                            d.device.result.replace(Some(result));
                            d.drive(Signal::WriterFinished, "", 0);
                            break;
                        }
                        Err(_) => {
                            if d.device.start.get().is_some() {
                                d.drive(Signal::WriterFailed, &failed(), 0);
                            } else {
                                d.setup_failed(&failed());
                            }
                            break;
                        }
                    }
                }
            })
            .detach()
    }
    fn setup_failed(self: &Rc<Self>, reason: &str) {
        if !reason.is_empty() {
            self.device.fault.replace(Some(reason.to_owned()));
        }
        self.drive(Signal::SetupFailed, reason, 0)
    }
    pub(crate) fn review(self: &Rc<Self>) {
        let Some(rx) = self.device.result.take() else {
            return self.review_failed(false);
        };
        let weak = Rc::downgrade(self);
        self.cx
            .spawn(async move |_| {
                let result = rx.recv().await;
                let Some(d) = weak
                    .upgrade()
                    .filter(|d| d.bound() && d.take.display() == Display::Checking)
                else {
                    return;
                };
                let Ok(Some((movie, audio))) = result else {
                    return d.review_failed(false);
                };
                d.register(*movie, audio);
            })
            .detach()
    }
    pub(crate) fn sample(self: &Rc<Self>) {
        if let Some(src) = self.device.source.get() {
            let Some(bounds) = src.current() else {
                return self.drive(
                    Signal::TargetLost,
                    label("录制目标已不可用。", "Recording target unavailable."),
                    0,
                );
            };
            self.device.surface.position(bounds);
        }
        self.drive(Signal::Sample, "", 0)
    }
    pub(crate) fn acquire_still(&self, plan: Plan, ticket: u64) {
        let source = self.selected(plan);
        let live = self.device.start.get().is_some();
        let visibility = if !live && let Some(source) = source {
            match source.visibility() {
                Ok(scope) => scope.map(|lease| lease.until_worker_returns(&self.cx)),
                Err(message) => {
                    return complete(ticket, Input::Error, message);
                }
            }
        } else {
            None
        };
        let image = self.device.control.frame();

        self.cx
            .spawn(async move |cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let _visibility = visibility;
                        if live {
                            image
                        } else {
                            source.and_then(worker::sample)
                        }
                    })
                    .await;
                if let Some(frame) = result {
                    acquired(ticket, move || frame.still())
                } else {
                    complete(
                        ticket,
                        Input::Error,
                        label("无法获取画面。", "Frame unavailable."),
                    )
                }
            })
            .detach()
    }
}

#[cfg(feature = "editor-probe")]
pub(crate) async fn exercise_outline(cx: &AsyncApp) {
    use crate::capture::host::interaction::until;
    use andthen_core::{Rect, recording::controls::andthen_recording_outline};
    use windows_sys::Win32::{
        Foundation::{POINT, RECT},
        UI::WindowsAndMessaging::*,
    };
    install(cx);
    let area = super::pin_panel::drawing_displays()[0].0;
    let area = Rect::new(
        area.x * super::pin_panel::scale(),
        area.y * super::pin_panel::scale(),
        area.width * super::pin_panel::scale(),
        area.height * super::pin_panel::scale(),
    );
    let target = Rect::new(area.x + 80., area.y + 120., 480., 256.);
    let d = create(Some((target, None))).ok().unwrap();
    assert!(d.show_chooser());
    let token = d.device.border.get();
    let expected = andthen_recording_outline(target, area);
    until(cx, "recording preview outline", || {
        cx.update(|cx| overlay::probe_viewport(token, cx))
            .is_some_and(|size| {
                let scale = super::pin_panel::scale();
                (f64::from(f32::from(size.width)) * scale - expected.width).abs() < 1.
                    && (f64::from(f32::from(size.height)) * scale - expected.height).abs() < 1.
            })
    })
    .await;
    assert!(matches!(
        border(token).unwrap().surface,
        PanelSurface::Outline { live: false }
    ));
    let hwnd = d.device.surface.border.get();
    // SAFETY: this is the test driver's own GPUI preview window.
    unsafe {
        let mut rect = RECT::default();
        assert_ne!(IsWindowVisible(hwnd), 0);
        assert_ne!(GetWindowRect(hwnd, &mut rect), 0);
        assert_eq!(
            (rect.left, rect.top),
            (expected.x as i32, -expected.top() as i32)
        );
        let mut affinity = 0;
        assert_ne!(GetWindowDisplayAffinity(hwnd, &mut affinity), 0);
        assert_eq!(affinity, WDA_EXCLUDEFROMCAPTURE);
        assert_ne!(
            WindowFromPoint(POINT {
                x: rect.left + 1,
                y: rect.top + 30
            }),
            hwnd
        );
        let flags = WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED;
        assert_eq!(GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & flags, flags);
    }
    stop();
    until(cx, "recording preview dismissed", || {
        overlay::probe_window(token).is_none() && overlay::probe_window(d.device.chooser).is_none()
    })
    .await;
}
