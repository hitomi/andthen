//! One toolbar per capture surface. A popup and its source bar observe a
//! single frame. GPUI owns all three window types, including their close and focus routes.
#[cfg(feature = "editor-probe")]
pub mod interaction;
pub(crate) mod notice;
use super::{Bar, State};
use andthen_application::{
    capture::{
        Operation,
        delivery::Destination,
        edit::Edit,
        scene::{Lease, Scene, WeakLease},
    },
    editor::menu::Projection,
    markup::{Artwork, PointerLayout, portable::Restored, tools::Toolbar, viewport},
    workspace::DesktopWorkspace,
};
use andthen_core::{Point, Rect, graphics::selection::andthen_capture_toolbar};
use std::{cell::RefCell, collections::HashMap};

#[derive(Default)]
struct Palette {
    bar: Bar,
    bounds: Rect,
    frame: Rect,
    menu: Menu,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Menu {
    #[default]
    Closed,
    Style,
    Tools,
    More,
    Templates(Option<usize>),
}

impl Menu {
    fn page(self) -> &'static str {
        match self {
            Self::Closed => "bar",
            Self::Style => "style",
            Self::Tools => "tools",
            Self::More => "more",
            Self::Templates(_) => "templates",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Strip,
    Editor,
    Pin,
}

impl Bar {
    fn project(
        &self,
        scene: &Scene,
        edit: Option<&Edit>,
        kind: Kind,
        bounds: Rect,
        tools: Option<Toolbar>,
    ) -> Self {
        let (busy, detected) = scene.toolbar();
        let editing = kind != Kind::Strip;
        let copied = edit.is_some_and(Edit::copied_text);
        let mut bar = Self {
            compact: !editing && bounds.width < 786.,
            narrow: !editing && bounds.width < 490.,
            selected: tools.is_some(),
            display_mode: scene.display_mode(),
            confirm: if kind == Kind::Pin {
                crate::library::label("完成", "Done")
            } else if copied {
                crate::library::label("仅保存截图", "Save screenshot only")
            } else {
                crate::library::label("复制并保存", "Copy & save")
            }
            .into(),
            picking: scene.picking(),
            frozen: !scene.historical() && !editing,
            editing,
            window: scene.has_target(),
            pins: scene.pins(),
            detected,
            copied,
            busy,
            ..Self::default()
        };
        if let Some(tools) = tools {
            bar.use_tools(tools);
        }
        let profile = DesktopWorkspace::application()
            .and_then(|app| app.preferences.get().map(|p| p.capture()));
        bar.preferences(profile.unwrap_or_default());
        if !editing && bar.selected && !bar.picking {
            let spare = (bounds.width as usize).saturating_sub(bar.extent("bar") + 12);
            bar.templates = self.templates.project(scene.revision(), spare);
        }
        bar
    }
}

#[derive(Default)]
struct Layout {
    frame: Rect,
    key: bool,
}

impl Palette {
    fn toggle(&mut self, next: Menu) -> Layout {
        self.menu = if next == self.menu {
            Menu::Closed
        } else {
            next
        };
        if self.menu == Menu::Closed {
            return Layout::default();
        }
        let anchor = Rect::new(
            self.frame.right() - 210.,
            self.frame.y,
            92.,
            self.frame.height,
        );
        let height = match self.menu {
            Menu::Templates(index) => {
                let room = (self.frame.y - self.bounds.y).max(self.bounds.top() - self.frame.top());
                self.bar.templates.height(index).min((room - 7.).max(54.))
            }
            _ => self.bar.extent(self.menu.page()) as f64,
        };
        let mut frame = andthen_capture_toolbar(Point::new(278., height), self.bounds, anchor);
        let start = match self.menu {
            Menu::More => self.frame.right() - frame.width,
            Menu::Templates(_) => frame.x,
            _ => self.frame.x + 48.,
        };
        frame.x = start
            .max(self.bounds.x)
            .min(self.bounds.right() - frame.width);
        Layout {
            frame,
            key: self.menu == Menu::Style,
        }
    }
}

use crate::{
    capture::{
        canvas::{self, Canvas},
        paint, stage,
    },
    overlay,
    platform::pin_panel::Panel,
};
use std::{ffi::c_void, rc::Rc, sync::Arc};

pub(crate) struct Pointer {
    point: Point,
    count: u32,
    shift: bool,
    option: bool,
}
struct Popup {
    id: u64,
    frame: Rect,
    key: bool,
    window: Option<Panel>,
}
struct Surface {
    transient: Rc<notice::Desktop>,
    receipt: Option<Rc<notice::Mount>>,
    tooltip: Option<notice::Tooltip>,
    scene: Lease,
    origin: Option<WeakLease>,
    layout: Option<Rc<PointerLayout>>,
    palette: Palette,
    generation: u64,
    pending: bool,
    drawing: bool,
    wheel_expiry: Option<gpui::Task<()>>,
    minimum: Point,
    window: Option<Panel>,
    popup: Option<Popup>,
    editing: bool,
    kind: Kind,
    suspended: bool,
    shown: bool,
}
impl Surface {
    fn editor(&self) -> bool {
        self.kind != Kind::Strip
    }
    fn source_panel(&self, source: u64) -> Option<Panel> {
        if let Some(popup) = self.popup.as_ref().filter(|p| p.id == source) {
            popup.window.clone()
        } else {
            self.window.clone()
        }
    }
    fn new(scene: Lease, kind: Kind) -> Self {
        Self {
            transient: Default::default(),
            receipt: None,
            tooltip: None,
            palette: Palette::default(),
            scene,
            origin: None,
            layout: None,
            generation: 1,
            pending: false,
            drawing: false,
            wheel_expiry: None,
            minimum: Point::default(),
            window: None,
            popup: None,
            editing: false,
            kind,
            suspended: false,
            shown: false,
        }
    }
}
thread_local! { static SURFACES:RefCell<HashMap<u64,Surface>>=RefCell::default(); }
fn root(token: u64) -> Option<u64> {
    SURFACES.with_borrow(|m| {
        if m.contains_key(&token) {
            return Some(token);
        }
        m.iter()
            .find_map(|(id, s)| s.popup.as_ref().filter(|p| p.id == token).map(|_| *id))
    })
}

// The strip and its popups receive their own moves. Only inspect the
// underlying frame here; a toolbar event must never enter a canvas gesture.
pub(in crate::capture) fn track_loupe(
    source: u64,
    position: gpui::Point<gpui::Pixels>,
    w: &gpui::Window,
) {
    let Some(id) = root(source) else { return };
    let Some((scene, panel)) = SURFACES.with_borrow(|m| {
        let s = m
            .get(&id)
            .filter(|s| !s.editor() && s.shown && !s.suspended)?;
        Some((s.scene.clone(), s.source_panel(source)?))
    }) else {
        return;
    };
    let Some(desktop) = stage::picker_id(&scene) else {
        return;
    };
    let ratio = panel.dpi_ratio();
    let x = f32::from(position.x) as f64 * ratio;
    let y = f32::from(w.viewport_size().height - position.y) as f64 * ratio;
    stage::picker::track(
        desktop,
        panel.screen_rect(Rect::new(x, y, 0., 0.)).origin(),
        false,
    );
}

pub(in crate::capture) fn picker_editor(
    id: u64,
) -> Option<(andthen_application::capture::scene::Lease, Panel)> {
    SURFACES.with_borrow(|m| {
        let s = m.get(&id).filter(|s| s.editor() && !s.suspended)?;
        Some((s.layout.as_ref()?.scene.clone(), s.window.clone()?))
    })
}
pub(in crate::capture) fn picked(id: u64, selected: bool) {
    if selected {
        escape(id, false);
    } else {
        close(id);
    }
}

pub(in crate::capture) fn escape(id: u64, cancel: bool) {
    use andthen_core::graphics::session::Dismiss;
    let Some((layout, scene, menu)) = SURFACES.with_borrow(|m| {
        let s = m.get(&id)?;
        Some((s.layout.clone(), s.scene.clone(), s.popup.is_some()))
    }) else {
        return;
    };
    let decision = if let Some(layout) = layout.as_ref() {
        let crop = viewport::cropping(id);
        layout.scene.escape(
            menu,
            crop,
            layout.composing(),
            layout.art.nondefault_tool(),
            cancel,
        )
    } else {
        scene.escape(menu, false, false, false, cancel)
    };
    match decision {
        Dismiss::Ignore | Dismiss::Recognition | Dismiss::Feedback => (),
        Dismiss::Menu => {
            dismiss(id);
        }
        Dismiss::Session => close(id),
        Dismiss::Crop => crop(id, "cancelCrop"),
        Dismiss::Text => {
            if let Some(layout) = layout {
                crate::capture::stage::label::finish_text(&layout.art, false);
            }
        }
        Dismiss::Picker => change_mode(id, true),
        Dismiss::Drag | Dismiss::Tool => {
            if let Some(layout) = layout {
                layout.art.clear_tool();
            }
            redraw(id);
        }
    }
}

pub(in crate::capture) fn frame(token: u64) -> Option<Rect> {
    SURFACES.with_borrow(|m| {
        m.get(&token)
            // Only the floating strip is an obstacle for a loupe. An editor
            // owns an inline toolbar and may move after its initial placement.
            .filter(|s| !s.editor() && s.shown && !s.suspended)
            .map(|s| s.palette.frame)
    })
}
/// A probe and copy receipt update only the GPUI surface that owns this
/// scene. No window activation or native invalidation is necessary.
pub(crate) fn recognition_changed(lease: &andthen_application::capture::scene::Lease, hint: bool) {
    let targets = SURFACES.with_borrow_mut(|m| {
        m.iter_mut()
            .filter_map(|(&id, s)| {
                let layout = s
                    .layout
                    .as_ref()
                    .filter(|layout| layout.scene.same(lease))?;
                let scene = lease.read();
                s.palette.bar = s.palette.bar.project(
                    &scene,
                    scene.edit(),
                    s.kind,
                    s.palette.bounds,
                    Some(layout.art.read().toolbar()),
                );
                let hint = hint
                    && !scene.refreshing()
                    && s.shown
                    && !s.suspended
                    && !layout.composing()
                    && !viewport::cropping(id);
                Some((id, s.popup.as_ref().map(|p| p.id), hint))
            })
            .collect::<Vec<_>>()
    });
    for (id, popup, hint) in targets {
        overlay::refresh(id);
        if let Some(token) = popup {
            overlay::refresh(token);
        }
        if hint {
            notice::detected(id);
        }
    }
}

pub(in crate::capture) fn state(token: u64) -> Option<State> {
    let id = root(token)?;
    SURFACES.with_borrow(|m| {
        let s = m.get(&id)?;
        let p = &s.palette;
        let mut state = State::default();
        if s.editor() {
            state.mode = "editor".into();
            state.editor_bar = Some(p.bar.clone());
        } else {
            state.mode = if token == id { "bar" } else { p.menu.page() }.into();
            state.bar = p.bar.clone();
            if let Menu::Templates(index) = p.menu {
                state.template_options = index;
            }
        }
        Some(state)
    })
}

pub(in crate::capture) fn editor_target(window: *mut c_void) -> Option<(u64, Lease, Artwork)> {
    SURFACES.with_borrow(|m| {
        m.iter().find_map(|(&id, s)| {
            if !s.editor() || !s.shown || s.suspended || s.window.as_ref()?.borrowed() != window {
                return None;
            }
            Some((id, s.scene.clone(), s.layout.as_ref()?.art.clone()))
        })
    })
}

pub(in crate::capture) fn key_target(id: u64, window: *mut c_void, code: u8) -> bool {
    SURFACES.with_borrow(|m| {
        let Some(s) = m.get(&id).filter(|s| !s.suspended) else {
            return false;
        };
        if s.window.as_ref().is_some_and(|p| p.borrowed() == window) {
            return !s.editor() || !s.editing;
        }
        s.popup
            .as_ref()
            .and_then(|p| p.window.as_ref())
            .is_some_and(|p| p.borrowed() == window && (!s.editing || code == 27))
    })
}

pub(in crate::capture) fn prepare_retake(id: u64) {
    dismiss(id);
    notice::mount(id, None);
    SURFACES.with_borrow_mut(|m| {
        if let Some(s) = m.get_mut(&id) {
            s.palette.bar.busy = true;
            s.palette.bar.hint =
                crate::library::label("正在刷新截图…", "Refreshing screenshot…").into();
        }
    });
    overlay::refresh(id);
}

pub(in crate::capture) fn strip_window(id: u64) -> Option<Panel> {
    SURFACES.with_borrow(|m| {
        m.get(&id)
            .filter(|s| !s.editor() && !s.suspended)?
            .window
            .clone()
    })
}

pub(in crate::capture) fn conceal_strip(id: u64) {
    let panel = SURFACES.with_borrow_mut(|m| {
        let s = m.get_mut(&id).filter(|s| !s.editor())?;
        s.suspended = true;
        s.window.clone()
    });
    dismiss(id);
    hide(panel);
}

pub(crate) fn has_editors() -> bool {
    DesktopWorkspace::application().is_some_and(|app| app.editors.has_independent())
}

pub(crate) fn close_editors() {
    let ids = SURFACES.with_borrow(|m| {
        m.iter()
            .filter_map(|(&id, s)| (s.kind == Kind::Editor).then_some(id))
            .collect::<Vec<_>>()
    });
    for id in ids {
        close(id);
    }
}

fn cascade(screen: Rect) -> Rect {
    // Tokens are monotonic. Include pending windows while GPUI is mounting them
    // and use live frames for editors moved between displays by the user.
    let editors = SURFACES.with_borrow(|m| {
        m.iter()
            .filter(|(_, s)| s.kind == Kind::Editor)
            .map(|(&id, s)| (id, s.window.clone(), s.palette.frame))
            .collect::<Vec<_>>()
    });
    editors
        .into_iter()
        .filter_map(|(id, panel, initial)| {
            let frame = panel.map_or(initial, |p| p.frame());
            screen
                .contains(Point::new(
                    frame.x + frame.width / 2.,
                    frame.y + frame.height / 2.,
                ))
                .then_some((id, frame))
        })
        .max_by_key(|v| v.0)
        .map(|(_, frame)| frame)
        .unwrap_or_default()
}

pub(crate) fn focus_editor(id: u64, visible: bool) {
    let panel = SURFACES.with_borrow_mut(|m| {
        let s = m.get_mut(&id)?;
        // A second edit request can arrive while the pin is still
        // rendering. Its first successful presentation will focus it.
        if !s.editor() || !s.shown {
            return None;
        }
        s.suspended = !visible;
        s.window.clone()
    });
    if visible {
        if let Some(panel) = panel {
            panel.bring_forward();
        }
    } else {
        hide(panel);
    }
}

/// The worker returns only decoded, immutable content. A fresh viewport
/// and undo history are created once the request's owner has been checked.
pub(crate) struct Decoded {
    pixels: Arc<image::RgbaImage>,
    layers: Restored,
}

impl Decoded {
    pub(crate) fn read(bytes: &[u8], marks: Option<&[u8]>) -> Option<Self> {
        let pixels = crate::platform::decode_full(bytes)?;
        let layers = Restored::decode(pixels.width(), pixels.height(), marks)?;
        Some(Self {
            pixels: Arc::new(pixels),
            layers,
        })
    }

