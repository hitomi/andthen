//! One desktop lifetime shared across displays. Each display gets its own
//! pixel destination, but they always see the same gesture and selection.
use super::{Content, STAGES, Selection, Stage, picker};
use crate::capture::{canvas, host, paint};
use crate::platform::pin_panel;
use andthen_application::capture::scene::{Lease, Retake};
use andthen_application::{
    capture::scene::{
        pointer,
        route::{Event, FLAGS, HOVER, KEY, Native, RELEASE, RESCAN, RIGHT},
    },
    markup::Artwork,
};
use andthen_core::{Rect, graphics::keyboard::Command};
use std::ffi::c_void;
use std::sync::Arc;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

struct Screens {
    tokens: Vec<u64>,
    active: Cell<usize>,
    scene: Lease,
    bounds: Vec<Rect>,
    top: f64,
    palette: u64,
    notice: Rc<host::notice::Desktop>,
    pins: Cell<bool>,
    loupe: Cell<bool>,
    format: Cell<picker::Format>,
    paused: Cell<bool>,
    tracking: RefCell<Option<gpui::Task<()>>>,
    screen_copy: RefCell<Option<gpui::Task<()>>>,
    retake: RefCell<Option<gpui::Task<()>>>,
    painting: Cell<bool>,
    dirty: Cell<bool>,
}

thread_local! {
    static DESKTOPS: RefCell<HashMap<u64, Rc<Screens>>> = RefCell::default();
}

fn create(lease: &Lease) -> u64 {
    let screens = super::windows::displays();
    let scene = lease.read();
    let rasters = scene.rasters();
    let count = rasters.len();
    if count == 0 {
        return 0;
    }
    let bounds = rasters
        .iter()
        .map(|r| {
            screens
                .iter()
                .find(|(screen, _)| *screen == r.frame)
                .map_or(r.frame, |(_, visible)| *visible)
        })
        .collect();
    let top = screens
        .first()
        .map_or_else(|| rasters[0].frame.top(), |(screen, _)| screen.top());
    let active = scene.active_monitor().min(count - 1);
    let tokens = rasters
        .iter()
        .enumerate()
        .map(|(index, raster)| {
            Stage::new(
                raster.frame,
                Content::Display {
                    scale: raster.scale,
                    selection: Default::default(),
                    marks: None,
                },
                index == active,
            )
            .reserve()
        })
        .collect::<Vec<_>>();
    drop(scene);
    let id = tokens[0];
    let desktop = Screens {
        tokens,
        scene: lease.clone(),
        bounds,
        top,
        palette: host::strip(lease),
        notice: Default::default(),
        pins: Cell::new(lease.read().pins()),
        loupe: Cell::new(true),
        format: Cell::default(),
        paused: Cell::new(true),
        tracking: RefCell::default(),
        screen_copy: RefCell::default(),
        retake: RefCell::default(),
        painting: Cell::new(false),
        dirty: Cell::new(false),
        active: Cell::new(active),
    };
    DESKTOPS.with_borrow_mut(|m| m.insert(id, Rc::new(desktop)));
    id
}

// Toggling pin visibility can change the frozen pixels under a stationary
// cursor. Re-sample after GPUI consumes that display's new base texture.
pub(super) fn inspecting(token: u64) -> Option<u64> {
    let p = picker::cursor(pin_panel::mouse());
    DESKTOPS.with_borrow(|m| {
        m.iter().find_map(|(&id, d)| {
            let index = d.tokens.iter().position(|t| *t == token)?;
            let scene = d.scene.read();
            (!d.paused.get() && scene.rasters().get(index)?.frame.contains(p)).then_some(id)
        })
    })
}

pub(super) fn format(id: u64) -> picker::Format {
    lookup(id).map(|d| d.format.get()).unwrap_or_default()
}

pub(super) fn following(id: u64) -> bool {
    lookup(id).is_some_and(|d| {
        let scene = d.scene.read();
        d.loupe.get()
            && !d.paused.get()
            && !scene.live()
            && !scene.historical()
            && !scene.refreshing()
    })
}

pub(super) fn picker(id: u64) -> Option<(u64, Lease)> {
    let d = lookup(id)?;
    (!d.paused.get()).then(|| (d.palette, d.scene.clone()))
}
pub(super) fn under(id: u64, p: andthen_core::Point) -> Option<(u64, Rect)> {
    let d = lookup(id)?;
    d.scene
        .read()
        .rasters()
        .iter()
        .zip(d.tokens.iter())
        .find_map(|(r, t)| r.frame.contains(p).then_some((*t, r.frame)))
}

