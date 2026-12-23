//! Foreground executor shared by the chooser, shortcut and system menu. A
//! single weakly addressed owner receives every callback for the active take.
pub(crate) mod still;
use crate::{
    capture::stage,
    library::label,
    overlay,
    platform::{
        freeze,
        recording::{self, Device},
    },
    recording_output::{check, movie_path},
};
use andthen_application::{
    capture::scene::{
        Lease as Capture,
        movie::{Issue, Loan},
    },
    recording::{
        control::Display,
        driver::{Deadline, Exit, Foreground},
        panel::{Effect, Intent, Mode, Snapshot},
        register::take::{Audio, Registration, Verified},
        run::{Job, Signal},
    },
    workspace::{DesktopWorkspace, events::Event as WorkspaceEvent},
};
use andthen_core::recording::draft::Plan;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};
use still::pending_snapshots;

pub(crate) struct Driver {
    pub(crate) device: Device,
    pub(crate) cx: gpui::AsyncApp,
    pub(crate) token: Cell<u64>,
    pub(crate) new_frame: Cell<bool>,
    pub(crate) ready: Cell<bool>,
    session: Rc<Foreground>,
    feedback: Cell<u64>,
}
impl std::ops::Deref for Driver {
    type Target = Foreground;
    fn deref(&self) -> &Foreground {
        &self.session
    }
}

thread_local! { static DRIVER:RefCell<Option<Rc<Driver>>> = const {RefCell::new(None)}; }

pub(crate) fn current() -> Option<Rc<Driver>> {
    DRIVER.with_borrow(Clone::clone)
}
pub(crate) fn bar(token: u64) -> Option<Rc<Driver>> {
    current().filter(|d| token != 0 && d.token.get() == token)
}
pub(crate) fn later(ms: u64, run: impl FnOnce() + 'static) {
    let Some(app) = recording::app() else { return };
    app.spawn(async move |cx| {
        if ms != 0 {
            cx.background_executor()
                .timer(Duration::from_millis(ms))
                .await
        }
        run();
    })
    .detach()
}
pub(crate) fn toast(text: String) {
    if let Some(app) = recording::app() {
        app.spawn(async move |cx| cx.update(|cx| crate::feedback::show(text, cx)))
            .detach()
    }
}
pub(crate) fn busy() -> bool {
    current().is_some() || pending_snapshots() || recording::device_busy()
}
pub(crate) fn projection(token: u64) -> Option<Snapshot> {
    let Some(d) = bar(token) else {
        return recording::border(token);
    };
    let mut view = d
        .panel
        .borrow()
        .as_ref()?
        .snapshot(d.take.display(), crate::english());
    view.new_frame = d.new_frame.replace(false);
    if recording::ISOLATED_WINDOWS && view.mode == Mode::Window {
        view.pins = false
    }
    Some(view)
}

