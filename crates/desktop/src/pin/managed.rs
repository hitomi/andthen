//! GPUI owns all pin windows. All commands and monitor callbacks
//! run after releasing the GPUI borrow. Only live AppKit handles are retained.
mod picture;
pub(crate) use picture::{changed_edit, dismiss_edit, finish_edit, sample_edit};
mod player;
#[cfg(all(feature = "editor-probe", target_os = "macos"))]
pub(crate) mod probe;
mod sampling;
use super::Snapshot;
use crate::{
    overlay,
    platform::pin_panel::{self as os, Panel},
};
use andthen_application::{
    pins::registry::managed as pins, preferences::PinWheel, workspace::DesktopWorkspace,
};
use andthen_core::{
    Point, Rect,
    graphics::layout::{
        Fold, andthen_pin_close, andthen_pin_inspector, andthen_pin_toolbar, pin_context_menu,
    },
    pins::{
        interaction::{
            Gesture, GestureAction, Pointer, andthen_pin_drag, andthen_pin_gesture, zoom_frame,
        },
        session::{Activity, andthen_pin_access, andthen_pin_resized},
    },
};
use gpui::{App, Window};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

enum Event {
    Feedback(&'static str),
    Presented(u64),
    Update(u64),
    Lens(u64),
    ExpireLens(u64, u64),
    Screens,
    VerifyMovie(u64),
    FirstMovieFrame(u64, Instant),
    Media(u64, player::Time, String),
    Command(u64, String, String, String),
    ContextMenu(u64, Point),
    Scroll(u64, PinWheel, Point, f64),
    Dismiss(u64),
    Tick,
    #[cfg(windows)]
    DragPointer(u64),
    Finish(u64, Instant),
    #[cfg(target_os = "macos")]
    VideoFrame(u64, Instant, f64),
    Save(u64, u64),
    Reload,
    Later(Box<Event>, u64),
}
thread_local! {
    static PANELS:RefCell<HashMap<u64,Rc<Display>>> = RefCell::new(HashMap::new());
    static EVENTS:RefCell<Option<async_channel::Sender<Event>>>=const{RefCell::new(None)};
    static TICK:Cell<bool>=const{Cell::new(false)};
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Body,
    Tools,
    Close,
    Menu,
    Colors,
    Lens,
}
impl Part {
    fn layer(self) -> isize {
        match self {
            Self::Body => 0,
            Self::Tools => 1,
            Self::Close | Self::Colors => 2,
            Self::Menu => 3,
            Self::Lens => 4,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Body => "pin",
            Self::Tools => "tools",
            Self::Close => "close",
            Self::Menu => "menu",
            Self::Colors => "colors",
            Self::Lens => "lens",
        }
    }
}
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Transition {
    pub fold: Fold,
    pub started: Instant,
}

pub(super) fn transition(token: u64) -> Option<Transition> {
    get(token)?.transition.get()
}

#[cfg(target_os = "macos")]
pub(super) fn video_frame(token: u64, started: Instant, progress: f64) {
    post(Event::VideoFrame(token, started, progress));
}

pub(super) fn finish_fold(token: u64, started: Instant) {
    post(Event::Finish(token, started));
}

#[derive(Clone, Copy)]
enum MenuAnchor {
    Toolbar,
    Pointer { click: Point, area: Rect },
}

struct Display {
    owner: String,
    player: std::cell::OnceCell<player::Player>,
    decoder: std::cell::OnceCell<picture::Decoder>,
    aligned: Cell<Option<Rect>>,
    main: u64,
    panels: RefCell<HashMap<u64, (Part, Option<Panel>)>>,
    tools: Cell<bool>,
    menu: Cell<Option<MenuAnchor>>,

