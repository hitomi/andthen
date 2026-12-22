//! A native camera provides only borrowed SCK images. A Rust acquisition
//! owns layout, pixels, selection, cancellation, presentation and recovery.
mod desktop;
mod snapshot;
mod window;
use super::recording::frame::Frame as Image;
use super::{Request, permissions, send};
use crate::{capture::stage, library::label};
use andthen_application::{
    capture::scene::{
        Lease,
        freeze::{Camera, Failure, Freeze, Mode},
    },
    workspace::{Application, DesktopWorkspace},
};

use crate::capture::freeze::{DESKTOP, Desktop, RECOVERED, camera};
pub(crate) use crate::capture::freeze::{
    FrozenDesktop, previous_region, recompose_pixels, select_pixels,
};
pub(crate) use desktop::screens;
use desktop::{Snapshot, Target};
use gpui::RenderImage;
pub(crate) use snapshot::snapshot_ui;

use objc2::rc::Retained;
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSRunningApplication, NSWorkspace};
use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, c_char, c_void},
    rc::{Rc, Weak},
    sync::Arc,
    time::Instant,
};
pub(crate) use window::capture_window;

#[repr(C)]
#[derive(Clone, Copy)]
struct Device {
    desktop: extern "C" fn(u64, *const Target, usize, *const u32, usize, *const u32, usize, u64),
    window: extern "C" fn(u64, u32, i32),
    cancel: extern "C" fn(u64),
}

type ResultImage = Result<Rc<FrozenDesktop>, String>;
enum Client {
    Screen(Weak<Application>, Freeze),
    Recorder(Box<dyn FnOnce(ResultImage)>),
    Retake(Vec<u32>, async_channel::Sender<Option<Rc<FrozenDesktop>>>),
}

struct Pending {
    ticket: u64,
    request: Option<Snapshot>,
    client: Client,
}

thread_local! {
    static CAMERA: Cell<Option<Device>> = const { Cell::new(None) };
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
    static NEXT: Cell<u64> = const {Cell::new(0)};
    static PREVIOUS:RefCell<Option<Retained<NSRunningApplication>>> = const{RefCell::new(None)};
}

#[unsafe(no_mangle)]
extern "C" fn andthen_capture_install(device: Device) {
    CAMERA.set(Some(device));
}

pub(crate) fn scene() -> Option<Lease> {
    Some(DesktopWorkspace::application()?.editors.desktop())
}

fn option() -> bool {
    NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Option)
}

pub(super) fn start(
    previous: bool,
    origin: Option<Retained<NSRunningApplication>>,
    deadline: Instant,
) -> bool {
    launch(
        if previous {
            Mode::Previous
        } else {
            Mode::Select
        },
        origin,
        Some(deadline),
    )
}

pub(crate) fn layout_changed() {
    if let Some(scene) = scene()
        && stale()
    {
        scene.displays_changed(&Desktop(scene.clone()), refreeze);
    }
}

pub(crate) fn stale() -> bool {
    let current = desktop::screens();
    if let Some(changed) = RECOVERED.with_borrow(|s| s.as_ref().map(|s| *s != current)) {
        return changed;
    }
    DESKTOP.with_borrow(|d| d.as_ref().is_some_and(|d| d.displays != current))
}

/// Global repeat can fail before a window is shown.
pub(crate) fn recover_desktop(scene: &Lease) -> bool {
    let Some(device) = camera(scene) else {
        return false;
    };
    if stale() {
        scene.displays_changed(&device, refreeze);
    } else if !stage::mounted(scene) {
        device.present();
    } else {
        return false;
    }
    true
}

fn refreeze() {
    if !permissions::preflight() {
        permissions::screen(Some("截图"));
        return;
    }
    launch(
        Mode::LayoutChanged,
        NSWorkspace::sharedWorkspace().frontmostApplication(),
        None,
    );
}

fn launch(
    mode: Mode,
    origin: Option<Retained<NSRunningApplication>>,
    deadline: Option<Instant>,
) -> bool {
    let Some(device) = CAMERA.get() else {
        return false;
    };
    let Some(app) = DesktopWorkspace::application() else {
        return false;
    };
    let name = origin
        .as_ref()
        .and_then(|app| app.localizedName())
        .map(|name| name.to_string());
    let Some(job) = (!PENDING.with_borrow(Option::is_some))
        .then(|| {
            Freeze::begin(
                app.editors.desktop(),
                mode,
                name,
                option(),
                crate::pin::managed::window_ids(false),
            )
        })
        .flatten()
    else {
        send(Request::Feedback(
            label(
                "请先完成或取消当前截图。",
                "Finish or cancel the current capture first.",
            )
            .to_owned(),
        ));
        return true;
    };
    PREVIOUS.replace(origin);
    request(device, Client::Screen(Rc::downgrade(&app), job), deadline);
    true
}