fn lookup(id: u64) -> Option<Rc<Screens>> {
    DESKTOPS.with_borrow(|m| m.get(&id).cloned())
}

pub(crate) fn mounted(scene: &Lease) -> bool {
    DESKTOPS.with_borrow(|m| m.values().any(|d| d.scene.same(scene)))
}

fn current(scene: &Lease) -> Option<Rc<Screens>> {
    DESKTOPS.with_borrow(|m| {
        m.values()
            .find(|d| d.scene.same(scene) && !d.paused.get())
            .cloned()
    })
}

pub(in crate::capture) fn notice_area(scene: &Lease) -> Option<host::notice::Area> {
    let desktop = current(scene)?;
    let index = desktop.monitor();
    Some(host::notice::Area {
        view: desktop.notice.clone(),
        area: scene.read().rasters().get(index)?.frame,
        avoid: host::frame(desktop.palette).unwrap_or_default(),
        layer: super::DESKTOP_LEVEL,
    })
}

pub(crate) fn feedback(scene: &Lease, text: Option<&str>, progress: bool) {
    if !scene.read().refreshing()
        && let Some(view) = notice_area(scene)
    {
        view.update(text, progress, false);
    }
}

impl Screens {
    fn monitor(&self) -> usize {
        let index = self
            .scene
            .read()
            .active_monitor()
            .min(self.tokens.len() - 1);
        self.active.set(index);
        index
    }

    fn project(&self, animated: bool, hide: bool) -> bool {
        self.monitor();
        let selection = {
            let scene = self.scene.read();
            let focus = scene.focus(scene.rasters(), scene.historical());
            Selection {
                target: focus.target,
                dimensions: focus.dimensions,
                palette: if hide || focus.live { 0 } else { self.palette },
                live: focus.live,
                accepted: focus.accepted,
                historical: scene.historical(),
                animated,
            }
        };
        self.tokens
            .iter()
            .all(|&token| super::select(token, selection))
    }

    fn layout(&self, canvas: Option<&Artwork>) {
        // Canvas::sync owns notice invalidation. Moving the strip must not
        // dismiss a redaction warning issued by this very edit.
        if self.paused.get() || self.scene.read().live() {
            host::conceal_strip(self.palette);
        } else {
            let frame = self.bounds[self.monitor()];
            host::refresh(self.palette, &self.scene, canvas, frame);
        }
    }

    fn observing(&self) -> bool {
        !self.paused.get() && self.scene.read().live()
    }

    fn sample(&self) -> bool {
        if !self.observing() || self.scene.read().toolbar().0 || self.scene.read().gesture_active()
        {
            return false;
        }
        let windows = super::windows::current(self.top);
        let point = pin_panel::mouse();
        let option = pin_panel::modifiers() & 4 != 0;
        self.scene.change().observe_live(windows, point, option)
    }

    fn update_mode(&self) {
        self.tracking.borrow_mut().take();
        if self.observing() {
            self.sample();
            crate::overlay::defer_stage(super::Action::Watch(self.tokens[0]));
        }
    }
}

/// No idle polling. The single desktop owns the live-window timer only while
/// the modifier is held. A drag keeps its mouse-down window until release.
pub(super) fn watch(id: u64, cx: &mut gpui::App) {
    let Some(desktop) = lookup(id) else { return };
    if !desktop.observing() || desktop.tracking.borrow().is_some() {
        return;
    }
    let owner = Rc::downgrade(&desktop);
    let timer = cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(120))
                .await;
            let Some(desktop) = owner.upgrade() else {
                break;
            };
            if !desktop.observing() {
                break;
            }
            if desktop.sample() {
                desktop.project(false, false);
            }
        }
    });
    *desktop.tracking.borrow_mut() = Some(timer);
}

pub(crate) fn recover_window(scene: &Lease) {
    // A Space release during SCK acquisition updates the held key but
    // cannot replace the locked source. Reproject even with a still mouse.
    if let Some(desktop) = current(scene)
        && refresh(&desktop, None)
        && !desktop.paused.get()
        && !scene.read().live()
    {
        #[cfg(target_os = "macos")]
        objc2_app_kit::NSCursor::crosshairCursor().set();
    }
}

