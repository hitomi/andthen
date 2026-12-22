//! ScreenCaptureKit requests, permission checks and AppKit surface facts.
//! The shared recorder owns all jobs, timers, settlement and registration.
mod bridge;
mod decoder;
mod feed;
pub(super) mod frame;
mod still;
mod windows;
use super::permissions::{Mac, capture_failure};
pub(crate) use crate::recorder::driver::{busy, inherit, shortcut, stop};
use crate::{
    library::label,
    overlay,
    recorder::driver::{Driver, bar, current, later, toast},
};
use andthen_application::{
    capture::scene::{Lease as Capture, RecordingTarget, movie::Issue},
    permissions::{Kind, Status, System},
    recording::{
        control::{Display, Lease},
        driver::Exit,
        output::Folder,
        panel::{Intent, Panel, Snapshot, Surface as PanelSurface},
        register::take::Destination,
        run::{Evidence, Signal},
    },
    workspace::DesktopWorkspace,
};
use andthen_core::recording::draft::Plan;
use bridge::{Op, Ports, Request};
use std::{
    cell::{Cell, RefCell},
    ffi::CString,
    rc::Rc,
};
pub(crate) use windows::{activated, closed, ready};

pub(crate) const NOTIFY_SAVED: Option<fn(&str)> = Some(super::applications::notify);
pub(crate) struct Device {
    // Keep the native screen identities after dropping the preview textures.
    // A panel's display index never crosses the ScreenCaptureKit boundary.
    layout: Vec<(u32, andthen_application::capture::region::Display)>,
    frozen: RefCell<Option<Rc<super::freeze::FrozenDesktop>>>,
    native: Ports,
    previous: RefCell<Option<objc2::rc::Retained<objc2_app_kit::NSRunningApplication>>>,
    context: *mut std::ffi::c_void,
    failure: RefCell<Option<(u8, String)>>,
    output: RefCell<Option<Destination>>,
    tools: RefCell<Option<windows::Windows>>,
}
pub(crate) fn device_busy() -> bool {
    false
}
pub(crate) fn from_scene(_: &Capture, _: RecordingTarget) -> Result<Rc<Driver>, Issue> {
    bridge::open().ok_or(Issue::Busy)
}
fn microphone() -> u8 {
    match Mac.status(Kind::Microphone, None) {
        Status::Allowed => 1,
        Status::Denied | Status::Restricted => 2,
        _ => 0,
    }
}
pub(super) fn start() -> bool {
    if let Some(d) = current() {
        d.present_current();
        return true;
    }
    let Some(d) = bridge::open() else {
        return false;
    };
    d.device
        .previous
        .replace(objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication());
    let weak = Rc::downgrade(&d);
    if !super::freeze::acquire(move |result| {
        if let Some(d) = weak.upgrade().filter(|d| d.bound()) {
            match result {
                Ok(frame) => d.frozen_scene(frame),
                Err(reason) => d.failure(0, &reason),
            }
        }
    }) {
        d.retire(Exit::Return);
        return false;
    }
    true
}
fn driver(lease: &Lease) -> Option<Rc<Driver>> {
    current().filter(|d| d.take.same(lease))
}
pub(crate) fn app() -> Option<gpui::AsyncApp> {
    super::PASTE_APP.with(|a| a.get().cloned())
}
pub(crate) use windows::border;
pub(crate) const ISOLATED_WINDOWS: bool = false;
pub(super) fn layout_changed() {
    let Some(d) = current().filter(|d| d.take.display() == Display::Preview) else {
        return;
    };
    // AppKit may dispatch a layout notification in a nested system panel.
    // Wait until control returns to the GPUI thread before retiring that take.
    let weak = Rc::downgrade(&d);
    later(0, move || {
        if let Some(d) = weak
            .upgrade()
            .filter(|d| d.bound() && d.take.display() == Display::Preview)
            && d.device.layout != super::freeze::screens()
        {
            d.layout_failure();
        }
    });
}