pub(crate) fn recording(scene: &Lease) -> Option<Rc<FrozenDesktop>> {
    camera(scene)?;
    if stale() || scene.read().historical() {
        return None;
    }
    DESKTOP.with_borrow(Clone::clone)
}

pub(crate) fn frames(scene: &Lease, pins: bool) -> Vec<Arc<RenderImage>> {
    if camera(scene).is_none() {
        return Vec::new();
    }
    DESKTOP.with_borrow(|d| d.as_ref().map(|d| d.frames(pins)).unwrap_or_default())
}

pub(crate) fn acquire(done: impl FnOnce(ResultImage) + 'static) -> bool {
    let Some(device) = CAMERA.get() else {
        return false;
    };
    if PENDING.with_borrow(Option::is_some) || andthen_application::capture::scene::capturing() {
        return false;
    }
    request(device, Client::Recorder(Box::new(done)), None);
    true
}

/// Leave the frozen displays visible. ScreenCaptureKit excludes exactly
/// these windows while obtaining the new desktop and separated pin layers.
pub(crate) async fn retake(
    panels: &[super::pin_panel::Panel],
    _cx: &gpui::AsyncApp,
) -> Option<Rc<FrozenDesktop>> {
    let device = CAMERA.get()?;
    if PENDING.with_borrow(Option::is_some) || panels.is_empty() {
        return None;
    }
    let exclude = panels
        .iter()
        .map(|p| p.screen_id())
        .collect::<Option<Vec<_>>>()?;
    let (tx, rx) = async_channel::bounded(1);
    request(device, Client::Retake(exclude, tx), None);
    rx.recv().await.ok()?
}

pub(crate) fn cancel_acquire() {
    cancel_pending(true);
}

fn cancel_pending(recorder: bool) {
    let pending = PENDING.with_borrow_mut(|pending| {
        pending.take_if(|p| matches!(p.client, Client::Recorder(_)) == recorder)
    });
    if let Some(pending) = pending
        && let Some(device) = CAMERA.get()
    {
        (device.cancel)(pending.ticket);
    }
}

pub(super) fn shutdown() {
    // Drop the acquisition ticket first. A cancelled SCK completion can
    // arrive while closing the last GPUI surface of the old workspace.
    cancel_pending(false);
    retain_focus();
    if let Some(scene) = scene() {
        stage::close(&scene)
    }
}

pub(crate) fn retain_focus() {
    PREVIOUS.take();
}

/// Called after the scene accepts close. Retire every texture and acquisition
/// before restoring keyboard focus, since activation may start another capture.
pub(crate) fn dismiss(scene: &Lease) {
    if camera(scene).is_none() {
        return;
    }
    cancel_pending(false);
    window::cancel(scene);
    DESKTOP.take();
    RECOVERED.take();
    if let Some(previous) = PREVIOUS.take()
        && previous.processIdentifier() as u32 != std::process::id()
        && !previous.isTerminated()
        && let Some(main) = objc2::MainThreadMarker::new()
        && objc2_app_kit::NSApplication::sharedApplication(main).isActive()
    {
        previous.activateWithOptions(objc2_app_kit::NSApplicationActivationOptions::empty());
    }
}

// Screen, recorder and live window acquisitions share one native queue.
// Their independently advancing scene counters cannot be sent as device IDs.
fn next_ticket() -> u64 {
    let ticket = NEXT.get().wrapping_add(1);
    NEXT.set(ticket);
    ticket
}

fn request(device: Device, client: Client, deadline: Option<Instant>) {
    let pins = match &client {
        Client::Screen(_, job) => job.pins().0.to_owned(),
        Client::Recorder(_) | Client::Retake(..) => crate::pin::managed::window_ids(false),
    };
    let Some(request) = Snapshot::request(&pins) else {
        return complete(client, Err(screen_unavailable().to_owned()), false);
    };
    let targets = request.targets();
    let isolated = request.isolated();
    let mut hidden = request.excluded.clone();
    if let Client::Retake(exclude, _) = &client {
        hidden.extend_from_slice(exclude);
    }
    let ticket = next_ticket();
    PENDING.replace(Some(Pending {
        ticket,
        request: Some(request),
        client,
    }));
    (device.desktop)(
        ticket,
        targets.as_ptr(),
        targets.len(),
        isolated.as_ptr(),
        isolated.len(),
        hidden.as_ptr(),
        hidden.len(),
        deadline.map_or(u64::MAX, |t| {
            t.saturating_duration_since(Instant::now()).as_nanos() as u64
        }),
    );
}