    pub(crate) fn layers(self) -> (Arc<image::RgbaImage>, Artwork) {
        (self.pixels, self.layers.artwork(paint::measure))
    }

    pub(crate) fn open(self, edit: Edit) -> bool {
        let Some(app) = DesktopWorkspace::application() else {
            return false;
        };
        let (base, art) = self.layers();
        let Some(scene) = app.editors.open(Some(edit), art, base) else {
            return false;
        };
        mount_editor(overlay::reserve(), Kind::Editor, scene, None)
    }
}

pub(crate) fn open_admitted(edit: andthen_application::content::media::Edit) -> bool {
    let Some((edit, art, base)) = edit.into_editor() else {
        return false;
    };
    let Some(scene) =
        DesktopWorkspace::application().and_then(|app| app.editors.open(Some(edit), art, base))
    else {
        return false;
    };
    mount_editor(overlay::reserve(), Kind::Editor, scene, None)
}

fn drawing_display(preferred: Option<Rect>) -> Option<(Rect, f64)> {
    let screens = crate::platform::pin_panel::drawing_displays();
    let mouse = crate::platform::pin_panel::mouse();
    screens
        .iter()
        .find(|(frame, _, _)| Some(*frame) == preferred)
        .or_else(|| screens.iter().find(|(frame, _, _)| frame.contains(mouse)))
        .or_else(|| screens.first())
        .map(|(_, area, scale)| (*area, *scale))
}

fn detach(parent: &Lease) -> bool {
    let Some(scene) = DesktopWorkspace::application().and_then(|app| app.editors.detach(parent))
    else {
        return false;
    };
    let preferred = {
        let state = parent.read();
        state.rasters().get(state.active_monitor()).map(|r| r.frame)
    };
    let id = overlay::reserve();
    if !mount_editor(id, Kind::Editor, scene, preferred) {
        return false;
    }
    // The selection remains available until the first editor texture is
    // ready. A failed GPUI mount or failed render restores the old stage.
    SURFACES.with_borrow_mut(|m| {
        if let Some(s) = m.get_mut(&id) {
            s.origin = Some(parent.downgrade());
        }
    });
    parent.dismiss_readout();
    stage::pause(parent);
    true
}

pub(crate) fn mount_pin(id: u64, art: Artwork, base: Arc<image::RgbaImage>) -> bool {
    let Some(scene) =
        DesktopWorkspace::application().and_then(|app| app.editors.open(None, art, base))
    else {
        return false;
    };
    mount_editor(id, Kind::Pin, scene, None)
}

fn mount_editor(id: u64, kind: Kind, scene: Lease, preferred: Option<Rect>) -> bool {
    let (Some((screen, backing)), Some(document)) = (drawing_display(preferred), scene.editor())
    else {
        scene.retire();
        return false;
    };
    let art = document.art.clone();
    let prior = if kind == Kind::Pin {
        Rect::default()
    } else {
        cascade(screen)
    };
    let viewport::Placement { frame, minimum } =
        viewport::placement(&art.read(), screen, prior, backing);
    if !overlay::markup(id, true, frame.width as f32, frame.height as f32) {
        scene.retire();
        return false;
    }
    Canvas::attach(&scene, &document);
    let mut surface = Surface::new(scene.clone(), kind);
    surface.layout = Some(Rc::new(PointerLayout::new(art, scene)));
    surface.minimum = minimum;
    surface.palette.frame = frame;
    SURFACES.with_borrow_mut(|m| m.insert(id, surface));
    true
}

fn image_error(scene: &Lease) {
    notice::native_error(
        scene,
        crate::library::label(
            "无法读取或生成图像，请检查原件。",
            "Can’t read or create the image. Check the original.",
        ),
    );
}

fn choose_watermark(id: u64, initial: bool, cx: &mut gpui::App) {
    let Some(layout) = mounted(id, true) else {
        return;
    };
    let revision = layout.art.edit_state();
    cx.spawn(async move |cx| {
        let result = crate::platform::choose_watermark(cx).await;
        if !mounted(id, false).is_some_and(|l| Rc::ptr_eq(&layout, &l))
            || layout.art.edit_state() != revision
            || layout.scene.read().toolbar().0
            || viewport::cropping(id)
        {
            return;
        }
        match result {
            Ok(Some(bytes)) if layout.art.watermark(&bytes) => {}
            other => {
                if initial {
                    layout.art.clear_tool();
                }
                if !matches!(other, Ok(None)) {
                    image_error(&layout.scene);
                }
            }
        }
        redraw(id);
    })
    .detach();
}

pub(crate) fn present(scene: &Lease, op: Operation) {
    let Some(id) = SURFACES.with_borrow(|m| {
        m.iter()
            .find_map(|(&id, s)| (s.editor() && s.scene.same(scene)).then_some(id))
    }) else {
        return;
    };
    match op {
        Operation::Suspend => focus_editor(id, false),
        Operation::Recover | Operation::RetainFocus => {
            focus_editor(id, true);
            relayout(id);
        }
        Operation::Prepare | Operation::Release => relayout(id),
        Operation::Close | Operation::PinClose => end(id),
        _ => {}
    }
}

pub(in crate::capture) fn wheel(id: u64, point: Point, value: &str) {
    let Some(layout) = mounted(id, false) else {
        return;
    };
    if let Some(view) = notice::area(&layout.scene) {
        view.wheel(point, value);
    }
    if let Some(cx) = crate::platform::async_app() {
        let weak = Rc::downgrade(&layout);
        let timer = cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(900))
                .await;
            if let Some(layout) = weak.upgrade()
                && mounted(id, false).is_some_and(|live| Rc::ptr_eq(&live, &layout))
                && layout.art.end_wheel()
            {
                redraw(id);
            }
        });
        SURFACES.with_borrow_mut(|m| {
            if let Some(surface) = m.get_mut(&id) {
                surface.wheel_expiry = Some(timer);
            }
        });
    }
}