    held: Cell<bool>,
    editing: Cell<bool>,
    last_tick: Cell<Option<Instant>>,
    generation: Cell<Option<u64>>,
    gesture: RefCell<Option<Gesture>>,
    #[cfg(windows)]
    pointer_pending: Cell<bool>,
    transition: Cell<Option<Transition>>,
}
fn post(event: Event) -> bool {
    EVENTS.with_borrow(|events| events.as_ref().is_some_and(|s| s.try_send(event).is_ok()))
}
fn get(token: u64) -> Option<Rc<Display>> {
    PANELS.with_borrow(|p| p.get(&token).cloned())
}
fn find(owner: &str) -> Option<Rc<Display>> {
    PANELS.with_borrow(|p| p.values().find(|d| d.owner == owner).cloned())
}
fn displays() -> Vec<Rc<Display>> {
    PANELS.with_borrow(|p| {
        p.iter()
            .filter_map(|(t, d)| (*t == d.main).then_some(d.clone()))
            .collect()
    })
}
fn open(owner: &str) -> bool {
    let Some(v) = pins::view(owner) else {
        return false;
    };
    let token = overlay::reserve();
    let d = Rc::new(Display {
        owner: owner.into(),
        player: Default::default(),
        decoder: Default::default(),
        aligned: Default::default(),
        main: token,
        panels: Default::default(),
        tools: Cell::new(false),
        menu: Cell::new(None),
        held: Cell::new(false),
        editing: Cell::new(false),
        last_tick: Default::default(),
        generation: Default::default(),
        gesture: Default::default(),
        #[cfg(windows)]
        pointer_pending: Cell::new(false),
        transition: Default::default(),
    });
    d.add(token, Part::Body, v.frame)
}

pub(crate) fn install(cx: &mut App) {
    sampling::install(cx);
    picture::install(cx);
    let (tx, rx) = async_channel::unbounded();
    EVENTS.set(Some(tx));
    // A display reconfiguration can raise multiple add/remove/change events.
    // Cancel the previous timer and use the final topology on both platforms.
    let mut pending = None;
    cx.observe_displays(move |_, cx| {
        drop(pending.take());
        pending = Some(cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            post(Event::Screens);
        }));
    })
    .detach();
    pins::attach(pins::Host {
        screens: os::screens,
        mouse: os::mouse,
        english: crate::english,
        open,
        checkpoint: |owner| {
            find(owner).is_some_and(|d| {
                d.decoder
                    .get()
                    .is_some_and(|decoder| decoder.invoke("checkpoint", "", "", false))
            })
        },
        refresh: |owner| {
            if let Some(d) = find(owner) {
                post(Event::Update(d.main));
            }
        },
    });
    cx.spawn(async move |cx| {
        let mut screens = Vec::new();
        while let Ok(event) = rx.recv().await {
            match event {
                Event::Feedback(message) => {
                    cx.update(|cx| crate::feedback::show(message.into(), cx))
                }
                Event::Presented(token) => {
                    if let Some(d) = get(token)
                        && d.main == token
                        && pins::awaiting_frame(&d.owner)
                        && d.player.get().is_none_or(player::Player::frame_ready)
                        && pins::mounted(&d.owner)
                    {
                        command(token, "startSampling", "", "");
                    }
                }
                Event::VerifyMovie(token) => player::verify(token, cx),
                Event::FirstMovieFrame(token, deadline) => {
                    if let Some(d) = get(token)
                        && pins::awaiting_frame(&d.owner)
                        && let Some(player) = d.player.get()
                    {
                        if !player.issue.borrow().is_empty() || Instant::now() >= deadline {
                            pins::failed(&d.owner);
                            overlay::close(token);
                        } else if player.frame_ready() {
                            // The native layer may become displayable without any
                            // new transport event while the player is paused.
                            overlay::refresh(token);
                            schedule(Event::FirstMovieFrame(token, deadline), 250);
                        } else {
                            schedule(Event::FirstMovieFrame(token, deadline), 50);
                        }
                    }
                }
                Event::Media(token, state, issue) => {
                    if let Some(d) = get(token)
                        && let Some(player) = d.player.get()
                    {
                        let prior = player.state.replace(state);
                        let changed = *player.issue.borrow() != issue;
                        if changed {
                            player.issue.replace(issue);
                        }
                        if state.duration > 0. {
                            pins::progress(
                                &d.owner,
                                state.seconds,
                                state.muted,
                                state.looping,
                                state.playing,
                            );
                        }
                        if changed
                            || prior.duration != state.duration
                            || prior.playing != state.playing
                            || prior.muted != state.muted
                            || prior.looping != state.looping
                        {
                            d.draw();
                        } else if prior.seconds != state.seconds {
                            for (&id, (role, _)) in d.panels.borrow().iter() {
                                if (*role == Part::Tools && d.tools.get())
                                    || (*role == Part::Menu && d.menu.get().is_some())
                                {
                                    overlay::refresh(id);
                                }
                            }
                        }
                    }
                }
                Event::Screens => {
                    screens = os::screens();
                    if screens.is_empty() {
                        continue;
                    }
                    for d in displays() {
                        d.gesture.take();
                        d.menu.set(None);
                        d.transition.set(None);
                        pins::reposition(&d.owner, &screens);
                        d.draw();
                    }
                }
                Event::ExpireLens(token, epoch) => {
                    if let Some(d) = get(token)
                        && d.decoder.get().is_some_and(|c| c.expire_lens(epoch))
                    {
                        d.lens();
                    }
                }
                Event::Lens(token) => {
                    if let Some(d) = get(token) {
                        d.lens()
                    }
                }
                Event::Update(token) => {
                    if let Some(d) = get(token) {
                        d.draw();
                    }
                }
                Event::ContextMenu(token, click) => {
                    if overlay::pin_open(token)
                        && let Some(d) = get(token)
                        && d.transition.get().is_none()
                        && pins::view(&d.owner).is_some_and(|v| !v.hidden)
                        && let Some(screen) = pins::Monitor::best(
                            Rect::new(click.x - 0.5, click.y - 0.5, 1., 1.),
                            &os::screens(),
                        )
                    {
                        d.open_menu(MenuAnchor::Pointer {
                            click,
                            area: screen.area(),
                        });
                        d.draw();
                    }
                }
                Event::Scroll(token, mode, anchor, steps) => {
                    if overlay::pin_open(token)
                        && let Some(d) = get(token)
                    {
                        d.scroll(mode, anchor, steps);
                    }
                }
                Event::Command(token, op, id, value) => {
                    if let Some(d) = get(token) {
                        if op == "link" && pins::web_link(&value) {
                            cx.update(|cx| cx.open_url(&value));
                        } else {
                            let colors = d
                                .panels
                                .borrow()
                                .get(&token)
                                .is_some_and(|(part, _)| *part == Part::Colors);
                            if colors && op == "dismiss" {
                                d.sampling(pins::Sampling::Stop);
                            } else if colors {
                                if let Some(codec) = d.decoder.get() {
                                    codec.invoke(&op, &id, &value, true);
                                }
                            } else {
                                d.perform(&op, &id, &value);
                            }
                            if op == "convert" {
                                cx.update(crate::library::refresh);
                            }
                        }
                    }
                }
                Event::Dismiss(token) => {
                    if let Some(d) = get(token) {
                        d.menu.set(None);
                        d.tools.set(false);
                        d.draw();
                    }
                }
                #[cfg(target_os = "macos")]
                Event::VideoFrame(token, started, progress) => {
                    if let Some(d) = get(token)
                        && let Some(t) = d.transition.get().filter(|t| t.started == started)
                        && let Some(player) = d.player.get()
                    {
                        player.layout(Some((t.fold.bounds(progress), 10. + 4. * progress)));
                    }
                }
                Event::Finish(token, started) => {
                    if let Some(d) = get(token)
                        && d.transition.get().is_some_and(|t| t.started == started)
                    {
                        d.transition.set(None);
                        d.draw();
                    }
                }
                Event::Save(token, generation) => {
                    if let Some(d) = get(token)
                        && d.generation.get() == Some(generation)
                    {
                        d.generation.set(None);
                        pins::expire(&d.owner, generation);
                    }
                }
                #[cfg(windows)]
                Event::DragPointer(token) => {
                    if let Some(d) = get(token) {
                        d.pointer_pending.set(false);
                        if d.gesture.borrow().is_some()
                            && let Some(body) = d.panel()
                            && let Some(p) = pins::view(&d.owner)
                        {
                            d.track_drag(&p, &body, os::mouse(), os::pressed());
                        }
                    }
                    continue;
                }
                Event::Tick => {
                    TICK.set(false);
                    if screens.is_empty() {
                        screens = os::screens();
                    }
                    let now = Instant::now();
                    for d in displays() {
                        if d.last_tick.get().is_some() {
                            d.tick(&screens, now);
                        }
                    }
                }
                Event::Later(event, delay) => {
                    cx.spawn(async move |cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(delay))
                            .await;
                        post(*event);
                    })
                    .detach();
                }
                Event::Reload => cx.update(crate::shell::refresh_pins),
            }
            if !TICK.get() && displays().iter().any(|d| d.last_tick.get().is_some()) {
                TICK.set(true);
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                    post(Event::Tick);
                })
                .detach();
            }
        }
    })
    .detach();
    cx.on_app_quit(|_| {
        EVENTS.set(None);
        async {}
    })
    .detach();
}