fn screen_unavailable() -> &'static str {
    label(
        "无法读取当前显示器。",
        "The current display is unavailable.",
    )
}

#[unsafe(no_mangle)]
unsafe extern "C" fn andthen_capture_frozen(
    ticket: u64,
    images: *const *const c_void,
    count: usize,
    declined: bool,
    error: *const c_char,
) {
    let Some(request) =
        PENDING.with_borrow_mut(|p| p.as_mut().filter(|p| p.ticket == ticket)?.request.take())
    else {
        return;
    };
    if !error.is_null() {
        // SAFETY: the localized error is borrowed for this callback only.
        let reason = unsafe { CStr::from_ptr(error) }
            .to_string_lossy()
            .into_owned();
        return finish(ticket, Err(reason), declined);
    }
    let Some(cx) = super::PASTE_APP
        .with(|s| s.get().cloned())
        .filter(|_| !images.is_null() && count == request.count())
    else {
        return finish(ticket, Err(screen_unavailable().to_owned()), false);
    };
    // SAFETY: Swift holds all immutable images alive for this synchronous
    // callback. Take independent retains before yielding to the worker.
    let Some(images) = unsafe { std::slice::from_raw_parts(images, count) }
        .iter()
        .map(|&p| {
            if p.is_null() {
                None
            } else {
                unsafe { Image::retain(p) }
            }
        })
        .collect::<Option<Vec<_>>>()
    else {
        return finish(ticket, Err(screen_unavailable().to_owned()), false);
    };
    cx.spawn(async move |cx| {
        let desktop = cx
            .background_executor()
            .spawn(async move { request.render(images) })
            .await;
        let result = desktop
            .map(Rc::new)
            .ok_or_else(|| screen_unavailable().to_owned());
        finish(ticket, result, false);
    })
    .detach();
}

fn finish(ticket: u64, result: ResultImage, declined: bool) {
    let Some(pending) = PENDING.with_borrow_mut(|p| p.take_if(|p| p.ticket == ticket)) else {
        return;
    };
    let result = result.and_then(|d| {
        if d.current(&crate::pin::managed::window_ids(false)) {
            Ok(d)
        } else {
            Err(label(
                "显示器或贴窗已发生变化，请重试。",
                "Displays or pins changed. Try again.",
            )
            .to_owned())
        }
    });
    complete(pending.client, result, declined);
}

fn complete(client: Client, result: ResultImage, declined: bool) {
    let (workspace, job) = match client {
        Client::Recorder(done) => return done(result),
        Client::Retake(_, done) => {
            let _ = done.try_send(result.ok());
            return;
        }
        Client::Screen(workspace, job) => (workspace, job),
    };
    let Some(app) = workspace
        .upgrade()
        .filter(|w| DesktopWorkspace::application().is_some_and(|a| Rc::ptr_eq(w, &a)))
    else {
        return;
    };
    if !job.pending() {
        return;
    }
    let device = Desktop(app.editors.desktop());
    let repeat = job.previous();
    let last = app
        .preferences
        .get()
        .filter(|_| repeat)
        .and_then(|p| p.last_region());
    let mut reason = String::new();
    let windows = match result {
        Ok(d) => {
            DESKTOP.replace(Some(d));
            Some(crate::pin::managed::window_ids(false))
        }
        Err(detail) => {
            reason = detail;
            None
        }
    };
    if let Err(problem) = job.receive(
        &device,
        windows,
        super::pin_panel::mouse(),
        option(),
        last.as_ref(),
    ) {
        let text = match problem {
            Failure::PinsChanged => label(
                "贴窗已发生变化，请重新截图。",
                "Pins changed. Capture the screen again.",
            ),
            Failure::InvalidDisplay => screen_unavailable(),
            Failure::Native => &reason,
        };
        permissions::capture_failure(declined, false, repeat, text);
    }
}

pub(crate) fn report(text: String) {
    send(Request::Feedback(text));
}