fn refresh(desktop: &Screens, canvas: Option<&Artwork>) -> bool {
    // A toolbar command, a failed live capture or a fresh frame can all
    // change the hovered target without producing a new mouse event.
    if canvas.is_none() && !desktop.scene.read().gesture_active() {
        let input = Event {
            phase: RESCAN,
            point: pin_panel::mouse(),
            option: pin_panel::modifiers() & 4 != 0,
            ..Default::default()
        };
        let update = desktop.scene.change().route(input, None, false);
        if update.native.sync {
            desktop.update_mode();
        }
    }
    desktop.layout(canvas);
    if !desktop.project(false, false) {
        return false;
    }
    // Losing the live window or removing the last mark can restore the base
    // without a pointer event. An obsolete paint job won't refresh it for us.
    if !canvas.is_some_and(Artwork::previewing) {
        picker::track(desktop.tokens[0], pin_panel::mouse(), false);
    }
    true
}

// Use the live compositor, including our own panels. The normal capture path
// would reuse the frozen pixels and replace the current editing session.
pub(super) fn copy_screen(
    id: u64,
    point: andthen_core::Point,
    intent: andthen_application::input::output::CopyIntent,
    cx: &mut gpui::App,
) {
    use crate::{library::label, platform};
    use andthen_application::{
        input::{output::Receipt, paste::native::copy_temporary_image},
        pages::delivery::media::Output,
    };
    let Some(desktop) = lookup(id).filter(|d| !d.paused.get()) else {
        return;
    };
    let task = cx.spawn(async move |cx| {
        let image = platform::freeze::snapshot_ui(point, cx).await;
        let Some(desktop) = lookup(id).filter(|d| !d.paused.get()) else {
            return;
        };
        let message = match image {
            None => label(
                "无法截取当前屏幕。",
                "Could not capture the current display.",
            ),
            Some(_) if !intent.current(&platform::System) => label(
                "剪贴板已更新，未覆盖新内容。",
                "Clipboard changed. Kept the newer contents.",
            ),
            Some(image) => match copy_temporary_image(
                Output::generated(image.png),
                image.bitmap.as_deref(),
                intent,
            ) {
                Receipt::Copied => label(
                    "已复制当前屏幕和截图界面",
                    "Copied this display including capture controls",
                ),
                Receipt::Unknown => label(
                    "复制结果未知，请先检查剪贴板。",
                    "Copy outcome unknown. Check the clipboard.",
                ),
                _ => label("无法写入剪贴板。", "Could not write to clipboard."),
            },
        };
        // Wait until the device has returned the frame before showing feedback.
        // A device includes its topmost row, whereas Rect::contains
        // includes the bottom edge. Keep seam feedback on the captured display.
        let row = andthen_core::Point::new(point.x, point.y.next_down());
        if let Some((_, area)) = under(id, row)
            && !desktop.paused.get()
            && !desktop.scene.read().refreshing()
        {
            desktop.notice.display(
                area,
                host::frame(desktop.palette).unwrap_or_default(),
                super::DESKTOP_LEVEL,
                message,
                false,
            );
        }
    });
    desktop.screen_copy.replace(Some(task));
}

// A missing strip may still be opening. Don't sample a desktop with
// an incomplete exclusion list, even before the first frame is painted.
pub(super) fn retake_panels(id: u64) -> Option<Vec<pin_panel::Panel>> {
    let d = lookup(id).filter(|d| !d.paused.get())?;
    let mut panels = STAGES.with_borrow(|m| {
        d.tokens
            .iter()
            .map(|token| m.get(token)?.window.clone())
            .collect::<Option<Vec<_>>>()
    })?;
    panels.push(host::strip_window(d.palette)?);
    Some(panels)
}

/// Run after the popup, tooltip, readout and status windows have closed.
pub(super) fn retake(id: u64, job: Retake, cx: &mut gpui::App) {
    let Some(d) = lookup(id) else { return };
    let scene = d.scene.clone();
    d.retake.replace(Some(cx.spawn(async move |cx| {
        if !job.pending(&scene) {
            return;
        }
        let desktop = match retake_panels(id) {
            Some(panels) => crate::platform::freeze::retake(&panels, cx).await,
            None => None,
        };
        crate::capture::freeze::replace_desktop(scene, job, desktop, cx).await;
    })));
}