pub(crate) fn command(token: u64, op: &str, id: &str, value: &str) {
    post(Event::Command(token, op.into(), id.into(), value.into()));
}

pub(crate) fn is_body(token: u64) -> bool {
    get(token).is_some_and(|d| d.main == token)
}

// Sample the latest desktop position outside GPUI's mouse callback.
// Keep the existing tick as a fallback for movement outside the canvas.
#[cfg(windows)]
pub(super) fn drag_pointer(token: u64) -> bool {
    let Some(d) = get(token) else { return false };
    if d.main != token || d.gesture.borrow().is_none() {
        return false;
    }
    if !d.pointer_pending.replace(true) && !post(Event::DragPointer(token)) {
        d.pointer_pending.set(false);
    }
    true
}

pub(super) fn context_menu(token: u64, anchor: Point) {
    // Convert the event before queuing it. The system cursor may have
    // moved by the time the menu opens, especially on a travelling pin.
    if let Some(panel) = get(token).and_then(|d| d.panel()) {
        let r = panel.frame();
        let click = Point::new(r.x + anchor.x * r.width, r.top() - anchor.y * r.height);
        post(Event::ContextMenu(token, click));
    }
}

pub(super) fn scroll(token: u64, anchor: Point, steps: f64) -> bool {
    let mode = DesktopWorkspace::application()
        .and_then(|app| app.preferences.get().map(|p| p.pin_wheel()))
        .unwrap_or_default();
    mode != PinWheel::Disabled && post(Event::Scroll(token, mode, anchor, steps))
}

pub(crate) fn motion_changed() {
    for d in displays() {
        post(Event::Update(d.main));
    }
    post(Event::Reload);
}

pub(crate) fn manage(owner: &str, op: &str, value: &str) -> bool {
    let Some((code, v)) = pins::manager(owner, op, value) else {
        return false;
    };
    if let Some(d) = find(owner) {
        let command = match code {
            1 => "pass",
            2 => "mode",
            3 => "speed",
            4 => "edit",
            5 => "fold",
            6 => "hide",
            7 => "close",
            _ => return true,
        };
        self::command(d.main, command, &v.to_string(), "");
    }
    true
}