pub(in crate::capture) fn relayout(id: u64) {
    schedule(id, false)
}

pub(in crate::capture) fn redraw(id: u64) {
    schedule(id, true);
}

fn schedule(id: u64, changed: bool) {
    let Some((scene, editor, queue)) = SURFACES.with_borrow_mut(|m| {
        let s = m.get_mut(&id)?;
        if changed {
            s.generation = s.generation.wrapping_add(1);
        }
        let queue = s.editor() && !s.pending && !s.drawing;
        s.pending = s.editor();
        Some((s.scene.clone(), s.editor(), queue))
    }) else {
        return;
    };
    if changed && let Some(canvas) = canvas::current(&scene) {
        canvas.sync(false);
    }
    if !editor {
        stage::repaint(&scene);
    } else if queue {
        overlay::defer_markup(Action::Draw(id));
    }
}

// One rendering task per window. Pointer bursts coalesce while the worker
// is painting. Resizes, zoom, pan and crop handles reuse the full texture.
fn render_editor(id: u64, cx: &mut gpui::App) {
    let Some((scene, window, pin, generation)) = SURFACES.with_borrow_mut(|m| {
        let s = m.get_mut(&id).filter(|s| s.editor() && !s.drawing)?;
        s.pending = false;
        if s.suspended {
            return None;
        }
        Some((
            s.scene.clone(),
            s.window.clone()?,
            s.kind == Kind::Pin,
            s.generation,
        ))
    }) else {
        return;
    };
    let Some(canvas) = canvas::current(&scene) else {
        return;
    };
    let bounds = window.frame();
    let size = Point::new(bounds.width, bounds.height);
    let Some(plan) = paint::viewport(&canvas.art, id, size, window.scale(), generation, pin) else {
        return render_failed(id, &scene);
    };
    let Some((snapshot, ticket)) = plan else {
        return project_editor(id, &scene, 0, None);
    };
    let base = canvas.base.clone();
    let state = canvas.art.edit_state();
    let cropping = viewport::cropping(id);
    SURFACES.with_borrow_mut(|m| {
        if let Some(s) = m.get_mut(&id) {
            s.drawing = true;
        }
    });
    let weak = scene.downgrade();
    cx.spawn(async move |cx| {
        let image = cx
            .background_executor()
            .spawn(async move {
                let mut pixels = (*base).clone();
                snapshot
                    .paint(&mut pixels, paint::stamp)
                    .then(|| canvas::texture(pixels))
            })
            .await;
        let Some(scene) = weak.upgrade() else { return };
        let Some((pending, current)) = SURFACES.with_borrow_mut(|m| {
            let s = m.get_mut(&id).filter(|s| s.scene.same(&scene))?;
            s.drawing = false;
            Some((s.pending, s.generation == generation))
        }) else {
            return;
        };
        if pending {
            overlay::defer_markup(Action::Draw(id));
        }
        // A previous draft of the same live stroke may still be shown to
        // keep up with a long drag, never a prior document or crop.
        let Some(canvas) = canvas::current(&scene) else {
            return;
        };
        if canvas.art.edit_state() != state
            || viewport::cropping(id) != cropping
            || (!current && !scene.read().gesture_active())
        {
            if !pending {
                relayout(id);
            }
            return;
        }
        if image.is_some() {
            project_editor(id, &scene, ticket, image);
        } else if !pending {
            render_failed(id, &scene);
        }
    })
    .detach();
}