pub(super) fn dispatch(
    scene: &Lease,
    canvas: Option<&Artwork>,
    desktop: u64,
    palette: u64,
    window: *mut c_void,
    event: Event,
) -> Native {
    let editor = desktop == 0;
    let surface = DESKTOPS.with_borrow(|m| m.get(&desktop).cloned());
    if !editor
        && !surface
            .as_ref()
            .is_some_and(|d| d.scene.same(scene) && !d.paused.get())
    {
        return Native::default();
    }
    let palette = surface.as_ref().map_or(palette, |d| d.palette);
    let panel = surface.as_ref().and_then(|s| {
        STAGES.with_borrow(|m| {
            s.tokens.iter().find_map(|token| {
                let stage = m.get(token)?;
                let p = stage.window.as_ref()?;
                (!stage.hidden && !stage.retiring && p.borrowed() == window).then(|| p.clone())
            })
        })
    });
    if !matches!(event.phase, RELEASE | RESCAN)
        && panel.is_none()
        && (!matches!(event.phase, KEY | FLAGS) && !editor
            || !host::key_target(palette, window, event.code))
    {
        return Native::default();
    }
    if !editor && scene.read().refreshing() {
        if event.phase == KEY && event.code == 27 {
            close(scene);
        }
        return Native {
            consume: true,
            ..Default::default()
        };
    }
    if matches!(event.phase, pointer::DOWN | RIGHT) && host::dismiss(palette) {
        return Native {
            consume: true,
            ..Native::default()
        };
    }
    // Native glyph layout can reenter the host. Clone only the document
    // handle, then take the two mutable borrows for the gesture itself.
    let canvas = canvas.cloned();
    let sizes = if event.phase == pointer::DOWN
        && let Some(art) = canvas.as_ref()
    {
        let Some(bounds) = art.metrics() else {
            return Native {
                consume: true,
                ..Default::default()
            };
        };
        Some(bounds)
    } else {
        None
    };
    let mut event = event;
    event.editing_text = canvas.as_ref().is_some_and(Artwork::editing_text);
    event.cropping = editor && andthen_application::markup::viewport::cropping(palette);
    let mut update = scene.change().route(
        event,
        canvas
            .as_ref()
            .map(Artwork::change)
            .as_deref_mut()
            .map(|c| (c, sizes.as_deref().unwrap_or_default())),
        editor,
    );
    if !editor && event.phase == KEY {
        let command = update.native.command;
        if let Some(d) = &surface
            && (command == Command::ToggleLoupe as u8 || command == Command::CycleColorFormat as u8)
        {
            if command == Command::ToggleLoupe as u8 {
                d.loupe.set(!d.loupe.get());
            } else {
                d.format.set(d.format.get().next());
            }
            picker::track(desktop, event.point, false);
            return update.native;
        }
        if command == Command::RefreshCapture as u8 {
            if let Some(job) = Retake::begin(scene) {
                picker::hide(desktop);
                scene.dismiss_readout();
                host::prepare_retake(palette);
                host::notice::clear(scene);
                crate::overlay::defer_stage(super::Action::Retake(desktop, job));
            }
            return Native {
                consume: true,
                ..Default::default()
            };
        }
        let camera = crate::capture::freeze::Desktop(scene.clone());
        if update.native.quick_confirm {
            scene.confirm_display(&camera, update.native.frame);
            return Native {
                consume: true,
                ..Default::default()
            };
        }
        if scene.nudge(&camera, update.native.command) {
            return Native {
                consume: true,
                failed: surface.as_ref().is_some_and(|s| !s.project(false, false)),
                ..Default::default()
            };
        }
    }
    if !editor
        && update.native.command == andthen_core::graphics::keyboard::Command::CopyScreen as u8
    {
        crate::overlay::defer_stage(super::Action::CopyScreen(
            desktop,
            event.point,
            crate::platform::copy_intent(),
        ));
        return Native {
            consume: true,
            ..Default::default()
        };
    }
    if update.native.stop {
        scene.dismiss_readout();
    }
    if !editor
        && matches!(
            update.native.action,
            pointer::Action::Snap | pointer::Action::Region
        )
    {
        crate::platform::select_pixels(
            scene,
            update.native.frame,
            event.point,
            update.native.action == pointer::Action::Snap,
        );
        // Keep the drag preview on the screen until the worker atomically
        // accepts the new projection or restores the previous selection.
        update.native.repaint = false;
        return update.native;
    }
    if !editor && update.native.action == pointer::Action::Confirm {
        if canvas.as_ref().is_some_and(|art| !art.edit_state().1) {
            scene.submit(andthen_application::capture::delivery::Destination::DoubleClick);
        }
        return Native {
            consume: true,
            ..Native::default()
        };
    }
    if !editor && update.native.action == pointer::Action::Live {
        if canvas.is_none() {
            crate::platform::capture_window(scene);
        }
        return Native {
            consume: true,
            ..Default::default()
        };
    }
    if update.native.action == pointer::Action::Sample {
        picker::track(if editor { palette } else { desktop }, event.point, true);
        return Native {
            consume: true,
            ..Native::default()
        };
    }
    if editor && event.phase == HOVER && scene.read().picking() {
        picker::track(palette, event.point, false);
    }
    if !editor
        && event.phase == KEY
        && update.native.command == andthen_core::graphics::keyboard::Command::Previous as u8
    {
        crate::platform::previous_region(scene);
        return Native {
            consume: true,
            ..Default::default()
        };
    }
    if update.native.command == andthen_core::graphics::keyboard::Command::Pick as u8 {
        host::command(palette, "picker", "", "");
        return Native {
            consume: true,
            ..Default::default()
        };
    }
    if update.native.command == andthen_core::graphics::keyboard::Command::Escape as u8 {
        host::escape(palette, false);
        return Native {
            consume: true,
            ..Native::default()
        };
    }
    let confirm = update.native.command == andthen_core::graphics::keyboard::Command::Confirm as u8;
    if event.phase == KEY || confirm {
        let handled = host::keyboard(
            palette,
            update.native.command,
            update.native.shape,
            canvas.as_ref(),
        );
        if confirm {
            // A just-released selection may have no visible strip yet.
            // A retired editor must never publish through the desktop route.
            if !handled && !editor && canvas.as_ref().is_some_and(|art| !art.edit_state().1) {
                scene.submit(andthen_application::capture::edit::CONFIRM);
            }
            return Native {
                consume: true,
                ..Native::default()
            };
        }
        if handled {
            update.native.command = 0;
        }
    }
    if let Some(surface) = surface {
        if update.native.sync {
            surface.update_mode();
        }
        // The active display changes only while aiming at an empty canvas.
        // Never re-enter the native host with a borrowed scene.
        if (update.native.sync || update.native.refresh) && !update.hide_bar {
            surface.layout(canvas.as_ref());
            update.native.refresh = false;
        }
        if let Some(motion) = update.projection {
            update.native.failed = !surface.project(motion, update.hide_bar);
        }
    }
    if update.hide_bar {
        host::conceal_strip(palette);
    }
    if !editor
        && (update.native.sync || matches!(event.phase, pointer::MOVE_TO | pointer::UP | HOVER))
    {
        picker::track(desktop, event.point, false);
    }
    if let Some(art) = canvas.as_ref() {
        host::label_event(palette, art, panel.as_ref(), &mut update.native);
    }
    if event.phase == pointer::DOWN
        && !canvas.as_ref().is_some_and(Artwork::editing_text)
        && let Some(panel) = panel
    {
        panel.show(true, 1., false, true);
    }
    update.native
}