pub(crate) fn ready(token: u64, w: &Window) -> bool {
    let Some(d) = get(token) else { return false };
    let Some(layer) = d.panels.borrow().get(&token).map(|(part, _)| part.layer()) else {
        return false;
    };
    let Some(panel) = Panel::attach(w, layer) else {
        return false;
    };
    // Owned popups stay above their own pin when its body is activated.
    #[cfg(windows)]
    if token != d.main {
        let Some(body) = d.panel() else { return false };
        body.mount(&panel);
    }
    let mut panels = d.panels.borrow_mut();
    let Some((_, slot)) = panels.get_mut(&token) else {
        return false;
    };
    *slot = Some(panel);
    drop(panels);
    if token == d.main {
        if let Some(v) = pins::view(&d.owner)
            && v.image.is_some()
        {
            #[cfg(target_os = "macos")]
            if let Some(body) = d.panel() {
                body.borderless();
            }
            let Some(codec) = picture::Decoder::new(w, token, &d.owner) else {
                return false;
            };
            if d.decoder.set(codec).is_err() {
                return false;
            }
        }
        if let Some(reference) = pins::movie(&d.owner) {
            let Some(player) = player::Player::new(w, token, reference) else {
                return false;
            };
            if d.player.set(player).is_err() {
                return false;
            }
            if pins::awaiting_frame(&d.owner) {
                schedule(
                    Event::FirstMovieFrame(token, Instant::now() + Duration::from_secs(16)),
                    50,
                );
            }
        }
        #[cfg(target_os = "macos")]
        crate::platform::watch_outside(token, w);
        if !pins::awaiting_frame(&d.owner) && pins::mounted(&d.owner) {
            command(token, "startSampling", "", "");
        }
    }
    post(Event::Update(token))
}

pub(super) fn presented(token: u64) {
    post(Event::Presented(token));
}
pub(crate) fn has_windows() -> bool {
    PANELS.with_borrow(|p| !p.is_empty())
}

pub(crate) fn close_requested(token: u64) -> bool {
    if get(token).is_some_and(|d| {
        d.panels
            .borrow()
            .get(&token)
            .is_some_and(|(part, _)| *part == Part::Colors)
    }) {
        command(token, "dismiss", "", "");
        return false;
    }
    if get(token).is_some_and(|d| d.main == token) {
        command(token, "close", "", "");
        return false;
    }
    true
}
pub(crate) fn closed(token: u64) {
    #[cfg(target_os = "macos")]
    crate::platform::stop_watching(token);
    let Some(d) = PANELS.with_borrow_mut(|p| p.remove(&token)) else {
        return;
    };
    d.panels.borrow_mut().remove(&token);
    if token == d.main {
        // Teardown, cancelled opening and workspace replacement do not
        // remove recovery. Only an explicit user close can do so.
        crate::recognition::pin_changed(&d.owner);
        pins::failed(&d.owner);
        for token in d.panels.borrow().keys() {
            overlay::close(*token);
        }
        post(Event::Reload);
    }
}
#[cfg(windows)]
pub(crate) fn outside_all(target: isize) {
    for display in displays() {
        outside(display.main, target);
    }
}
pub(crate) fn outside(token: u64, target: isize) -> bool {
    let Some(d) = get(token) else { return false };
    if (d.tools.get() || d.menu.get().is_some())
        && !d.panels.borrow().values().any(|(_, panel)| {
            panel
                .as_ref()
                .and_then(Panel::screen_id)
                .is_some_and(|id| id as isize == target)
        })
    {
        post(Event::Dismiss(token));
    }
    true
}

#[cfg(windows)]
pub(super) fn video_plane(token: u64) -> Option<gpui::Entity<crate::platform::video::Plane>> {
    get(token)?.player.get()?.plane()
}
pub(super) fn texture(token: u64) -> (u64, u8) {
    if let Some(d) = get(token)
        && d.panels
            .borrow()
            .get(&token)
            .is_some_and(|(part, _)| *part == Part::Colors)
    {
        return (d.main, 1);
    }
    (token, 0)
}
pub(super) fn snapshot(token: u64) -> Option<Snapshot> {
    let d = get(token)?;
    let p = pins::view(&d.owner)?;
    let part = d.panels.borrow().get(&token)?.0;
    let key = DesktopWorkspace::application()?
        .preferences
        .get()
        .map(|profile| {
            crate::pin_manager::MotionDefaults::from_profile(profile)
                .title()
                .to_owned()
        })
        .unwrap_or_default();
    let state = d.player.get().map(|p| p.state.get()).unwrap_or_default();
    let mut s = Snapshot {
        surface: part.name().into(),
        kind: if p.video {
            "video"
        } else if p.image.is_some() {
            "image"
        } else {
            "text"
        }
        .into(),
        title: if p.video {
            pins::title(&d.owner).unwrap_or_default()
        } else {
            String::new()
        },
        video_frame: d.player.get().is_some_and(player::Player::frame_ready),
        duration: state.duration as f32,
        seconds: state.seconds as f32,
        playing: state.playing,
        muted: state.muted,
        looping: state.looping,
        issue: d
            .player
            .get()
            .map(|p| p.issue.borrow().clone())
            .unwrap_or_default(),
        id: d.owner.clone(),
        note: p.note.unwrap_or_default(),
        insertion: p.insertion,
        editing: p.editing,
        composing: p.composing,
        folded: p.folded,
        turning: p.turning,
        reoriented: p.reoriented,
        can_convert: true,
        pause_key: key,
        pass: p.pass,
        opacity: p.opacity as f32,
        font: p.font as f32,
        custom_speed: p.custom_speed,
        speed: p.speed as f32,
        mode: p.mode.into(),
        ..Default::default()
    };
    if let Some(decoder) = d.decoder.get() {
        decoder.project(part, &mut s);
    }
    Some(s)
}

