//! Single main-run-loop observer. AX and ImageIO use local platform adapters;
//! this side owns the tick, foreground identity, access and data-owner checks.
mod events;
mod focus;
mod reader;
use andthen_application::{
    input::monitor::{Board, Frontmost, Header, Monitor, NativeSnapshot},
    workspace::DesktopWorkspace,
};
use block2::RcBlock;
use objc2::{
    MainThreadMarker,
    rc::{Retained, autoreleasepool},
    runtime::{NSObjectProtocol, ProtocolObject},
};
use objc2_app_kit::{
    NSPasteboard, NSPasteboardAccessBehavior, NSRunningApplication, NSWorkspace,
    NSWorkspaceApplicationKey, NSWorkspaceDidDeactivateApplicationNotification,
};
use objc2_foundation::{
    NSNotification, NSOperationQueue, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer,
};
use std::{
    cell::RefCell,
    ptr::NonNull,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

struct Input {
    monitor: Rc<Monitor>,
    id: u64,
}
impl Input {
    fn live(&self) -> bool {
        WATCH.with_borrow(|w| w.as_ref().is_some_and(|w| w.input.id == self.id))
    }
}
struct Watch {
    input: Rc<Input>,
    timer: Retained<NSTimer>,
    observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}
impl Drop for Watch {
    fn drop(&mut self) {
        self.input.monitor.on_dismiss(None);
        self.input.monitor.on_commit(None);
        self.timer.invalidate();
        // SAFETY: registration belongs to this center and is released once.
        unsafe {
            NSWorkspace::sharedWorkspace()
                .notificationCenter()
                .removeObserver((*self.observer).as_ref())
        }
    }
}
thread_local! {static WATCH:RefCell<Option<Watch>>=const{RefCell::new(None)};}
fn current(id: u64) -> Option<Rc<Input>> {
    WATCH.with_borrow(|w| {
        w.as_ref()
            .filter(|w| w.input.id == id)
            .map(|w| w.input.clone())
    })
}

// GPUI's active_window() reports mainWindow, which can be the library while
// a different window is key. Compare only the current AppKit window numbers.
pub(crate) fn input_window_number(window: &gpui::Window) -> Option<isize> {
    let number = super::popup::native(window)?.windowNumber();
    (number > 0).then_some(number)
}

pub(crate) fn input_foreground() -> Option<isize> {
    let app = objc2_app_kit::NSApplication::sharedApplication(MainThreadMarker::new()?);
    let key = app.keyWindow()?;
    (app.isActive() && key.isVisible() && key.isKeyWindow()).then(|| key.windowNumber())
}

fn tick(id: u64) {
    let Some(input) = current(id) else {
        return;
    };
    let mut sample = Sample {
        board: NSPasteboard::generalPasteboard(),
        pid: 0,
        input: &input,
        kind: 0,
        payload: None,
    };
    input.monitor.observe(&mut sample);
    if input.live() {
        events::tick();
    }
}
fn leaving(id: u64, note: NonNull<NSNotification>) {
    let Some(input) = current(id) else {
        return;
    };
    // SAFETY: Foundation lends this notification and the workspace key is constant.
    let app = unsafe {
        note.as_ref()
            .userInfo()
            .and_then(|info| info.objectForKey(NSWorkspaceApplicationKey))
    }
    .and_then(|v| v.downcast::<NSRunningApplication>().ok());
    let bundle = app.and_then(|a| a.bundleIdentifier().map(|id| id.to_string()));
    let count = NSPasteboard::generalPasteboard().changeCount() as i64;
    if input.monitor.leaving(count, bundle) {
        events::changed();
    }
}
pub(super) fn watch() -> bool {
    if MainThreadMarker::new().is_none() || WATCH.with_borrow(Option::is_some) {
        return false;
    }
    let Some(workspace) = DesktopWorkspace::application() else {
        return false;
    };
    let monitor = workspace.clipboard(NSPasteboard::generalPasteboard().changeCount() as i64);
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let input = Rc::new(Input { monitor, id });
    let callback = RcBlock::new(move |_: NonNull<NSTimer>| autoreleasepool(|_| tick(id)));
    let deactivate = RcBlock::new(move |n: NonNull<NSNotification>| leaving(id, n));
    // SAFETY: blocks only capture the integer generation and run on main.
    let timer = unsafe { NSTimer::timerWithTimeInterval_repeats_block(0.35, true, &callback) };
    timer.setTolerance(0.08);
    let observer = unsafe {
        NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        NSWorkspace::sharedWorkspace()
            .notificationCenter()
            .addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidDeactivateApplicationNotification),
                None,
                Some(&NSOperationQueue::mainQueue()),
                &deactivate,
            )
    };
    input
        .monitor
        .on_dismiss(Some(crate::quick::active::cancel_hint));
    input.monitor.on_commit(Some(committed));
    WATCH.replace(Some(Watch {
        input,
        timer,
        observer,
    }));
    true
}
pub(super) fn unwatch() {
    drop(WATCH.take());
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

struct Sample<'a> {
    board: Retained<NSPasteboard>,
    input: &'a Input,
    pid: i32,
    kind: i32,
    payload: Option<NativeSnapshot>,
}
impl Board for Sample<'_> {
    fn generation(&self) -> i64 {
        self.board.changeCount() as i64
    }
    fn changed(&mut self) {
        events::changed();
    }
    fn source(&mut self) -> Frontmost {
        let app = NSWorkspace::sharedWorkspace().frontmostApplication();
        self.pid = app.as_ref().map_or(0, |a| a.processIdentifier());
        Frontmost {
            bundle: app
                .as_ref()
                .and_then(|a| a.bundleIdentifier())
                .map(|v| v.to_string()),
            name: app
                .as_ref()
                .and_then(|a| a.localizedName())
                .map(|v| v.to_string()),
            // SAFETY: Carbon reads the current secure-input flag without capturing any keys.
            secure: unsafe { IsSecureEventInputEnabled() != 0 },
        }
    }
    fn readable(&self) -> bool {
        if !self.input.live() {
            return false;
        }
        if self.board.accessBehavior() != NSPasteboardAccessBehavior::AlwaysDeny {
            return true;
        }
        self.input.monitor.resume(self.generation());
        board_denied();
        false
    }
    fn header(&self) -> Option<Header> {
        if !self.readable() {
            return None;
        }
        let header = reader::header(&self.board);
        self.readable().then_some(header)
    }
    fn read(&mut self) -> Option<bool> {
        if !self.readable() {
            return None;
        }
        let result = reader::read(&self.board);
        if !self.readable() {
            return None;
        }
        let sample = result.ok()?.material;
        self.kind = sample.kind();
        self.payload = Some(sample);
        Some(self.kind == 2)
    }
    fn resolve(&self, marker: &str) -> Option<String> {
        NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(marker))
            .firstObject()?
            .localizedName()
            .map(|v| v.to_string())
    }
    fn matched_document(&mut self) -> Option<Option<String>> {
        focus::matched_document(self.pid, self.payload.as_ref()?.text()?)
    }
    fn capture(&mut self) -> Option<andthen_application::input::monitor::NativeSnapshot> {
        self.payload.take()
    }
    fn hint(
        &self,
        hint: andthen_application::input::monitor::Hint,
    ) -> Option<async_channel::Sender<Vec<u8>>> {
        let reserved = crate::capture::thumbnail_rect();
        if !self.input.live() || self.generation() != hint.generation {
            return None;
        }
        crate::quick::active::hint(hint, self.kind, reserved)
    }
}

