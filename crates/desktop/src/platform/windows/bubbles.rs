//! Win32 boundary for the shared explicit-copy, selection and peek sessions.
//! Only a focus lease and the physical key transition live on this side.
mod selection;
use super::{
    ClipboardSource, System, clipboard, pin_panel,
    quick_paste::{self, Field},
    scan, workspace,
};
use crate::{
    library::label,
    quick::{active, palette},
};
use andthen_application::{
    input::{
        ClipboardFrame,
        bubbles::{self, Activity, Facts, Op, Post, ReadError, Reader, Reading, TargetPort},
        monitor::{Header, NativeSnapshot},
        output::{ClipboardDevice, CopyIntent, Layout, NativeWrite, Write},
        paste::native,
    },
    workspace::DesktopWorkspace,
};
use andthen_core::{Point, Rect, input::clipboard::control::Gesture};
use gpui::AsyncApp;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

thread_local! {
    static OWNER:RefCell<Option<ClipboardOwner>>=const{RefCell::new(None)};
    static MODE:Cell<(i32,bool)>=const{Cell::new((0,false))};
    static REQUEST:Cell<u64>=const{Cell::new(0)};
    static ESCAPE_HELD: Cell<bool> = const { Cell::new(false) };
}
/// No visible window is required. A message-only owner survives a closed
/// library or a dismissed picker and is released on its creating UI thread.
struct ClipboardOwner(HWND);
impl Drop for ClipboardOwner {
    fn drop(&mut self) {
        // SAFETY: this object owns the hidden HWND on the creating thread.
        unsafe {
            DestroyWindow(self.0);
        }
    }
}
pub(super) fn owner() -> HWND {
    if let Some(handle) = OWNER.with_borrow(|slot| slot.as_ref().map(|o| o.0)) {
        return handle;
    }
    // SAFETY: STATIC is a built-in class. No pointer escapes the call.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            windows_sys::core::w!("STATIC"),
            std::ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    if !hwnd.is_null() {
        OWNER.replace(Some(ClipboardOwner(hwnd)));
    }
    hwnd
}
fn pid(window: HWND) -> u32 {
    let mut id = 0;
    // SAFETY: the returned ID is a value, not an owned process handle.
    unsafe { GetWindowThreadProcessId(window, &mut id) };
    id
}

#[derive(Default)]
pub(crate) struct NativeBoard<'a> {
    bitmap: Option<&'a [u8]>,
}
impl ClipboardDevice for NativeBoard<'_> {
    fn sequence(&self) -> Option<super::Sequence> {
        System.sequence().ok()
    }
    fn layout(&self) -> Layout {
        Layout::Windows
    }
    fn write(&self, items: &[NativeSnapshot], intent: CopyIntent) -> NativeWrite {
        let Some(mut positions) = self.layout().positions(items) else {
            return NativeWrite::Unsupported;
        };
        if !intent.current(&System) {
            return NativeWrite::Failed;
        }
        let window = owner();
        if window.is_null() || pid(window) != std::process::id() {
            return NativeWrite::Failed;
        }
        let result = match items {
            [NativeSnapshot::Image { data, .. }] => {
                let encoded;
                let bitmap = match self.bitmap {
                    Some(v) => v,
                    None => {
                        let Some(bytes) = super::payload::dib(data) else {
                            return NativeWrite::Failed;
                        };
                        encoded = bytes;
                        &encoded
                    }
                };
                super::copy(window, data, bitmap, intent.sequence())
            }
            [NativeSnapshot::Files { paths, .. }] => {
                let Some(bytes) = super::payload::filenames(paths) else {
                    return NativeWrite::Unsupported;
                };
                super::copy_files(window, &bytes, intent.sequence())
            }
            [NativeSnapshot::Text { text, .. }] => {
                super::publish_text_checked(window, text, intent.sequence())
            }
            _ => return NativeWrite::Unsupported,
        };
        match result {
            Write::Failed => NativeWrite::Failed,
            Write::Unsupported => NativeWrite::Unsupported,
            Write::Cleared(g) => NativeWrite::Cleared(g),
            Write::Unknown(generation) => {
                // SetClipboardData(PNG) succeeded, the required DIB failed.
                positions.retain(|p| p.format == andthen_application::input::output::Format::Png);
                NativeWrite::Written {
                    generation,
                    application: super::self_id(),
                    positions,
                }
            }
            Write::Published {
                generation,
                application,
            } => NativeWrite::Written {
                generation,
                application,
                positions,
            },
        }
    }
}