impl Display {
    fn pane(&self, part: Part) -> Option<Panel> {
        self.panels
            .borrow()
            .values()
            .find_map(|(role, w)| if *role == part { w.clone() } else { None })
    }
    fn lens(self: &Rc<Self>) {
        let Some(point) = self.decoder.get().and_then(|c| c.lens()) else {
            if let Some(p) = self.pane(Part::Lens) {
                p.show(false, 1., true, false)
            }
            return;
        };
        let Some(area) = self.panel().and_then(|p| p.area()) else {
            return;
        };
        let obstacles = [Part::Tools, Part::Close, Part::Colors]
            .into_iter()
            .filter_map(|p| self.pane(p))
            .filter(|p| p.screen_id().is_some())
            .map(|p| p.frame())
            .collect::<Vec<_>>();
        let r = andthen_core::graphics::layout::pin_loupe(area, point, &obstacles);
        self.accessory(Part::Lens, r, true);
    }
    fn panel(&self) -> Option<Panel> {
        self.panels.borrow().get(&self.main)?.1.clone()
    }
    fn add(self: &Rc<Self>, token: u64, part: Part, r: Rect) -> bool {
        if !overlay::pin(token, r.width as f32, r.height as f32, part == Part::Colors) {
            return false;
        }
        self.panels.borrow_mut().insert(token, (part, None));
        PANELS.with_borrow_mut(|p| p.insert(token, self.clone()));
        true
    }
    fn accessory(self: &Rc<Self>, part: Part, rect: Rect, visible: bool) {
        let existing = self
            .panels
            .borrow()
            .iter()
            .find_map(|(token, (role, p))| (*role == part).then_some((*token, p.clone())));
        if let Some((token, panel)) = existing {
            if let Some(p) = panel {
                if visible {
                    #[cfg(target_os = "macos")]
                    if let Some(body) = self.panel() {
                        p.set_level(body.level() + part.layer());
                    }
                    p.place(rect);
                    overlay::refresh(token);
                }
                p.show(
                    visible,
                    1.,
                    part == Part::Lens,
                    part == Part::Colors && p.screen_id().is_none(),
                );
            }
        } else if visible {
            self.add(overlay::reserve(), part, rect);
        }
    }
    fn activity(&self, p: &pins::View) -> Activity {
        let mask = os::modifiers();
        let held = (mask & p.pause) == p.pause || self.held.get() && os::pressed();
        self.held.set(held);
        Activity {
            hidden: p.hidden,
            folded: p.folded,
            animated: p.mode != 0,
            pass: p.pass,
            writing: p.editing,
            sampling: self
                .decoder
                .get()
                .is_some_and(|c| c.state.borrow().sampling),
            editing: self.decoder.get().is_some_and(|c| c.state.borrow().editing),
            composing: p.composing,
            options: self.menu.get().is_some(),
            held,
            moving: self
                .gesture
                .borrow()
                .as_ref()
                .is_some_and(Gesture::is_dragging),
            ..Default::default()
        }
    }
    fn place(body: &Panel, frame: Rect, image: bool) {
        // Retina selections may have half-point origins and dimensions.
        if image {
            body.precise(frame);
        } else {
            body.place(frame);
        }
    }

    fn open_menu(&self, anchor: MenuAnchor) {
        self.menu.set(Some(anchor));
        if let Some(c) = self.decoder.get() {
            c.invoke("profiles", "", "", false);
        }
    }

    fn scroll(self: &Rc<Self>, mode: PinWheel, anchor: Point, steps: f64) {
        let Some(v) = pins::view(&self.owner) else {
            return;
        };
        let activity = self.activity(&v);
        if self.transition.get().is_some()
            || self.gesture.borrow().is_some()
            || activity.writing
            || activity.composing
            || activity.sampling
            || activity.options
            || !andthen_pin_access(activity).controls
        {
            return;
        }
        match mode {
            PinWheel::Zoom => {
                let Some(area) = self.panel().and_then(|p| p.area()) else {
                    return;
                };
                let frame = zoom_frame(
                    v.frame,
                    anchor,
                    1.1_f64.powf(steps),
                    area,
                    v.video,
                    v.image.is_some(),
                );
                if frame == v.frame {
                    return;
                }
                pins::position(&self.owner, frame, true);
            }
            PinWheel::Opacity => {
                let opacity = (v.opacity + steps * 0.05).clamp(0.15, 1.);
                if opacity == v.opacity {
                    return;
                }
                pins::command(&self.owner, "opacity", &opacity.to_string());
            }
            PinWheel::Disabled => return,
        }
        self.draw();
    }