fn render_failed(id: u64, scene: &Lease) {
    if SURFACES.with_borrow(|m| m.get(&id).is_some_and(|s| !s.shown)) {
        end(id);
    }
    image_error(scene);
}

fn project_editor(id: u64, scene: &Lease, ticket: u64, image: Option<Arc<gpui::RenderImage>>) {
    let Some((window, attach)) = SURFACES.with_borrow(|m| {
        let s = m.get(&id).filter(|s| !s.suspended && s.scene.same(scene))?;
        Some((s.window.clone()?, !s.shown))
    }) else {
        return;
    };
    let Some(canvas) = canvas::current(scene) else {
        return;
    };
    if ticket != 0 && !viewport::displayed(id, ticket) {
        return;
    }
    if let Some(image) = image {
        crate::raster::put(id, 0, image);
    }
    if let Some((source, _)) = viewport::label_geometry(id) {
        scene.editor_frame(window.screen_rect(source));
    }
    if attach {
        canvas.sync(true);
    }
    refresh(id, scene, Some(&canvas.art), window.frame());
}

pub(in crate::capture) fn strip(scene: &Lease) -> u64 {
    let id = overlay::reserve();
    SURFACES.with_borrow_mut(|m| m.insert(id, Surface::new(scene.clone(), Kind::Strip)));
    id
}

pub(in crate::capture) fn refresh(
    id: u64,
    lease: &Lease,
    canvas: Option<&Artwork>,
    bounds: Rect,
) -> bool {
    let current = lease.read().edit().cloned();
    let edit = current.as_ref();
    let tools = canvas.map(|art| art.read().toolbar());
    let pending = SURFACES.with_borrow_mut(|m| {
        let s = m.get_mut(&id)?;
        if !s.scene.same(lease) {
            return None;
        }
        if s.editor()
            && let Some(layout) = s.layout.as_ref()
            && !canvas.is_some_and(|art| layout.art.same(art))
        {
            return None;
        }
        if let Some(canvas) = canvas {
            if !s
                .layout
                .as_ref()
                .is_some_and(|l| l.art.same(canvas) && l.scene.same(lease))
            {
                s.layout = Some(Rc::new(PointerLayout::new(canvas.clone(), lease.clone())));
            }
        } else {
            s.layout = None;
        }
        let scene = lease.read();
        s.palette.bar = s.palette.bar.project(&scene, edit, s.kind, bounds, tools);
        s.palette.bounds = bounds;
        let mut started = false;
        if !s.editor() {
            // A drag may start while live mode has no strip. Don't reveal
            // the new strip until the selection settles.
            if !s.shown && scene.gesture_active() {
                return None;
            }
            let frame = andthen_capture_toolbar(
                Point::new(s.palette.bar.extent("bar") as f64, 44.),
                bounds,
                scene.selection(),
            );
            if !s.shown {
                if !overlay::markup(id, false, frame.width as f32, frame.height as f32) {
                    return None;
                }
                started = true;
            }
            if s.palette.frame != frame {
                s.tooltip = None;
                s.palette.frame = frame;
            }
        }
        let reveal = !s.shown || (!s.editor() && s.suspended && !scene.gesture_active());
        if reveal && !s.editor() {
            s.suspended = false;
        }
        s.shown = true;
        Some((
            started,
            reveal,
            s.editor(),
            s.palette.frame,
            s.popup.as_ref().map(|v| v.id),
            s.window.clone(),
        ))
    });
    let Some((started, reveal, editing, frame, popup, window)) = pending else {
        return false;
    };
    if let Some(art) = canvas.filter(|art| art.editing_text()) {
        let geometry = editing.then(|| viewport::label_geometry(id)).flatten();
        crate::capture::stage::label::layout(art, geometry);
    }
    notice::mount(id, edit);
    if !started {
        overlay::refresh(id)
    }
    if let Some(token) = popup {
        overlay::refresh(token);
    }
    if !editing && let Some(panel) = window {
        panel.place(frame);
        if reveal {
            panel.show(true, 1., false, false);
        }
    }
    if reveal && editing {
        overlay::defer_markup(Action::Show(id));
    }
    if editing && SURFACES.with_borrow(|m| m.get(&id).is_some_and(|s| s.kind == Kind::Pin)) {
        crate::pin::managed::changed_edit(id);
    }
    true
}