pub(crate) fn send(token: u64, op: Intent) {
    // Never close a native surface from inside its input callback.
    if let Some(d) = bar(token) {
        d.later(0, move |d| {
            if d.token.get() == token {
                d.input(op)
            }
        })
    }
}
pub(crate) fn recover(token: u64, version: u64, retry: bool) {
    if let Some(d) = bar(token) {
        d.later(0, move |d| {
            if d.token.get() != token {
                return;
            }
            let Some(failed) = d.resolve(version) else {
                return;
            };
            let failed = if retry {
                match failed.retry() {
                    Ok(task) => return d.submit(task),
                    Err(failed) => failed,
                }
            } else {
                failed
            };
            failed.finish();
            d.retire(Exit::Return);
        })
    }
}
pub(crate) fn bar_closed(token: u64) {
    if let Some(d) = bar(token)
        && let Some((version, _)) = d.recovery()
    {
        recover(token, version, false)
    }
}
pub(crate) fn shortcut(op: Intent) -> bool {
    let Some(d) = current() else { return false };
    send(d.token.get(), op);
    true
}
pub(crate) fn stop() {
    if let Some(d) = current() {
        if d.take.display() == Display::Preview {
            d.retire(Exit::Return)
        } else {
            d.drive(Signal::Stop, "", 0)
        }
    }
}
fn reject(scene: &Capture, issue: Issue) {
    let message = match issue {
        Issue::Inactive => return,
        Issue::Layout => {
            freeze::layout_changed();
            return;
        }
        Issue::Selection => label(
            "请先框选区域或单击选中窗口。",
            "Select an area or click a window first.",
        ),
        Issue::Composition => label("请先完成当前标注。", "Finish the current annotation first."),
        Issue::Reference => label(
            "贴窗不能作为独立录制窗口，请拖动框选区域。",
            "A pin cannot be recorded as a window. Select an area instead.",
        ),
        Issue::Missing => label(
            "窗口已关闭、最小化或无法访问。",
            "The window has closed, is minimized, or is unavailable.",
        ),
        Issue::Busy => label(
            "已有录屏任务，请先完成当前录屏。",
            "Finish the current recording first.",
        ),
    };
    crate::capture::stage::feedback(scene, Some(message), false);
}