    fn draw(self: &Rc<Self>) {
        let Some(p) = pins::view(&self.owner) else {
            return;
        };
        let Some(body) = self.panel() else { return };
        let r = p.frame;
        let activity = self.activity(&p);
        let access = andthen_pin_access(activity);
        // Hidden windows don't get frame callbacks. Cancel the presentation
        // if the pin is hidden or another command replaced its destination.
        if p.hidden
            || self
                .transition
                .get()
                .is_some_and(|t| p.folded != t.fold.collapsing)
        {
            self.transition.set(None);
        }
        let transition = self.transition.get();
        let folding = transition.is_some();
        let frame = transition.map_or(r, |t| t.fold.window);
        #[cfg(target_os = "macos")]
        if p.image.is_some() {
            body.align_image_level(frame);
        }
        // The drag preview owns the native frame until release. Hover and
        // media updates must not restore the pre-drag position in between.
        if !activity.moving {
            Self::place(&body, frame, p.image.is_some());
        }
        if self.decoder.get().is_some() {
            self.sampling(pins::Sampling::Visibility);
        }
        if let Some(player) = self.player.get() {
            #[cfg(target_os = "macos")]
            player.layout(transition.map(|t| {
                let progress = t.fold.progress(t.started.elapsed().as_secs_f64());
                (t.fold.bounds(progress), 10. + 4. * progress)
            }));
            player.present(
                !p.hidden
                    && (folding || !p.folded)
                    && player.issue.borrow().is_empty()
                    && player.state.get().duration > 0.,
            );
        }
        let focus = p.editing && !self.editing.replace(p.editing);
        if !p.editing {
            self.editing.set(false);
        }
        body.show(
            !p.hidden,
            if p.video && !folding && !p.folded {
                p.opacity
            } else {
                1.
            },
            access.transparent,
            focus,
        );
        overlay::refresh(self.main);
        let visible = (self.tools.get() || activity.sampling) && access.controls && !folding;
        let area = body.area().unwrap_or(r);
        let tools = andthen_pin_toolbar(
            area,
            Point::new(
                if p.video {
                    390.
                } else if p.image.is_some() {
                    328.
                } else if p.note.is_some() {
                    258.
                } else {
                    226.
                },
                38.,
            ),
            r,
            26.,
        );
        let close = andthen_pin_close(area, Point::new(26., 26.), r, tools, activity.sampling);
        let menu_size = Point::new(
            290.,
            if p.image.is_some() {
                if p.folded { 413. } else { 520. }
            } else {
                363.
            },
        );
        let menu = match self.menu.get() {
            Some(MenuAnchor::Pointer { click, area }) => pin_context_menu(area, menu_size, click),
            _ => andthen_pin_inspector(area, menu_size, r),
        };
        self.accessory(Part::Tools, tools, visible);
        self.accessory(Part::Close, close, visible && close.width > 0.);
        if let Some(codec) = self.decoder.get() {
            let show = codec.inspect() && !p.hidden && !p.folded && !folding;
            let mut placement = self.pane(Part::Colors).map(|c| c.frame());
            if self.aligned.get() != Some(r) || placement.is_none() {
                let size = placement
                    .map(|f| Point::new(f.width, f.height))
                    .unwrap_or(Point::new(352., 565.));
                placement = Some(andthen_pin_inspector(area, size, r));
                if self.pane(Part::Colors).is_some() {
                    self.aligned.set(Some(r));
                }
            }
            self.accessory(Part::Colors, placement.unwrap_or_default(), show);
            if !show {
                if let Some(overlay) = self.pane(Part::Lens) {
                    overlay.show(false, 1., true, false);
                }
            } else {
                self.lens()
            }
        }
        self.accessory(
            Part::Menu,
            menu,
            self.menu.get().is_some() && !p.hidden && !folding,
        );
        if self.generation.replace(p.pending) != p.pending
            && let Some(g) = p.pending
        {
            schedule(Event::Save(self.main, g), 400);
        }
        if access.needs_clock || self.gesture.borrow().is_some() {
            if self.last_tick.get().is_none() {
                self.last_tick.set(Some(Instant::now()));
            }
        } else {
            self.last_tick.set(None);
        }
        post(Event::Reload);
    }
    fn sampling(&self, request: pins::Sampling) -> bool {
        let Some(codec) = self.decoder.get() else {
            return false;
        };
        let editing = codec.state.borrow().editing;
        let change = pins::sampling(&self.owner, request, self.held.get(), editing, || {
            codec.invoke("canSample", "", "", false)
        });
        if let Some(previous) = change.stop.and_then(|owner| find(&owner))
            && let Some(old) = previous.decoder.get()
        {
            old.invoke("endSample", "", "", false);
        }
        let refused = change.start && !codec.invoke("beginSample", "", "", false);
        if refused {
            pins::sampling(&self.owner, pins::Sampling::Stop, false, false, || false);
        }
        if change.blocked || refused {
            Self::unfinished_annotation();
        }
        change.consumed
    }