fn publish(
    output: &andthen_application::pages::delivery::media::Output,
    bitmap: Option<&[u8]>,
    intent: CopyIntent,
) -> Write {
    let item = if !output.composite.is_empty() {
        NativeSnapshot::Image {
            data: Arc::new(output.composite.clone()),
            masks: None,
            preview: thumbnail,
        }
    } else if !output.files.is_empty() {
        NativeSnapshot::Files {
            paths: output.files.clone(),
            describe: |_| None,
        }
    } else if let Some(text) = &output.text
        && output.rich.is_none()
    {
        NativeSnapshot::plain(text.clone())
    } else {
        return Write::Unsupported;
    };
    let items = std::slice::from_ref(&item);
    let Some(expected) = Layout::Windows.positions(items) else {
        return Write::Unsupported;
    };
    NativeBoard { bitmap }
        .write(items, intent)
        .settle(&expected)
}

pub(crate) async fn input_delay(interval: Duration) {
    if let Some(cx) = scan::context() {
        cx.background_executor().timer(interval).await;
    }
}
pub(crate) fn input_area(point: Point) -> Option<Rect> {
    scan::area(Rect::new(point.x, point.y, 1., 1.))
}
fn count() -> i64 {
    System.sequence().map_or(-1, |s| s.0 as i64)
}
fn key(code: u16) -> bool {
    // SAFETY: only inspect the current pressed state, never text input.
    unsafe { GetAsyncKeyState(code.into()) < 0 }
}

pub(super) fn start() -> bool {
    native::install(native::Board {
        group: crate::platform::write_materials,
        generation: count,
        readable: |path| std::path::Path::new(path).is_file(),
        bitmap: Some(super::payload::dib),
        write: publish,
        png: super::clipboard_image::encode,
        copied: || workspace::feedback(label("已复制", "Copied").into()),
    });
    use andthen_application::input::monitor::Commit;
    if let Some(app) = DesktopWorkspace::application() {
        let monitor = app.clipboard(count());
        monitor.on_dismiss(Some(active::cancel_hint));
        monitor.on_commit(Some(|commit| match commit {
            Commit::Saved { history, scan } => {
                if history {
                    palette::history_changed();
                }
                if let Ok(Some(item)) = scan {
                    super::recognize_image(
                        item.id,
                        item.version,
                        &item.image,
                        item.markup.as_deref(),
                    );
                }
            }
            Commit::Failed(_) => workspace::feedback(
                label("未能保存剪贴板记录。", "Could not save the clipboard item.").into(),
            ),
        }));
    }
    let native = Rc::new(Native::default());
    bubbles::start(
        native.clone(),
        native,
        count(),
        |ms| Box::pin(input_delay(Duration::from_millis(ms.into()))),
        Rc::new(palette::Windows {
            observe: |mode, queued, _| MODE.set((mode, queued)),
            feedback: workspace::feedback,
        }),
    )
}

/// A global shortcut may itself contain Ctrl and Alt. Never release the user's
/// keys synthetically. Wait for key-up and reject focus/clipboard changes.
pub(super) fn special(cx: &AsyncApp) -> bool {
    let (Some(field), Ok(initial), Some(session)) = (
        Field::read(),
        System.sequence(),
        DesktopWorkspace::application(),
    ) else {
        return false;
    };
    let serial = REQUEST.get().wrapping_add(1);
    REQUEST.set(serial);
    cx.spawn(async move |cx| {
        for _ in 0..175 {
            if serial != REQUEST.get()
                || !DesktopWorkspace::application()
                    .is_some_and(|current| Rc::ptr_eq(&session, &current))
            {
                return;
            }
            if Field::read() != Some(field) || System.sequence() != Ok(initial) {
                return;
            }
            if pin_panel::modifiers() == 0 && !key(VK_C) {
                bubbles::shortcut("special", None);
                return;
            }
            cx.background_executor()
                .timer(Duration::from_millis(12))
                .await;
        }
        workspace::feedback(
            label(
                "请松开快捷键后重试。",
                "Release the shortcut keys and try again.",
            )
            .into(),
        );
    })
    .detach();
    true
}

#[derive(Clone, Copy)]
struct Lease {
    field: Field,
    panel: i64,
}
#[derive(Default)]
struct Native {
    targets: RefCell<HashMap<u64, Lease>>,
}

impl TargetPort for Native {
    fn processing_focus(&self, frame: u64) -> bool {
        active::processing_focus(pin_panel::foreground()) == Some(frame)
    }