fn set_paused(id: u64, paused: bool) {
    // Showing or hiding a key surface may re-enter through AppKit.
    if let Some(desktop) = lookup(id) {
        desktop.paused.set(paused);
        desktop.update_mode();
        if paused {
            picker::hide(id);
            desktop.screen_copy.borrow_mut().take();
            desktop.notice.clear();
            host::conceal_strip(desktop.palette);
        }
        let target = desktop.tokens[desktop.active.get()];
        for &token in &desktop.tokens {
            super::hide_surface(token, paused, token == target);
        }
    }
}

fn retire(id: u64, pinned: Rect, motion: bool, relocating: bool) {
    if let Some(desktop) = DESKTOPS.with_borrow_mut(|m| m.remove(&id)) {
        desktop.paused.set(true);
        desktop.retake.borrow_mut().take();
        desktop.screen_copy.borrow_mut().take();
        desktop.tracking.borrow_mut().take();
        desktop.notice.clear();
        super::picker::end(id);
        if relocating {
            host::retire_strip(desktop.palette);
        } else {
            host::end(desktop.palette);
        }
        for &token in &desktop.tokens {
            super::retire(token, pinned, motion);
        }
    }
}

fn find(scene: &Lease) -> Option<Rc<Screens>> {
    DESKTOPS.with_borrow(|m| m.values().find(|d| d.scene.same(scene)).cloned())
}
pub(crate) fn picker_id(scene: &Lease) -> Option<u64> {
    find(scene).map(|s| s.tokens[0])
}
pub(super) fn active() -> Option<(u64, Lease)> {
    DESKTOPS.with_borrow(|m| {
        m.iter()
            .find(|(_, d)| !d.paused.get())
            .map(|(id, d)| (*id, d.scene.clone()))
    })
}
pub(super) fn contains(id: u64, window: *mut c_void) -> bool {
    lookup(id).is_some_and(|s| {
        STAGES.with_borrow(|m| {
            s.tokens.iter().any(|t| {
                m.get(t)
                    .and_then(|s| s.window.as_ref())
                    .is_some_and(|p| p.borrowed() == window)
            })
        })
    })
}
pub(super) fn lost(token: u64) {
    let scene = DESKTOPS.with_borrow(|m| {
        m.values()
            .find(|s| s.tokens.contains(&token))
            .map(|s| s.scene.clone())
    });
    if let Some(scene) = scene {
        close(&scene)
    }
}