    fn unfinished_annotation() {
        post(Event::Feedback(super::label(
            "请先完成当前标注。",
            "Finish the current annotation first.",
        )));
    }
    fn perform(self: &Rc<Self>, op: &str, id: &str, value: &str) {
        let Some(v) = pins::view(&self.owner) else {
            return;
        };
        let decoder = self.decoder.get();
        let direction = match op {
            "rotateLeft" => Some(pins::Direction::Left),
            "rotateRight" => Some(pins::Direction::Right),
            "flipHorizontal" => Some(pins::Direction::Horizontal),
            "flipVertical" => Some(pins::Direction::Vertical),
            "resetDirection" => Some(pins::Direction::Reset),
            _ => None,
        };
        if let (Some(codec), Some(direction)) = (decoder, direction) {
            if v.turning || v.folded {
                return;
            }
            self.menu.set(None);
            self.sampling(pins::Sampling::Stop);
            codec.turn(direction);
            self.draw();
            return;
        }
        match op {
            "duplicate" | "save" | "ai" | "ocr" | "qr" | "copy" | "export" if v.image.is_some() => {
                let Some(device) = decoder else {
                    return;
                };
                self.menu.set(None);
                // Flush active edits before borrowing any bytes. A composition or an
                // unfinished stroke must not fall back to a previous unmasked frame.
                if !device.invoke("checkpoint", "", "", false) {
                    Self::unfinished_annotation();
                } else if !pins::original(&self.owner).is_some_and(|image| {
                    if op == "export" {
                        return device.export(&image);
                    }
                    if op == "copy" {
                        return device.copy(&image);
                    }
                    if matches!(op, "ocr" | "qr") {
                        return crate::recognition::pin(&self.owner, image, op == "qr");
                    }
                    if op == "ai" {
                        return image.ask(crate::platform::read_image);
                    }
                    if op == "duplicate" {
                        return image.duplicate(&self.owner);
                    }
                    image.save_copy(
                        crate::platform::measure,
                        crate::platform::recognize_image,
                        || {
                            post(Event::Feedback(super::label(
                                "已另存为新截图",
                                "Saved as a new screenshot",
                            )));
                        },
                    )
                }) {
                    post(Event::Feedback(super::label(
                        "无法完成贴图操作。",
                        "Could not complete this pin action.",
                    )));
                }
            }
            "scale" if v.image.is_some() && !v.folded => {
                if let (Some(size), Some(panel)) = (v.image, self.panel())
                    && let Some(area) = panel.area()
                {
                    let scale = panel.scale().max(1.);
                    let r = andthen_core::pins::interaction::andthen_pin_resize_frame(
                        v.frame,
                        Point::new(size.x / scale, size.y / scale),
                        area,
                        true,
                    );
                    pins::position(&self.owner, r, true)
                }
                self.menu.set(None);
            }
            "play" | "loop" | "mute" | "seek" | "retry" => {
                if let Some(player) = self.player.get() {
                    player.control(op, id)
                }
                return;
            }
            "close" => {
                if pins::remove(&self.owner) {
                    crate::recognition::pin_changed(&self.owner);
                    for token in self.panels.borrow().keys() {
                        overlay::close(*token);
                    }
                }
                return;
            }
            "hover" => {
                if let Some(c) = decoder {
                    c.invoke(op, id, value, false);
                }
                if id != "1" || self.tools.get() || v.folded {
                    return;
                }
                self.tools.set(true);
            }
            "options" => {
                if self.menu.take().is_none() {
                    self.open_menu(MenuAnchor::Toolbar);
                }
            }
            "escape" if self.menu.get().is_some() => self.menu.set(None),
            "drag" => {
                if self.gesture.borrow().is_some() || self.sampling(pins::Sampling::Follow) {
                    return;
                }
                let fold = DesktopWorkspace::application()
                    .and_then(|a| a.preferences.get().map(|p| p.panel().1))
                    .unwrap_or(true);
                let g = andthen_pin_gesture(
                    self.activity(&v),
                    Pointer {
                        point: os::mouse(),
                        frame: v.frame,
                        revision: 0,
                    },
                    self.transition.get().is_some(),
                    id == "resize",
                    id == "double" && fold,
                );
                match g.action {
                    GestureAction::Track => {
                        self.gesture.replace(Some(g));
                        self.menu.set(None);
                    }
                    GestureAction::Fold => return self.perform("fold", "", ""),
                    _ => return,
                }
            }
            "fold" => {
                if self.transition.get().is_some() || !pins::command(&self.owner, op, id) {
                    return;
                }
                self.menu.set(None);
                self.tools.set(false);
                if let Some(after) = pins::view(&self.owner) {
                    let (r, i) = if after.folded {
                        (v.frame, after.frame)
                    } else {
                        (after.frame, v.frame)
                    };
                    let fold = Fold::new(after.folded, r, i);
                    // Do not create a desktop-spanning surface when a moving
                    // pin has travelled to a different monitor from its home.
                    if self.panel().and_then(|p| p.area()).is_some_and(|area| {
                        fold.window.width <= r.width.max(area.width + 12.)
                            && fold.window.height <= r.height.max(area.height + 12.)
                    }) {
                        self.transition.set(Some(Transition {
                            fold,
                            started: Instant::now(),
                        }));
                    }
                }
            }
            "compose" if v.note.as_deref() == Some(id) => {
                pins::command(&self.owner, op, value);
            }
            "convert" | "toggleEdit" | "task" | "pass" | "hide" | "mode" | "speed"
            | "speedDefault" | "font" | "opacity" => {
                if !pins::command(&self.owner, op, id) {
                    return;
                }
                if matches!(op, "convert" | "toggleEdit" | "hide" | "pass") {
                    self.menu.set(None)
                }
            }
            "startSampling" | "stopSampling" | "sample" if decoder.is_some() => {
                self.menu.set(None);
                if op == "sample" {
                    if v.hidden {
                        pins::command(&self.owner, "hide", "");
                    }
                    if v.folded {
                        pins::command(&self.owner, "fold", "");
                    }
                }
                self.sampling(match op {
                    "startSampling" => pins::Sampling::Start,
                    "stopSampling" => pins::Sampling::Stop,
                    _ => pins::Sampling::Toggle,
                });
            }
            _ if decoder.is_some() => {
                if op == "edit" {
                    self.sampling(pins::Sampling::Stop);
                    if v.hidden {
                        pins::command(&self.owner, "hide", "");
                    }
                    if v.folded {
                        pins::command(&self.owner, "fold", "");
                    }
                    self.draw();
                }
                if op != "effect" {
                    self.menu.set(None);
                }
                if let Some(c) = decoder {
                    c.invoke(op, id, value, false);
                }
                if matches!(
                    op,
                    "lens" | "move" | "range" | "release" | "pick" | "rangeEnd"
                ) {
                    return;
                }
            }
            _ => return,
        }
        self.draw()
    }
    fn track_drag(self: &Rc<Self>, p: &pins::View, body: &Panel, point: Point, pressed: bool) {
        let Some(mut gesture) = self.gesture.take() else {
            return;
        };
        let drag = andthen_pin_drag(
            &mut gesture,
            Pointer {
                point,
                frame: p.frame,
                revision: 0,
            },
            pressed,
        );
        let mut r = p.frame;
        let resize = matches!(drag.action, GestureAction::Resize);
        match drag.action {
            GestureAction::Move => {
                r.x = drag.value.x;
                r.y = drag.value.y;
            }
            GestureAction::Resize => {
                let size = andthen_pin_resized(
                    drag.value,
                    p.image.unwrap_or(Point::new(p.frame.width, p.frame.height)),
                    p.video,
                    p.image.is_some(),
                );
                r.y = r.top() - size.y;
                r.width = size.x;
                r.height = size.y;
            }
            GestureAction::Fold => return self.perform("fold", "", ""),
            _ => {}
        }
        if pressed {
            let dragging = gesture.is_dragging();
            self.gesture.replace(Some(gesture));
            if drag.begin {
                self.draw();
            }
            if dragging {
                Self::place(body, r, p.image.is_some());
            }
        } else {
            if r != p.frame {
                pins::position(&self.owner, r, resize)
            }
            self.draw();
        }
    }