    fn target(&self, op: Op, ticket: u64, generation: i64) -> Option<Reading> {
        let lease = match op {
            Op::CopyTarget | Op::Acquire | Op::Shortcut | Op::Selection => {
                let field = Field::read()?;
                if field.pid == std::process::id() && !matches!(op, Op::CopyTarget) {
                    return None;
                }
                let lease = Lease { field, panel: 0 };
                self.targets.borrow_mut().insert(ticket, lease);
                lease
            }
            Op::Retain => {
                let lease = *self.targets.borrow().get(&(generation as u64))?;
                self.targets.borrow_mut().insert(ticket, lease);
                lease
            }
            Op::Release => {
                self.targets.borrow_mut().remove(&ticket);
                return None;
            }
            Op::Bind => {
                self.targets.borrow_mut().get_mut(&ticket)?.panel = generation;
                return None;
            }
            _ => *self.targets.borrow().get(&ticket)?,
        };
        let field = lease.field;
        let mut bounds = RECT::default();
        // SAFETY: the window and rect are borrowed only while reading the observation.
        let has_window = unsafe { GetWindowRect(field.top, &mut bounds) != 0 };
        let allowed_panel = lease.panel != 0
            && pin_panel::foreground() as i64 == lease.panel
            && matches!(op, Op::Inspect | Op::Validate | Op::Anchor);
        let app = clipboard::executable(field.pid);
        let selection = if matches!(op, Op::Selection | Op::Check | Op::Shortcut | Op::Locate)
            && bubbles::observe_keys(app.as_deref(), field.pid as i32, 0)
            && Field::read() == Some(field)
        {
            selection::read(field, !matches!(op, Op::Check))
        } else {
            None
        };
        let active = Field::read() == Some(field);
        let anchor = selection.as_ref().and_then(|s| s.anchor);
        Some(Reading {
            text: selection.map(|s| s.text),
            facts: Facts {
                pid: field.pid as i32,
                anchor: anchor.unwrap_or_default(),
                has_window,
                window: pin_panel::bounds(bounds),
                located: anchor.is_some(),
                current: active || (allowed_panel && field.current(lease.panel)),
                protected: !allowed_panel && clipboard::password_field(),
                ..Facts::default()
            },
            bundle: app.clone(),
            app,
            ..Reading::default()
        })
    }
    fn resume(&self, ticket: u64) -> bool {
        let lease = self.targets.borrow().get(&ticket).copied();
        lease.is_some_and(|l| pin_panel::modifiers() == 0 && l.field.focus(l.panel))
    }
    fn post(&self, ticket: u64, copy: bool, _text: bool, proof: &dyn Fn() -> bool) -> Post {
        let Some(lease) = self.targets.borrow().get(&ticket).copied() else {
            return Post::Lost;
        };
        if !copy && lease.field.pid == std::process::id() {
            return Post::Lost;
        }
        if clipboard::password_field() {
            return Post::Protected;
        }
        if pin_panel::modifiers() != 0 || Field::read() != Some(lease.field) {
            return Post::Lost;
        }
        if !proof() {
            return Post::Changed;
        }
        quick_paste::chord(if copy { VK_C } else { VK_V }, &|| {
            !clipboard::password_field()
                && pin_panel::modifiers() == 0
                && self
                    .targets
                    .borrow()
                    .get(&ticket)
                    .is_some_and(|t| t.field == lease.field)
                && Field::read() == Some(lease.field)
                && proof()
        })
    }
}

pub(super) fn thumbnail(bytes: &[u8]) -> Option<(String, Vec<u8>)> {
    let image = super::super::raster(bytes, true)?;
    Some((
        format!("{} × {} px", image.width, image.height),
        image.thumbnail,
    ))
}