fn board_denied() {
    super::startup::enable(andthen_application::workspace::events::Event::PasteDenied);
}

fn committed(commit: andthen_application::input::monitor::Commit) {
    use crate::library::label;
    use andthen_application::input::monitor::Commit;
    let fail = |message: &str, code: i32| {
        super::send(super::Request::Feedback(format!("{message} ({code})")));
    };
    match commit {
        Commit::Failed(code) => fail(
            label("未能保存剪贴板记录。", "Couldn’t save clipboard history."),
            code,
        ),
        Commit::Saved { history, scan } => {
            if history {
                crate::quick::palette::history_changed();
            }
            match scan {
                Ok(Some(target)) => target.index(super::read_image, crate::english()),
                Ok(None) => (),
                Err(code) => fail(
                    label(
                        "剪贴板图片已保存，未能开始识别。",
                        "The clipboard image was saved, but recognition couldn’t start.",
                    ),
                    code,
                ),
            }
        }
    }
}

/// Delay on the same foreground executor as GPUI and AppKit. Never block an
/// AX event callback while waiting for a browser to publish its payload.
pub(crate) async fn input_delay(delay: std::time::Duration) {
    if let Some(app) = super::PASTE_APP.with(|slot| slot.get().cloned()) {
        app.background_executor().timer(delay).await;
    }
}

pub(super) fn start_input() -> bool {
    let adapter = Rc::new(focus::Targets::default());
    use andthen_application::input::paste::native;
    native::install(native::Board {
        group: crate::platform::write_materials,
        generation: || NSPasteboard::generalPasteboard().changeCount() as i64,
        readable: super::clipboard::readable,
        bitmap: None,
        write: |output, _, intent| super::clipboard::publish_library_checked(output, intent),
        png: super::library::png,
        copied: || {
            super::send(super::Request::Feedback(
                crate::library::label("已复制", "Copied").into(),
            ));
        },
    });
    let started = andthen_application::input::bubbles::start(
        adapter,
        Rc::new(reader::System),
        NSPasteboard::generalPasteboard().changeCount() as i64,
        |ms| Box::pin(input_delay(std::time::Duration::from_millis(ms.into()))),
        Rc::new(crate::quick::palette::Windows {
            observe: events::configure,
            feedback: |text| {
                super::send(super::Request::Feedback(text));
            },
        }),
    );
    if started {
        events::install();
        andthen_application::input::bubbles::surface::accessibility_changed();
    }
    started
}

pub(super) fn stop_input() {
    events::stop();
    andthen_application::input::bubbles::stop();
}