pub(crate) fn minimum(id: u64) -> gpui::Size<gpui::Pixels> {
    let p = SURFACES.with_borrow(|m| m.get(&id).map(|s| s.minimum).unwrap_or_default());
    gpui::size(gpui::px(p.x as f32), gpui::px(p.y as f32))
}
pub(crate) fn ready(token: u64, w: &gpui::Window) -> bool {
    let Some(id) = root(token) else { return false };
    let editor = SURFACES.with_borrow(|m| m[&id].editor());
    let panel = if editor {
        Panel::editor(w)
    } else {
        Panel::attach(w, if token == id { 25 } else { 26 })
    };
    let Some(window) = panel else { return false };
    let placement = SURFACES.with_borrow_mut(|m| {
        let s = m.get_mut(&id)?;
        if token == id {
            s.window = Some(window.clone());
            Some((s.palette.frame, false))
        } else {
            let p = s.popup.as_mut()?;
            p.window = Some(window.clone());
            Some((p.frame, p.key))
        }
    });
    let Some((frame, key)) = placement else {
        return false;
    };
    if !editor {
        window.input_panel(key);
    }
    window.place(frame);
    if token == id {
        notice::ready(id);
    }
    overlay::defer_markup(Action::Opened(token));
    true
}
fn hide(window: Option<Panel>) {
    if let Some(panel) = window {
        panel.show(false, 1., false, false);
    }
}
pub(crate) fn end(id: u64) {
    unmount(id, false)
}
pub(in crate::capture) fn retire_strip(id: u64) {
    unmount(id, true)
}
fn unmount(id: u64, keep_text: bool) {
    let Some(s) = SURFACES.with_borrow_mut(|m| m.remove(&id)) else {
        return;
    };
    if !keep_text && let Some(layout) = &s.layout {
        stage::label::finish_text(&layout.art, false);
    }
    if s.kind == Kind::Pin {
        crate::pin::managed::dismiss_edit(id);
    }
    crate::capture::stage::picker::end(id);
    notice::unmount(s.receipt);
    s.transient.clear();
    hide(s.window);
    if let Some(menu) = s.popup {
        hide(menu.window);
        overlay::close(menu.id);
    }
    if s.kind != Kind::Strip {
        s.scene.release_editor();
        viewport::release(id);
    }
    overlay::close(id);
    if let Some(parent) = s.origin.and_then(|v| v.upgrade())
        && stage::mounted(&parent)
    {
        stage::show(&parent);
    }
}
pub(crate) fn closed(token: u64) {
    let Some(id) = root(token) else { return };
    if token != id {
        dismiss(id);
    } else {
        close(id);
    }
}

fn close(id: u64) {
    let Some((editor, scene)) = SURFACES.with_borrow(|m| {
        let s = m.get(&id)?;
        Some((s.editor(), s.scene.clone()))
    }) else {
        return;
    };
    if editor {
        end(id);
    } else {
        stage::close(&scene);
    }
}
pub(crate) fn allow_close(token: u64) -> bool {
    if let Some(id) = root(token) {
        if token != id {
            dismiss(id);
        } else {
            command(id, "close", "", "");
        }
        return false;
    }
    true
}
pub(in crate::capture) fn dismiss(id: u64) -> bool {
    let menu = SURFACES.with_borrow_mut(|m| {
        let s = m.get_mut(&id)?;
        s.tooltip = None;
        let old = s.popup.take()?;
        s.editing = false;
        s.palette.menu = Menu::Closed;
        Some(old)
    });
    let Some(menu) = menu else { return false };
    hide(menu.window);
    overlay::close(menu.id);
    true
}
fn expand(id: u64, next: Menu) {
    let old = SURFACES.with_borrow_mut(|m| {
        let s = m.get_mut(&id)?;
        if s.editor() {
            return None;
        }
        s.tooltip = None;
        let old = s.popup.take();
        s.editing = false;
        let layout = s.palette.toggle(next);
        if s.palette.menu != Menu::Closed {
            let token = overlay::reserve();
            let frame = layout.frame;
            if overlay::markup(token, false, frame.width as f32, frame.height as f32) {
                s.popup = Some(Popup {
                    id: token,
                    frame,
                    key: layout.key,
                    window: None,
                });
            } else {
                s.palette.menu = Menu::Closed;
            }
        }
        old
    });
    if let Some(old) = old {
        hide(old.window);
        overlay::close(old.id);
    }
}