pub(crate) fn install(scene: &Lease, frames: Vec<Arc<gpui::RenderImage>>) -> bool {
    if frames.is_empty() || scene.read().rasters().len() != frames.len() {
        return false;
    }
    if let Some(s) = find(scene) {
        let same = STAGES.with_borrow(|m| {
            let live = scene.read();
            s.tokens.len() == frames.len()
                && s.tokens.iter().zip(live.rasters()).all(|(id, r)| {
                    m.get(id).is_some_and(|v| {
                        v.frame == r.frame
                            && matches!(v.content,Content::Display{scale,..} if scale==r.scale)
                    })
                })
        });
        if scene.read().historical()
            && let Some(editor) = scene.editor()
        {
            super::label::park(&editor.art);
        }
        if !same {
            retire(s.tokens[0], Rect::default(), false, true)
        }
    }
    let Some(s) = find(scene).or_else(|| lookup(create(scene))) else {
        return false;
    };
    for (token, image) in s.tokens.iter().zip(frames) {
        crate::raster::put(*token, 0, image);
    }
    true
}
pub(crate) fn apply(scene: &Lease, base: Arc<image::RgbaImage>) {
    let Some(art) = canvas::current(scene)
        .map(|c| c.art.clone())
        .or_else(|| paint::blank(&base))
    else {
        close(scene);
        return;
    };
    if let Some(d) = find(scene) {
        d.set_marks(None)
    }
    let document = scene.install_document(art, base);
    canvas::Canvas::attach(scene, &document);
    document.sync(true);
    repaint(scene)
}
fn project_tile(area: Rect, size: (u32, u32), tile: Rect) -> Rect {
    let sx = area.width / f64::from(size.0);
    let sy = area.height / f64::from(size.1);
    Rect::new(
        area.x + tile.x * sx,
        area.y + tile.y * sy,
        tile.width * sx,
        tile.height * sy,
    )
}
pub(crate) fn repaint(scene: &Lease) {
    let Some(d) = current(scene) else { return };
    let pins = scene.read().pins();
    if d.pins.get() != pins && !scene.read().historical() {
        let frames = crate::platform::freeze::frames(scene, pins);
        if !install(scene, frames) {
            close(scene);
            return;
        }
        if !current(scene).is_some_and(|live| Rc::ptr_eq(&live, &d)) {
            return show(scene);
        }
        d.pins.set(pins);
    }
    let canvas = canvas::current(scene);
    match canvas.as_ref() {
        Some(c) if c.art.previewing() => queue_paint(&d, c),
        _ => {
            d.dirty.set(false);
            d.set_marks(None);
        }
    }
    if !refresh(&d, canvas.as_ref().map(|c| &c.art)) {
        close(scene)
    }
}
impl Screens {
    fn set_marks(&self, marks: Option<(&Arc<gpui::RenderImage>, (u32, u32), Rect)>) {
        let live = self.scene.read();
        for (&token, r) in self.tokens.iter().zip(live.rasters()) {
            if let Some((texture, size, tile)) = marks
                && let Some(piece) = live.selection().intersection(r.frame)
            {
                // Use the same raster transform as pointer hit testing. Scales,
                // sampling origins and rounding may differ between displays.
                let center = andthen_core::Point::new(
                    piece.x + piece.width / 2.,
                    piece.y + piece.height / 2.,
                );
                let source = andthen_core::Point::new(size.0.into(), size.1.into());
                let area = if live.historical() {
                    live.selection()
                } else {
                    andthen_core::graphics::desktop::canvas_at(
                        live.rasters(),
                        live.selection(),
                        source,
                        center,
                    )
                    .0
                };
                let frame = project_tile(area, size, tile);
                if frame.intersection(r.frame).is_some() {
                    crate::raster::put(token, 1, texture.clone());
                    super::tile(token, Some((frame, texture)));
                    continue;
                }
            }
            crate::raster::take(token, 1);
            super::tile(token, None)
        }
    }
}
// Keep one in-flight raster per desktop. Mouse moves only dirty the pending
// frame. Commit and recognition always read their own sealed revisions.
fn queue_paint(d: &Rc<Screens>, c: &Rc<canvas::EditorSession>) {
    if d.painting.get() {
        d.dirty.set(true);
        return;
    }
    let (Some(cx), Some(draw)) = (
        crate::platform::async_app(),
        paint::tile(&c.art, c.base.clone()),
    ) else {
        return paint_error(&d.scene);
    };
    d.painting.set(true);
    d.dirty.set(false);
    let desktop = Rc::downgrade(d);
    let owner = Rc::downgrade(c);
    let revision = c.art.edit_state().0;
    cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move { draw().map(|(image, bounds)| (canvas::texture(image), bounds)) })
            .await;
        let Some(d) = desktop.upgrade() else { return };
        d.painting.set(false);
        if d.paused.get() {
            return;
        }
        let Some(c) = canvas::current(&d.scene).filter(|c| c.art.previewing()) else {
            return;
        };
        if owner.ptr_eq(&Rc::downgrade(&c)) && c.art.edit_state().0 == revision {
            if let Some((texture, tile)) = result {
                d.set_marks(Some((&texture, c.base.dimensions(), tile)));
                for &token in &d.tokens {
                    super::refresh(token);
                }
                picker::track(d.tokens[0], pin_panel::mouse(), false);
            } else {
                paint_error(&d.scene)
            }
        }
        if d.dirty.get() {
            queue_paint(&d, &c)
        }
    })
    .detach();
}
fn paint_error(scene: &Lease) {
    feedback(
        scene,
        Some(crate::library::label(
            "无法更新标注预览，选区已保留。",
            "Couldn't refresh the preview. Your selection is preserved.",
        )),
        false,
    )
}
pub(crate) fn pause(scene: &Lease) {
    if let Some(id) = picker_id(scene) {
        set_paused(id, true)
    }
}
pub(super) fn resume_draft(token: u64) {
    let Some(d) = lookup(token) else { return };
    if d.paused.get() || !d.scene.read().historical() {
        return;
    }
    let Some(editor) = d.scene.editor().filter(|e| e.art.editing_text()) else {
        return;
    };
    let panel = STAGES.with_borrow(|m| m.get(&token)?.window.clone());
    if let Some(parent) = panel {
        let selection = d.scene.read().selection();
        super::label::remount(&editor.art, d.palette, parent, selection)
    }
}
pub(crate) fn show(scene: &Lease) {
    if let Some(id) = picker_id(scene) {
        set_paused(id, false);
        repaint(scene);
        resume_draft(id);
        #[cfg(target_os = "macos")]
        super::input::cursor(scene.read().live());
    }
}
pub(crate) fn pin_close(scene: &Lease) {
    let frame = scene.read().selection();
    finish(scene, frame);
}
pub(crate) fn close(scene: &Lease) {
    finish(scene, Rect::default())
}
fn finish(scene: &Lease, pinned: Rect) {
    if !scene.retire() {
        return;
    }
    if let Some(id) = picker_id(scene) {
        retire(id, pinned, super::input::motion(), false);
        #[cfg(target_os = "macos")]
        objc2_app_kit::NSCursor::arrowCursor().set();
    }
    crate::platform::freeze::dismiss(scene)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tile_uses_bottom_left_selection_origin_across_displays() {
        let area = Rect::new(-120., -150., 320., 190.);
        assert_eq!(
            project_tile(area, (640, 380), Rect::new(100., 60., 200., 96.)),
            Rect::new(-70., -120., 100., 48.)
        );
    }
}