pub(crate) fn inherit(expected: Option<&Capture>) {
    let Some(scene) = freeze::scene() else {
        return;
    };
    if expected.is_some_and(|expected| !expected.same(&scene)) {
        return;
    }
    let loan = match Loan::begin(scene.clone(), || {
        Some((stage::finish_text(&scene), freeze::stale()))
    }) {
        Ok(loan) => loan,
        Err(issue) => return reject(&scene, issue),
    };

    if busy() {
        if loan.settle().is_some() {
            reject(&scene, Issue::Busy)
        }
        return;
    }
    let driver = match recording::from_scene(&scene, loan.target) {
        Ok(d) => d,
        Err(issue) => {
            if loan.settle().is_some() {
                reject(&scene, issue);
            }
            return;
        }
    };
    driver.borrow_scene(loan);
    stage::pause(&scene);
    if driver.bound() {
        driver.preview_scene(&scene);
    }
}
impl Driver {
    pub(crate) fn install(cx: gpui::AsyncApp, session: Rc<Foreground>, device: Device) -> Rc<Self> {
        let d = Rc::new(Self {
            cx,
            device,
            session,
            token: Cell::default(),
            new_frame: Cell::default(),
            ready: Cell::default(),
            feedback: Cell::default(),
        });
        DRIVER.with_borrow_mut(|slot| *slot = Some(d.clone()));
        d.later(30_000, |d| {
            if d.take.preview_pending() {
                d.retire(Exit::Return);
                toast(
                    label(
                        "录屏预览超时，请重新选择录屏。",
                        "Recording preview timed out. Try again.",
                    )
                    .into(),
                )
            }
        });
        d
    }
    pub(crate) fn preview_ready(self: &Rc<Self>) {
        if self.bound() && self.take.preview_ready() {
            self.ready.set(true);
            self.bitmap();
            self.refresh();
        }
    }
    fn settle_capture(&self, back: bool) {
        if let Some(scene) = self.session.settle()
            && !(back && crate::platform::recover_desktop(&scene))
        {
            if back {
                stage::show(&scene)
            } else {
                stage::close(&scene)
            }
        }
    }
    pub(crate) fn retire(&self, exit: Exit) {
        if !self.bound() {
            return;
        }
        DRIVER.take();
        if let Some(app) = DesktopWorkspace::application() {
            app.recorder.release(&self.session);
        } else {
            self.session.retire();
        }
        self.dispose();
        self.settle_capture(exit != Exit::Close);
        if exit == Exit::Retry {
            self.show_error()
        }
    }
    pub(crate) fn bound(&self) -> bool {
        current().is_some_and(|d| std::ptr::eq(&*d, self))
    }
    pub(crate) fn later(self: &Rc<Self>, ms: u64, call: impl FnOnce(Rc<Self>) + 'static) {
        let weak = Rc::downgrade(self);
        later(ms, move || {
            if let Some(d) = weak.upgrade().filter(|d| d.bound()) {
                call(d)
            }
        });
    }
    fn schedule(self: &Rc<Self>, deadline: Deadline) {
        self.later(deadline.delay_ms, move |d| {
            if d.claim(deadline) {
                d.drive(
                    deadline.signal,
                    "",
                    if deadline.signal == Signal::Unverified {
                        3
                    } else {
                        0
                    },
                );
            }
        })
    }
    pub(crate) fn refresh(&self) {
        let token = self.token.get();
        if token != 0 && self.bound() {
            overlay::refresh(token)
        }
    }
    fn input(self: &Rc<Self>, op: Intent) {
        if !self.ready.get() || !self.admit(op) || !self.bound() {
            return;
        }
        let Some((effect, reload)) = self.command(op) else {
            return;
        };
        if reload {
            self.bitmap()
        }
        self.refresh();
        match effect {
            Effect::None => (),
            Effect::Cancel(closed) => self.retire(if closed { Exit::Close } else { Exit::Return }),
            Effect::Stop => self.drive(Signal::Stop, "", 0),
            Effect::Check(ticket) => self.check_folder(ticket),
            Effect::RequestMic => self.microphone(false),
            Effect::Settings => self.microphone(true),
            Effect::Snapshot(plan) => self.capture(plan),
        }
    }
    fn check_folder(self: &Rc<Self>, ticket: u64) {
        let Some(take) = DesktopWorkspace::application().and_then(|a| a.outputs.current()) else {
            return self.reject(ticket);
        };
        if take.picking() {
            return self.reject(ticket);
        }
        let Some(location) = take.location() else {
            take.failed(label("请选择可用目录。", "Choose an available folder."));
            return self.reject(ticket);
        };

        let weak = Rc::downgrade(self);
        self.cx
            .spawn(async move |cx| {
                let target = location.clone();
                let result = check(cx, move || target.check()).await;
                let Some(d) = weak.upgrade().filter(|d| d.bound()) else {
                    return;
                };
                if take.picking()
                    || take.location().as_ref() != Some(&location)
                    || !DesktopWorkspace::application()
                        .and_then(|a| a.outputs.current())
                        .is_some_and(|live| Rc::ptr_eq(&live, &take))
                {
                    return d.reject(ticket);
                }
                let dir = match result {
                    Ok(folder) => folder,
                    Err(error) => {
                        take.failed(error);
                        return d.reject(ticket);
                    }
                };
                let file = movie_path(&dir);

                let Some(name) = file.to_str() else {
                    return d.reject(ticket);
                };
                if !d.preflight() || !d.bound() {
                    return;
                }
                let plan = d
                    .panel
                    .borrow_mut()
                    .as_mut()
                    .and_then(|p| p.confirm(ticket, true));
                let Some(plan) = plan else { return d.refresh() };
                let Some(deadline) = d.launch(plan, name, crate::english()) else {
                    return d.retire(Exit::Return);
                };
                d.schedule(deadline);
                if d.prepare(plan, dir, file) {
                    d.drive(Signal::Directory, "", 0)
                }
            })
            .detach()
    }
    fn reject(&self, ticket: u64) {
        if let Some(panel) = self.panel.borrow_mut().as_mut() {
            panel.confirm(ticket, false);
        }
        self.refresh()
    }
    pub(crate) fn review_failed(self: &Rc<Self>, retry: bool) {
        let changed = self.evidence().changed;
        if self.take.display() != Display::Checking {
            return;
        }
        let weak = Rc::downgrade(self);
        if let Some(ms) = retry.then(|| self.retry_delay()).flatten() {
            later(ms.into(), move || {
                if let Some(d) = weak
                    .upgrade()
                    .filter(|d| d.bound() && d.take.display() == Display::Checking)
                {
                    d.review()
                }
            });
        } else {
            let job = self.take.output_check();
            self.cx
                .spawn(async move |cx| {
                    let (signal, detail) = cx
                        .background_executor()
                        .spawn(async move { job.failure(changed) })
                        .await;
                    if let Some(d) = weak
                        .upgrade()
                        .filter(|d| d.bound() && d.take.display() == Display::Checking)
                    {
                        d.drive(signal, "", detail);
                    }
                })
                .detach();
        }
    }
    pub(crate) fn drive(self: &Rc<Self>, signal: Signal, detail: &str, review: u8) {
        self.advance(signal, detail, review, None, 0.)
    }
    pub(crate) fn advance(
        self: &Rc<Self>,
        signal: Signal,
        detail: &str,
        review: u8,
        update_pins: Option<fn(&Self)>,
        seconds: f64,
    ) {
        if !self.bound() {
            return;
        }
        let mut facts = self.evidence();
        facts.pins = update_pins.is_some();
        if facts.writer && seconds > 0. {
            facts.seconds = seconds
        }
        let effects = self
            .session
            .advance(signal, facts, detail, review, crate::english());
        // Arm the timer before any call that could synchronously deliver the
        // next device event. Each phase consumes or invalidates its own timer.
        if let Some(deadline) = effects.deadline {
            self.schedule(deadline)
        }
        if effects.stop {
            self.stop_stream()
        }
        if !self.bound() {
            return;
        }
        if effects.update_pins
            && let Some(update) = update_pins
        {
            update(self)
        }
        if effects.refresh() {
            self.refresh()
        }
        match effects.job {
            // Launch is synchronous. Registration requires an owned Verified file.
            Job::Idle | Job::BindDirectory | Job::Register => (),
            Job::AwaitControls => self.await_controls(),
            Job::Construct => self.construct(),
            Job::Start => self.start_stream(),
            Job::Monitor => {
                self.settle_capture(false);
                self.poll(0)
            }
            Job::Clock | Job::Poll => self.poll(400),
            Job::Saving if self.take.display() == Display::Saving => self.finish_stream(),
            Job::Saving => (),
            Job::Review => self.review(),
            Job::Deliver(outcome) => self.retire(outcome.exit()),
        }
    }
    fn poll(self: &Rc<Self>, ms: u64) {
        self.later(ms, |d| {
            if matches!(d.take.display(), Display::Recording { .. }) {
                d.sample()
            }
        })
    }
    pub(crate) fn register(self: &Rc<Self>, movie: Verified, audio: Audio) {
        if !self.bound() || self.take.display() != Display::Checking {
            return;
        }
        let Some(claim) = Registration::verified(&self.take, movie, audio, crate::english()) else {
            return self.drive(Signal::Unverified, "", 0);
        };
        self.disarm();
        self.submit(claim)
    }
    fn submit(self: &Rc<Self>, claim: Registration) {
        self.refresh();
        let weak = Rc::downgrade(self);
        self.cx
            .spawn(async move |cx| {
                let result = claim.execute().await;
                let Some(d) = weak.upgrade().filter(|d| d.bound()) else {
                    return;
                };
                let result = if overlay::recording_open(d.token.get()) {
                    match d.hold_failure(result) {
                        Ok(()) => return d.refresh(),
                        Err(done) => done,
                    }
                } else {
                    result
                };
                if result.finish() {
                    cx.update(crate::library::refresh);
                    if let (Some(app), Some(notify)) =
                        (DesktopWorkspace::application(), recording::NOTIFY_SAVED)
                    {
                        app.receive(WorkspaceEvent::RecordingSaved, |_, _| {
                            notify(label("录屏已保存", "Recording saved"));
                            true
                        });
                    }
                }
                d.retire(Exit::Return)
            })
            .detach()
    }
}