impl Reader for Native {
    fn activity(&self) -> Activity {
        let pid = pid(pin_panel::foreground() as HWND);
        Activity {
            pid: pid as i32,
            bundle: clipboard::executable(pid),
            generation: count(),
            pressed: pin_panel::pressed(),
        }
    }
    fn authorized(&self, _: Option<&str>) -> bool {
        !clipboard::password_field()
    }
    fn displays(&self) -> (Vec<Rect>, Vec<Rect>) {
        let areas: Vec<_> = pin_panel::screens().iter().map(|s| s.area()).collect();
        (areas.clone(), areas)
    }
    fn editor(&self, panel: i64) -> Option<bubbles::surface::Editor> {
        quick_paste::capture(panel)
    }
    fn control(&self, _: Option<&str>, _: &str) {
        workspace::feedback(label("无法控制原应用。", "Unable to control the source app.").into())
    }
    fn generation(&self) -> Option<i64> {
        System.sequence().ok().map(|s| s.0 as i64)
    }
    fn header(&self) -> Option<Header> {
        clipboard::header()
    }
    fn position(&self) -> Rect {
        let p = pin_panel::mouse();
        Rect::new(p.x, p.y, 0., 0.)
    }
    fn read(&self) -> Result<andthen_application::input::output::NativeRead, ReadError> {
        clipboard::explicit(System.sequence().map_err(|_| ReadError::Denied)?).map_err(
            |e| match e {
                crate::platform::input::ReadError::Sensitive => ReadError::Sensitive,
                _ => ReadError::Unsupported,
            },
        )
    }
    fn recognize(
        &self,
        composite: Arc<[u8]>,
        markup: Option<Arc<[u8]>>,
        frame: Option<Arc<ClipboardFrame>>,
        qr: bool,
    ) -> bool {
        crate::recognition::clipboard(composite, markup, frame, qr)
    }
    fn vision(&self) -> Option<andthen_application::images::vision::Reader> {
        Some(scan::read)
    }
}

pub(crate) fn pin_clipboard_video(paths: &[String]) -> bool {
    let Some(mut cx) = scan::context() else {
        return false;
    };
    if !clipboard::movie(paths) {
        return false;
    }
    crate::playback::pin_video(paths[0].clone(), &mut cx);
    true
}

fn under_pointer() -> i64 {
    let mut point = POINT::default();
    // SAFETY: immediate non-owning hit test of a visible desktop point.
    unsafe {
        if GetCursorPos(&mut point) == 0 {
            return 0;
        }
        GetAncestor(WindowFromPoint(point), GA_ROOT) as isize as i64
    }
}

/// GPUI can collapse the panel before the next poll sees the key-down.
/// Record that same press so it cannot dismiss the underlying toolbar too.
pub(crate) fn processing_escape() {
    ESCAPE_HELD.set(true);
}

fn escape_pressed(down: bool, processing: bool) -> bool {
    !ESCAPE_HELD.replace(down) && down && !processing
}

/// Do not ask UI Automation for the selection on every ordinary click.
/// Mouse-up after a drag or double-click, Shift-click and selection
/// shortcuts are the only automatic probes.
#[derive(Default)]
struct Gestures {
    held: Option<(Point, bool)>,
    previous: Option<(Point, std::time::Instant)>,
    // The key and whether its press was sent to the selection monitor.
    shortcut: Option<(u16, bool)>,
    right: bool,
}
impl Gestures {
    fn focus_changed(&mut self) {
        // A held key cannot start or finish a selection in another window.
        *self = Self {
            shortcut: self.shortcut.map(|(key, _)| (key, false)),
            ..Self::default()
        };
    }

    fn selection(&mut self, key: Option<u16>, blocked: bool) -> Option<(i32, u16)> {
        if blocked {
            self.shortcut = key.map(|code| (code, false));
            return None;
        }
        let previous = self.shortcut;
        if key == previous.map(|(code, _)| code) {
            return None;
        }
        self.shortcut = key.map(|code| (code, true));
        match (key, previous) {
            (Some(code), _) => Some((5, code)),
            (None, Some((code, true))) => Some((6, code)),
            _ => None,
        }
    }