pub(crate) fn refresh() {
    if let Some(d) = current() {
        d.refresh()
    }
}
impl Driver {
    pub(crate) fn preview_scene(self: &Rc<Self>, scene: &Capture) {
        if let Some(frozen) = super::freeze::recording(scene) {
            self.frozen_scene(frozen)
        } else {
            self.failure(
                0,
                andthen_application::recording::feed::Failure::Missing.message(crate::english()),
            )
        }
    }
    fn issue(&self, request: Request) {
        if self.bound() {
            (self.device.native.perform)(self.device.context, request)
        }
    }
    fn restore(&self) {
        let Some(previous) = self.device.previous.take() else {
            return;
        };
        if previous.processIdentifier() as u32 != std::process::id()
            && !previous.isTerminated()
            && let Some(main) = objc2::MainThreadMarker::new()
            && objc2_app_kit::NSApplication::sharedApplication(main).isActive()
        {
            previous.activateWithOptions(objc2_app_kit::NSApplicationActivationOptions::empty());
        }
    }
    fn perform(&self, op: Op) {
        self.issue(Request::new(op))
    }
    pub(crate) fn dispose(&self) {
        super::freeze::cancel_acquire();
        self.device.frozen.take();
        if let Some(output) = self.device.output.take() {
            output.ended();
        }
        self.hide();

        // Dispose the retained adapter exactly once. Queued OS operations
        // hold their own references and may finish after retirement.
        (self.device.native.release)(self.device.context);
        self.restore();
    }
    pub(crate) fn show_error(&self) {
        if let Some((kind, reason)) = self.device.failure.take() {
            if kind == 1 {
                super::send(super::Request::Permission(
                    super::permissions::Action::Open(Some(Kind::Microphone), None, None),
                ));
            } else {
                capture_failure(kind == 2, true, false, &reason)
            }
        }
    }
    pub(crate) fn bitmap(self: &Rc<Self>) {
        let display = self.panel.borrow().as_ref().and_then(Panel::bitmap);
        if let Some((display, pins)) = display {
            self.new_frame.set(false);
            let frame = self
                .device
                .frozen
                .borrow()
                .as_ref()
                .and_then(|s| s.frames(pins).get(display).cloned());
            if let Some(frame) = frame {
                crate::raster::put(self.token.get(), 0, frame);
                self.new_frame.set(true);
                self.refresh();
            } else {
                toast(label("无法预览录屏范围。", "Unable to preview recording.").into());
                self.lost();
            }
        }
    }
    fn request_mic(self: &Rc<Self>) {
        let Some(app) = app() else { return };
        let weak = Rc::downgrade(self);
        app.spawn(async move |_| {
            if !weak
                .upgrade()
                .is_some_and(|d| d.bound() && d.take.display() == Display::Preview)
            {
                return;
            }
            super::permissions::microphone().await;
            if let Some(d) = weak
                .upgrade()
                .filter(|d| d.bound() && d.take.display() == Display::Preview)
            {
                d.mic(microphone());
            }
        })
        .detach()
    }
    fn mic(&self, status: u8) {
        let denied = {
            let mut p = self.panel.borrow_mut();
            let Some(panel) = p.as_mut() else { return };
            let old = panel.denied();
            panel.microphone(status);
            !old && panel.denied()
        };
        if denied {
            toast(
                label(
                    "未获麦克风权限，已关闭麦克风。再点麦克风可打开系统设置。",
                    "Microphone access denied. Click the mic again to open System Settings.",
                )
                .into(),
            )
        }
        self.refresh()
    }
    pub(crate) fn microphone(self: &Rc<Self>, settings: bool) {
        if !settings {
            return self.request_mic();
        }
        if !Mac.settings(Kind::Microphone) {
            toast(
                label(
                    "未能打开麦克风设置，请稍后重试。",
                    "Could not open microphone settings. Try again later.",
                )
                .into(),
            );
        }
    }
    pub(crate) fn admit(&self, op: Intent) -> bool {
        let display = self.take.display();
        if matches!(op, Intent::Toggle | Intent::Snapshot)
            && objc2::MainThreadMarker::new()
                .and_then(|mtm| objc2_app_kit::NSApplication::sharedApplication(mtm).modalWindow())
                .is_some()
        {
            return false;
        }
        if op == Intent::Toggle && display == Display::Preview {
            let before = self.panel.borrow().as_ref().and_then(Panel::plan);
            self.mic(microphone());
            if before != self.panel.borrow().as_ref().and_then(Panel::plan) {
                return false;
            }
        }
        true
    }
    pub(crate) fn preflight(self: &Rc<Self>) -> bool {
        if self.device.layout != super::freeze::screens() {
            self.layout_failure();
            return false;
        }
        self.mic(microphone());
        true
    }
    pub(crate) fn prepare(
        self: &Rc<Self>,
        plan: Plan,
        dir: Folder,
        file: std::path::PathBuf,
    ) -> bool {
        let Ok(path) = CString::new(file.as_os_str().as_encoded_bytes()) else {
            self.failure(0, label("录屏路径不可用。", "Recording path unavailable."));
            return false;
        };
        let Some(output) = Destination::new(dir, file) else {
            self.failure(0, label("录屏目录已改变。", "Recording folder changed."));
            return false;
        };
        if !self.show(Some(plan), true) {
            self.lost();
            return false;
        }
        self.device.frozen.take();
        let mut request = Request::new(Op::Prepare);
        request.path = path.as_ptr();
        request.output = Some(Box::new(output.clone()));
        self.device.output.replace(Some(output));
        self.issue(request);
        self.restore();
        true
    }
    fn display_id(&self) -> u32 {
        let index = self.panel.borrow().as_ref().map(Panel::display);
        // Zero is kCGNullDirectDisplay, rejected by the device. Never choose
        // a replacement display by position or by screen-array index.
        index
            .and_then(|i| self.device.layout.get(i))
            .map_or(0, |(id, _)| *id)
    }
    fn layout_failure(self: &Rc<Self>) {
        self.failure(
            0,
            label(
                "显示器布局已改变，请重新选择录屏范围。",
                "Display layout changed. Select the recording area again.",
            ),
        );
    }
    fn checking(&self, output: &Destination) -> bool {
        self.bound()
            && self.take.display() == Display::Checking
            && self
                .device
                .output
                .borrow()
                .as_ref()
                .is_some_and(|live| live.same(output))
    }
    pub(crate) fn review(self: &Rc<Self>) {
        let Some(output) = self.device.output.borrow().clone() else {
            return self.review_failed(true);
        };
        let Some(app) = app() else {
            return self.retire(Exit::Return);
        };
        output.ended();
        let weak = Rc::downgrade(self);
        app.spawn(async move |cx| {
            let source = output.clone();
            let ready = cx
                .background_executor()
                .spawn(async move { source.seal() })
                .await;
            let Some(d) = weak.upgrade().filter(|d| d.checking(&output)) else {
                return;
            };
            if ready {
                d.perform(Op::Review)
            } else {
                d.review_failed(true)
            }
        })
        .detach()
    }
    pub(crate) fn evidence(&self) -> Evidence {
        let (writer, changed) = self
            .device
            .output
            .borrow()
            .as_ref()
            .map(Destination::status)
            .unwrap_or_default();
        Evidence {
            writer,
            changed,
            retry: self.device.failure.borrow().is_some(),
            ..Default::default()
        }
    }
    pub(crate) fn construct(self: &Rc<Self>) {
        if let Some(source) = self.take.target().and_then(|p| self.source(p)) {
            self.issue(Request::capture(Op::Construct, self.display_id(), source))
        } else {
            self.lost()
        }
    }
    pub(crate) fn stop_stream(&self) {
        self.perform(Op::Stop)
    }
    pub(crate) fn update_pins(&self) {
        self.perform(Op::UpdatePins)
    }
    pub(crate) fn start_stream(&self) {
        self.perform(Op::Start)
    }
    pub(crate) fn finish_stream(&self) {
        self.perform(Op::Writing)
    }
    pub(crate) fn sample(&self) {
        self.perform(Op::Poll)
    }
}