// Deliver after leaving the GPUI update. AppKit may enter a nested runloop;
// queued actions from a dismissed popup are intentionally not retargeted.
pub(crate) enum Action {
    Presented(u64),
    Process(
        Box<(
            andthen_application::content::Selection,
            andthen_application::capture::delivery::Transfer,
        )>,
    ),
    Render(Box<crate::capture::canvas::Render>),
    Load(u64, Edit, Arc<[u8]>),
    Resize(u64),
    Draw(u64),
    Watermark(u64, bool),
    Opened(u64),
    Show(u64),
    Command(u64, String, String, String),
    Template {
        token: u64,
        menu: Projection,
        revision: u64,
        index: usize,
        option: Option<usize>,
    },
    Gesture(u64, &'static str, Pointer),
}
pub(crate) fn command(token: u64, op: &str, field: &str, value: &str) {
    if op == "editing" {
        if let Some(id) = root(token) {
            SURFACES.with_borrow_mut(|m| {
                if let Some(s) = m.get_mut(&id) {
                    s.editing = field == "1"
                        && (s.editor() || s.popup.as_ref().is_some_and(|p| p.key && p.id == token));
                }
            });
        }
        return;
    }
    overlay::defer_markup(Action::Command(
        token,
        op.into(),
        field.into(),
        value.into(),
    ));
}
pub(crate) fn pointer(
    token: u64,
    phase: &'static str,
    p: gpui::Point<gpui::Pixels>,
    modifiers: gpui::Modifiers,
    count: usize,
) {
    overlay::defer_markup(Action::Gesture(
        token,
        phase,
        Pointer {
            point: Point::new(f32::from(p.x) as f64, f32::from(p.y) as f64),
            count: count as u32,
            shift: modifiers.shift,
            option: modifiers.alt,
        },
    ));
}
impl Action {
    pub(crate) fn apply(self, cx: &mut gpui::App) {
        match self {
            Self::Render(render) => render.start(cx),
            Self::Process(request) => {
                let (selection, transfer) = *request;
                let transfer = std::rc::Rc::new(transfer);
                let current = transfer.clone();
                crate::operations::open_selection(
                    selection,
                    move || current.current(),
                    move || transfer.accept(),
                    cx,
                );
            }
            Self::Presented(id) => {
                let origin = SURFACES.with_borrow_mut(|m| m.get_mut(&id)?.origin.take());
                if let Some(parent) = origin.and_then(|v| v.upgrade()) {
                    crate::platform::freeze::retain_focus();
                    stage::close(&parent);
                }
            }
            Self::Load(owner, edit, image) => {
                if DesktopWorkspace::generation() != Some(owner) {
                    return;
                }
                cx.spawn(async move |cx| {
                    let decoded = cx
                        .background_executor()
                        .spawn(async move { Decoded::read(&image, None) })
                        .await;
                    if DesktopWorkspace::generation() == Some(owner)
                        && !decoded.is_some_and(|picture| picture.open(edit))
                    {
                        overlay::defer_stage(stage::Action::Feedback(
                            crate::library::label(
                                "无法打开图片，请重试。",
                                "Could not open the image. Try again.",
                            )
                            .into(),
                        ));
                    }
                })
                .detach();
            }
            Self::Resize(id) => {
                stage::picker::hide(id);
                schedule(id, false);
            }
            Self::Draw(id) => render_editor(id, cx),
            Self::Watermark(id, initial) => choose_watermark(id, initial, cx),
            Self::Opened(token) => {
                let Some(id) = root(token) else { return };
                let Some((panel, editor, key)) = SURFACES.with_borrow(|m| {
                    let s = m.get(&id)?;
                    if id == token {
                        if s.suspended {
                            return None;
                        }
                        Some((s.window.clone()?, s.editor(), false))
                    } else {
                        let p = s.popup.as_ref()?;
                        Some((p.window.clone()?, false, p.key))
                    }
                }) else {
                    return;
                };
                if editor {
                    render_editor(id, cx);
                } else {
                    panel.show(true, 1., false, key);
                }
            }
            Self::Show(id) => {
                if let Some(panel) =
                    SURFACES.with_borrow(|m| m.get(&id).filter(|s| !s.suspended)?.window.clone())
                {
                    panel.bring_forward();
                }
            }
            Self::Gesture(id, phase, pointer) => {
                gesture(id, phase, pointer);
            }
            Self::Command(token, op, field, value) => execute(token, &op, &field, &value),
            Self::Template {
                token,
                menu,
                revision,
                index,
                option,
            } => choose_template(token, menu, revision, index, option),
        }
    }
}
pub(in crate::capture) fn label_changed(
    id: u64,
    label: &andthen_application::markup::label::Label,
) {
    if SURFACES.with_borrow(|m| {
        m.get(&id)
            .and_then(|s| s.layout.as_ref())
            .is_some_and(|l| label.belongs_to(&l.art))
    }) {
        redraw(id);
    }
}

pub(in crate::capture) fn invalid_number(id: u64) {
    if let Some(layout) = SURFACES.with_borrow(|m| m.get(&id)?.layout.clone()) {
        notice::native_error(
            &layout.scene,
            crate::library::label(
                "请输入 0 – 99999 的整数，或按 Esc 取消。",
                "Enter an integer from 0 to 99999 or press Esc to cancel.",
            ),
        );
    }
}

fn invalid_layout(layout: &PointerLayout) {
    notice::native_error(
        &layout.scene,
        crate::library::label(
            "标注版本不受支持或数据已损坏，保留原件，未覆盖任何标注。",
            "Unsupported or damaged markup. Original kept. Annotations weren’t overwritten.",
        ),
    );
}

/// Both the per-display overlay and the independent editor enter here.
/// The stage owns the inline draft. The viewport only paints the document.
pub(in crate::capture) fn label_event(
    id: u64,
    art: &Artwork,
    panel: Option<&Panel>,
    out: &mut andthen_application::capture::scene::route::Native,
) {
    use crate::capture::stage::label;
    use andthen_application::capture::scene::pointer::Action;
    if out.action == Action::FinishText {
        out.action = Action::Ignore;
        label::finish_text(art, true);
        return;
    }
    if out.art == 0 || !art.editing_text() {
        return;
    }
    let surface = SURFACES.with_borrow(|m| {
        let s = m.get(&id)?;
        let l = s.layout.as_ref()?;
        l.art
            .same(art)
            .then(|| (s.editor(), s.window.clone(), l.scene.clone()))
    });
    let Some((editor, window, scene)) = surface else {
        art.abandon_label();
        return;
    };
    let opened = if editor {
        window
            .zip(viewport::label_geometry(id))
            .is_some_and(|(parent, (image, bounds))| label::open(id, art, parent, image, bounds))
    } else if let Some(parent) = panel {
        let origin = parent.screen_rect(Rect::default());
        let frame = parent.frame();
        let bounds = Rect::new(0., 0., frame.width, frame.height);
        let image = Rect::new(
            out.frame.x - origin.x,
            out.frame.y - origin.y,
            out.frame.width,
            out.frame.height,
        );
        label::open(id, art, parent.clone(), image, bounds)
    } else {
        false
    };
    out.art = 0;
    if opened {
        redraw(id);
    } else {
        art.abandon_label();
        notice::native_error(
            &scene,
            crate::library::label(
                "无法在图片上输入文字，请重新点击图片。",
                "Can’t type on the image. Click it again.",
            ),
        );
    }
}

fn gesture(id: u64, phase: &str, pointer: Pointer) {
    use andthen_application::capture::scene::{
        pointer::{DOWN, MOVE_TO, UP},
        route::Event as Input,
    };
    use viewport::Crop;
    let Some((layout, window)) = SURFACES.with_borrow(|m| {
        let s = m.get(&id)?;
        if !s.editor() || s.suspended || s.palette.bar.busy || s.scene.read().toolbar().0 {
            return None;
        }
        Some((s.layout.clone()?, s.window.clone()?))
    }) else {
        return;
    };
    if phase == "move" && layout.scene.read().picking() {
        crate::capture::stage::picker::track(id, crate::platform::pin_panel::mouse(), false);
        return;
    }
    let (phase, movement) = match phase {
        "down" => (DOWN, Crop::Down(pointer.point)),
        "drag" => (MOVE_TO, Crop::Drag(pointer.point)),
        "up" => (UP, Crop::Up(pointer.point)),
        _ => return,
    };
    if let Some(changed) = viewport::adjust_crop(id, movement) {
        if changed {
            overlay::refresh(id);
        }
        return;
    }
    let pressed = phase == DOWN;
    if layout.scene.read().gesture_active() == pressed {
        return;
    }
    let metrics = if pressed {
        let Some(bounds) = layout.art.metrics() else {
            return;
        };
        Some(bounds)
    } else {
        None
    };
    let Some(local) = viewport::local_point(id, pointer.point) else {
        return;
    };
    let origin = window.screen_rect(Rect::default());
    let point = Point::new(origin.x + local.x, origin.y + local.y);
    // Glyph layout and converting a point are native operations. A cancelled
    // edit must not deliver its pointer event to a newly fitted surface.
    if !SURFACES.with_borrow(|m| {
        m.get(&id).is_some_and(|s| {
            !s.suspended && s.layout.as_ref().is_some_and(|l| Rc::ptr_eq(l, &layout))
        })
    }) {
        return;
    }
    let input = Input {
        phase,
        point,
        pixels: layout.pixels(),
        clicks: pointer.count as usize,
        shift: pointer.shift,
        option: pointer.option,
        editing_text: layout.composing(),
        ..Default::default()
    };
    let mut result = layout.scene.change().route(
        input,
        Some((
            &mut layout.art.change(),
            metrics.as_deref().unwrap_or_default(),
        )),
        true,
    );
    // Focus, IME and repaint may dispatch new commands on this same stack.
    // No mutable borrow of the scene, artwork or registry crosses that edge.
    if result.native.command == andthen_core::graphics::keyboard::Command::Confirm as u8 {
        submit(id, andthen_application::capture::edit::CONFIRM);
        return;
    }
    if result.native.action == andthen_application::capture::scene::pointer::Action::Sample {
        crate::capture::stage::picker::track(id, point, true);
        return;
    }
    label_event(id, &layout.art, None, &mut result.native);
    if result.native.stop {
        layout.scene.dismiss_readout();
    }
    if result.native.art != 0 || result.native.repaint || result.native.refresh {
        redraw(id);
    }
}

fn mounted(id: u64, finish: bool) -> Option<Rc<PointerLayout>> {
    let layout = SURFACES.with_borrow(|m| {
        let s = m.get(&id).filter(|s| !s.suspended)?;
        s.layout.clone()
    })?;
    if layout.composing() && finish {
        if !crate::capture::stage::label::finish_text(&layout.art, true) {
            return None;
        }
        // A number edit can reject commit or a text edit can retire this
        // window. Neither case should mutate the old or the next canvas.
        if layout.composing()
            || !SURFACES.with_borrow(|m| {
                m.get(&id).is_some_and(|s| {
                    !s.suspended && s.layout.as_ref().is_some_and(|l| Rc::ptr_eq(l, &layout))
                })
            })
        {
            return None;
        }
    }
    Some(layout)
}

// A desktop may enter sampling before the first selection. Attached
// canvases must finish marked text and survive the resulting refresh first.
fn change_mode(id: u64, picker: bool) {
    use andthen_application::capture::scene::PinsChange;
    if viewport::cropping(id) {
        return;
    }
    let Some((scene, editor, empty)) = SURFACES.with_borrow(|m| {
        let s = m.get(&id).filter(|s| !s.suspended)?;
        Some((s.scene.clone(), s.editor(), s.layout.is_none()))
    }) else {
        return;
    };
    if !empty && mounted(id, true).is_none() {
        return;
    }
    if picker {
        let token = if editor {
            id
        } else if let Some(token) = stage::picker_id(&scene) {
            token
        } else {
            return;
        };
        let Some(active) = scene.toggle_picker() else {
            return;
        };
        if active {
            if let Some(canvas) = canvas::current(&scene) {
                if !canvas.sample(token) {
                    scene.stop_picker();
                    stage::picker::end(token);
                    image_error(&scene);
                }
            } else {
                stage::picker::track(token, crate::platform::pin_panel::mouse(), false);
            }
        } else {
            stage::picker::end(token);
        }
        relayout(id);
    } else {
        match scene.switch_pins() {
            PinsChange::Recompose => crate::platform::recompose_pixels(&scene),
            PinsChange::Refresh => {
                stage::repaint(&scene);
            }
            PinsChange::Unavailable => {
                overlay::defer_stage(crate::capture::stage::Action::Feedback(
                    crate::library::label(
                        "无法取得同一时刻的贴窗，请重新截图。",
                        "Pinned windows were unavailable for this frame. Take another screenshot.",
                    )
                    .into(),
                ))
            }
            PinsChange::Ignored => {}
        }
    }
}

// A crop draft is live even before the renderer presents its first frame.
// Mask gestures, keyboard input and submission must all see the same draft.
fn crop(id: u64, action: &str) {
    let Some(layout) = mounted(id, action == "crop") else {
        return;
    };
    match action {
        "crop" if !viewport::cropping(id) && layout.scene.prepare_crop() => {
            notice::clear(&layout.scene);
            layout.art.clear_tool();
            if viewport::begin_crop(id, &layout.art) {
                redraw(id);
            }
        }
        "applyCrop" if viewport::cropping(id) => apply_crop(id, &layout, None),
        "cancelCrop" if viewport::cropping(id) => {
            viewport::cancel_crop(id);
            redraw(id);
        }
        _ => {}
    }
}

// Every revision addresses the same immutable source. No crop bitmap or
// second undo stack is needed, including when undo grows the visible area.
fn apply_crop(id: u64, layout: &PointerLayout, restore: Option<bool>) {
    use viewport::CropStatus;
    let Some(source) = canvas::current(&layout.scene) else {
        return;
    };
    let bounds = Rect::new(
        0.,
        0.,
        source.base.width().into(),
        source.base.height().into(),
    );
    let valid = |rect| bounds.encloses(rect);
    let status = match restore {
        Some(redo) => viewport::restore(&layout.art, redo, valid),
        None => viewport::finish_crop(id, &layout.art, valid),
    };
    match status {
        CropStatus::Committed | CropStatus::Unchanged => redraw(id),
        CropStatus::Invalid => notice::native_error(
            &layout.scene,
            crate::library::label(
                "无法裁剪，请重新框选。",
                "Couldn’t crop the image. Select the area again.",
            ),
        ),
        CropStatus::MissingPixels => image_error(&layout.scene),
    }
}

pub(in crate::capture) fn submit(id: u64, destination: impl Into<Destination>) {
    use crate::capture::stage::label::{AfterComposition, wait_for_ime};
    let destination = destination.into();
    if mounted(id, false)
        .is_some_and(|l| wait_for_ime(&l.art, AfterComposition::Deliver(destination.clone())))
    {
        return;
    }
    let Some(layout) = mounted(id, true) else {
        return;
    };
    if viewport::cropping(id) {
        return;
    }
    if matches!(
        destination,
        Destination::Command(andthen_application::capture::edit::CONFIRM)
    ) && SURFACES.with_borrow(|m| m.get(&id).is_some_and(|s| s.kind == Kind::Pin))
    {
        crate::pin::managed::finish_edit(id);
        return;
    }
    notice::clear(&layout.scene);
    layout.scene.submit(destination);
}

fn mounted_command(id: u64, op: &str, field: &str, value: &str) {
    use andthen_application::markup::Update;
    let Some(layout) = mounted(id, op != "style") else {
        return;
    };
    if matches!(op, "ocr" | "qr") {
        if viewport::cropping(id) {
            return;
        }
        let cursor = crate::platform::pin_panel::mouse();
        let mut anchor = Rect::new(cursor.x - 6., cursor.y - 15., 12., 30.);
        if let Some(frame) = frame(id) {
            anchor.y = frame.y;
            anchor.height = frame.height;
        }
        if !layout.scene.recognize(anchor, op == "qr") {
            notice::read_failed(id);
        }
        return;
    }
    if op == "zoom" {
        if let Ok(amount) = field.parse::<f64>()
            && viewport::control(id, viewport::ZOOM, amount, Point::default())
        {
            relayout(id);
        }
        return;
    }
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let time = START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_secs_f64();
    match layout.command(op, field, value, time) {
        Update::None => {}
        Update::RestorePixels { redo } => apply_crop(id, &layout, Some(redo)),
        Update::InvalidLayout => invalid_layout(&layout),
        Update::Redraw => redraw(id),
        Update::Watermark => {
            redraw(id);
            overlay::defer_markup(Action::Watermark(id, true));
        }
    }
}

pub(in crate::capture) fn keyboard(id: u64, key: u8, shape: u8, art: Option<&Artwork>) -> bool {
    use andthen_core::graphics::keyboard::Command;
    let Some(doc) = SURFACES.with_borrow(|m| m.get(&id)?.layout.clone()) else {
        return false;
    };
    if !art.is_some_and(|art| doc.art.same(art)) {
        return false;
    }
    if key == Command::Confirm as u8 {
        submit(id, andthen_application::capture::edit::CONFIRM);
    } else if key == Command::Crop as u8 {
        crop(id, "applyCrop");
    } else if [
        Command::Fit,
        Command::Actual,
        Command::ZoomIn,
        Command::ZoomOut,
    ]
    .into_iter()
    .any(|command| key == command as u8)
    {
        if let Some(layout) = mounted(id, true)
            && layout.art.same(&doc.art)
            && viewport::control(id, key, 0., Point::default())
        {
            relayout(id);
        }
    } else if key == Command::Tool as u8 {
        let Some(tool) = Artwork::tool_name(shape) else {
            return false;
        };
        mounted_command(id, "bind", tool, "")
    } else if key == Command::Delete as u8 {
        let Some(target) = doc.art.read().toolbar().delete else {
            return false;
        };
        mounted_command(id, "delete", &target.to_string(), "")
    } else if key == Command::Undo as u8 || key == Command::Redo as u8 {
        mounted_command(
            id,
            if key == Command::Undo as u8 {
                "undo"
            } else {
                "redo"
            },
            "",
            "",
        )
    } else {
        return false;
    }
    true
}

pub(in crate::capture) fn record(id: u64) {
    if let Some(layout) = mounted(id, false) {
        dismiss(id);
        crate::platform::recording::inherit(Some(&layout.scene));
    }
}
fn choose_template(
    token: u64,
    menu: Projection,
    revision: u64,
    index: usize,
    option: Option<usize>,
) {
    let Some(id) = root(token) else { return };
    let Some(choices) = SURFACES.with_borrow(|m| {
        let surface = m.get(&id)?;
        let scene = surface.scene.read();
        let bar = &surface.palette.bar;
        if surface.suspended
            || scene.toolbar().0
            || scene.gesture_active()
            || bar.busy
            || !bar.selected
            || bar.picking
            || !bar.templates.current(menu.lease, revision)
            || scene.revision() != revision
        {
            return None;
        }
        Some(bar.templates.needs_choice(index))
    }) else {
        return;
    };
    if choices && option.is_none() {
        expand(id, Menu::Templates(Some(index)));
    } else if let Some(selection) = menu.capture_template(index, option) {
        dismiss(id);
        submit(id, Destination::Template(selection));
    }
}

fn execute(token: u64, op: &str, field: &str, value: &str) {
    let Some(id) = root(token) else { return };
    let Some(editor) = SURFACES.with_borrow(|m| {
        let s = m.get(&id)?;
        let bar = &s.palette.bar;
        if s.suspended
            || s.scene.read().toolbar().0
            || bar.busy
            || (s.editor() && bar.picking && !matches!(op, "close" | "escape" | "picker" | "zoom"))
        {
            return None;
        }
        if op == "delete" && (field.is_empty() || bar.deletable != field) {
            return None;
        }
        Some(s.editor())
    }) else {
        return;
    };
    if op == "expand" {
        expand(
            id,
            match field {
                "style" => Menu::Style,
                "tools" => Menu::Tools,
                "more" => Menu::More,
                "templates" => Menu::Templates(None),
                _ => return,
            },
        );
        return;
    }
    if matches!(
        op,
        "style" | "tool" | "correct" | "undo" | "redo" | "delete" | "ocr" | "qr"
    ) || editor && matches!(op, "canvas" | "zoom")
    {
        if !editor && op != "style" {
            dismiss(id);
        }
        mounted_command(id, op, field, value);
        return;
    }
    if op == "process" {
        dismiss(id);
        submit(
            id,
            andthen_application::capture::delivery::Destination::Process(|selection, transfer| {
                overlay::defer_markup(Action::Process(Box::new((selection, transfer))));
            }),
        );
        return;
    }
    use andthen_application::capture::edit::{ALTERNATE, CONFIRM};
    use andthen_core::graphics::output::Action as Destination;
    let destination = match op {
        "confirm" => Some(CONFIRM),
        "alternate" => Some(ALTERNATE),
        "ai" => Some(Destination::Ai as u8),
        "pin" => Some(Destination::Pin as u8),
        "export" => Some(Destination::Export as u8),
        _ => None,
    };
    if let Some(destination) = destination {
        dismiss(id);
        submit(id, destination);
        return;
    }
    match op {
        "cancel" | "escape" => escape(id, op == "cancel"),
        "watermark" => {
            dismiss(id);
            overlay::defer_markup(Action::Watermark(id, false));
        }
        "picker" if SURFACES.with_borrow(|m| m.get(&id).is_some_and(|s| s.kind == Kind::Pin)) => {
            crate::pin::managed::sample_edit(id);
        }
        "picker" | "pins" => {
            if !editor {
                dismiss(id);
            }
            change_mode(id, op == "picker");
        }
        "record" if !editor => record(id),
        "editor" if !editor => {
            dismiss(id);
            if let Some(layout) = mounted(id, true)
                && !detach(&layout.scene)
            {
                invalid_layout(&layout);
            }
        }
        "close" => close(id),
        "crop" | "applyCrop" | "cancelCrop" if editor => crop(id, op),
        "resetCrop" if editor => {
            if viewport::adjust_crop(id, viewport::Crop::Reset) == Some(true) {
                overlay::refresh(id)
            }
        }
        "inspector"
            if editor && viewport::control(id, viewport::INSPECTOR, 0., Point::default()) =>
        {
            relayout(id)
        }
        _ => (),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editor_windows_have_independent_text_copy_intent_and_render_tickets() {
        let image = image::RgbaImage::new(256, 128);
        let size = Point::new(960., 600.);
        let mount = || {
            let id = overlay::reserve();
            let doc = paint::blank(&image).unwrap();
            let scene = Lease::default();
            let edit = Edit::default();
            assert!(scene.activate_editor());
            assert!(scene.install_editor(edit.clone()));
            let (_, ticket) = paint::viewport(&doc, id, size, 2., 1, false)
                .unwrap()
                .unwrap();
            (id, doc, scene, edit, ticket)
        };
        let (a, first, scene_a, edit_a, ticket_a) = mount();
        let (b, _, scene_b, edit_b, ticket_b) = mount();
        edit_a.read_intent().copied();
        let bar = |scene: &Lease, edit: &Edit| {
            Bar::default().project(
                &scene.read(),
                Some(edit),
                Kind::Editor,
                Rect::default(),
                None,
            )
        };
        assert!(bar(&scene_a, &edit_a).copied);
        assert!(!bar(&scene_b, &edit_b).copied);
        assert!(!viewport::displayed(a, ticket_b));
        assert!(viewport::displayed(a, ticket_a));
        assert!(viewport::control(a, viewport::ZOOM, 2., Point::default()));
        assert!(
            paint::viewport(&first, a, size, 2., 1, false)
                .unwrap()
                .is_none()
        );
        assert_eq!(viewport::snapshot(a).unwrap().scale, 2.);
        assert!(viewport::begin_crop(a, &first));
        let (_, stale) = paint::viewport(&first, a, size, 2., 2, false)
            .unwrap()
            .unwrap();
        viewport::release(a);
        assert!(!viewport::displayed(a, stale));
        assert!(viewport::displayed(b, ticket_b));
        assert_eq!(viewport::snapshot(b).unwrap().scale, 1.);
        assert!(!viewport::cropping(b));
        viewport::release(b);
    }

    #[test]
    fn menu_switch_and_close_respect_a_negative_display_origin() {
        let mut popup = Palette {
            bounds: Rect::new(-750., -820., 750., 800.),
            frame: Rect::new(-655., -808., 650., 44.),
            ..Default::default()
        };
        let layout = popup.toggle(Menu::Style);
        assert!(layout.key && popup.bounds.encloses(layout.frame));
        let next = popup.toggle(Menu::More);
        assert!(!next.key && popup.bounds.encloses(next.frame));
        assert_eq!(popup.toggle(Menu::More).frame, Rect::default());
    }
}