    fn tick(self: &Rc<Self>, screens: &[pins::Monitor], now: Instant) {
        let Some(last) = self.last_tick.replace(Some(now)) else {
            return;
        };
        let Some(p) = pins::view(&self.owner) else {
            self.last_tick.set(None);
            return;
        };
        let Some(body) = self.panel() else { return };
        if self.gesture.borrow().is_some() {
            return self.track_drag(&p, &body, os::mouse(), os::pressed());
        }
        let held = self.held.get();
        let activity = self.activity(&p);
        if activity.held != held {
            self.draw();
        }
        if self.transition.get().is_none()
            && let Some(frame) = pins::motion(
                &self.owner,
                screens,
                activity,
                os::mouse(),
                (now - last).as_secs_f64(),
                p.speed,
            )
        {
            Self::place(&body, frame, p.image.is_some());
        }
    }
}

fn schedule(event: Event, delay: u64) {
    post(Event::Later(Box::new(event), delay));
}

pub(crate) fn window_ids(accessories: bool) -> Vec<u32> {
    #[cfg(windows)]
    let identify = Panel::capture_id;
    #[cfg(target_os = "macos")]
    let identify = Panel::screen_id;
    let mut ids = Vec::new();
    for display in displays() {
        for (role, panel) in display.panels.borrow().values() {
            if accessories != (*role == Part::Body)
                && let Some(n) = panel.as_ref().and_then(identify)
            {
                ids.push(n)
            }
        }
    }
    ids
}