    fn update(&mut self, mode: i32, foreground: isize) {
        let left = key(VK_LBUTTON);
        let right = key(VK_RBUTTON);
        let toolbar = matches!(mode, 5 | 6);
        let processing = toolbar && active::processing_focus(foreground).is_some();
        let escape = (toolbar || ESCAPE_HELD.get()) && key(VK_ESCAPE);
        let dismiss = escape_pressed(escape, processing);
        let event = if left && self.held.is_none() {
            1
        } else if !left && self.held.is_some() {
            2
        } else if right && !self.right {
            3
        } else if dismiss {
            5
        } else {
            0
        };
        self.right = right;
        if event != 0 {
            let p = pin_panel::mouse();
            let target = if event == 5 { -1 } else { under_pointer() };
            if matches!(event, 1 | 3) {
                super::tips::outside(target as isize);
            }
            // GPUI can open a menu on click before this poll observes
            // button-up. Only a new press may dismiss that menu.
            let outside = if event == 2 {
                !active::pointer_hit(target, false)
            } else {
                !active::andthen_input_pointer(target)
            };
            let moved = |a: Point| (p.x - a.x).abs() > 2. || (p.y - a.y).abs() > 2.;
            let send = match event {
                1 => {
                    // SAFETY: reads the user's configured double-click interval.
                    let interval = Duration::from_millis(unsafe { GetDoubleClickTime() }.into());
                    let repeat = self
                        .previous
                        .is_some_and(|(a, t)| !moved(a) && t.elapsed() <= interval);
                    self.previous = Some((p, std::time::Instant::now()));
                    self.held = Some((p, repeat || key(VK_SHIFT)));
                    true
                }
                2 => self.held.take().is_some_and(|(a, force)| force || moved(a)),
                _ => true,
            };
            if outside && send {
                bubbles::gesture(
                    Gesture {
                        event,
                        mode,
                        escape,
                        ..Default::default()
                    },
                    Rect::new(p.x, p.y, 1., 1.),
                    0,
                );
            }
        }
        if !matches!(mode, 0 | 5 | 6) {
            self.shortcut = None;
            return;
        }
        let selecting = if key(VK_SHIFT) {
            [
                VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN, VK_HOME, VK_END, VK_PRIOR, VK_NEXT,
            ]
            .into_iter()
            .find(|k| key(*k))
        } else if key(VK_CONTROL) && !key(VK_MENU) && key(VK_A) {
            Some(VK_A)
        } else {
            None
        };
        if let Some((event, code)) =
            self.selection(selecting, processing || left || right || escape)
        {
            bubbles::gesture(
                Gesture {
                    event,
                    mode,
                    key: code,
                    selects: true,
                    ..Default::default()
                },
                Rect::default(),
                0,
            );
        }
    }
}
pub(super) fn install(cx: &AsyncApp) {
    cx.spawn(async move |cx| {
        let mut gestures = Gestures::default();
        let mut owner = pin_panel::foreground();
        loop {
            let busy =
                MODE.get() != (0, false) || gestures.held.is_some() || gestures.shortcut.is_some();
            cx.background_executor()
                .timer(Duration::from_millis(if busy { 24 } else { 55 }))
                .await;
            let current = pin_panel::foreground();
            // Foreground can be NULL between deactivation and activation.
            // That transition is not a switch to an external application.
            if current != owner && current != 0 {
                let pid = pid(current as HWND);
                if pid == 0 {
                    continue;
                }
                owner = current;
                gestures.focus_changed();
                if pid != std::process::id() {
                    super::tips::outside(owner);
                    bubbles::activated(pid as i32, std::process::id() as i32);
                }
            }
            gestures.update(MODE.get().0, current);
            let (mode, queued) = MODE.get();
            if mode != 0 || queued {
                use andthen_application::preferences::hotkeys::windows::{ALT, CTRL, SHIFT};
                let modifiers = pin_panel::modifiers();
                let held = (if modifiers & 8 != 0 { CTRL } else { 0 })
                    | (if modifiers & 4 != 0 { ALT } else { 0 })
                    | (if modifiers & 2 != 0 { SHIFT } else { 0 });
                if mode == 3 && modifiers & 1 != 0 {
                    bubbles::shortcut("closeInput", None);
                } else {
                    bubbles::pulse(mode, queued, held);
                }
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_selection_cannot_start_an_external_probe_even_across_focus_changes() {
        let mut gestures = Gestures::default();
        for code in [VK_A, VK_LEFT] {
            assert_eq!(gestures.selection(Some(code), true), None);
            gestures.focus_changed();
            assert_eq!(gestures.selection(Some(code), false), None);
            assert_eq!(gestures.selection(None, false), None);
            assert_eq!(gestures.selection(Some(code), false), Some((5, code)));
            assert_eq!(gestures.selection(None, false), Some((6, code)));
        }
        assert_eq!(gestures.selection(Some(VK_A), false), Some((5, VK_A)));
        gestures.focus_changed();
        assert_eq!(gestures.selection(None, false), None);
    }

    #[test]
    fn escape_closes_only_one_layer_in_either_event_order() {
        processing_escape();
        assert!(!escape_pressed(true, false));
        assert!(!escape_pressed(false, false));
        assert!(!escape_pressed(true, true));
        assert!(!escape_pressed(true, false));
        assert!(!escape_pressed(false, false));
        assert!(escape_pressed(true, false));
        assert!(!escape_pressed(true, false));
        assert!(!escape_pressed(false, false));
    }
}
