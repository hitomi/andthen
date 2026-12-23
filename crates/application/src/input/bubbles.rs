//! Selection and explicit copy share one interactive source per workspace.
//! All focus/clipboard samples are pulled on the UI thread without borrowing
//! the controller. A stale native reply cannot adopt a newer target or frame.
mod keys;
pub(crate) use keys::configure;
pub use keys::{
    activated, changed, cycle_title, gesture, layout_changed, observe_keys, palette_key, pulse,
    release_cycle,
};
mod picture;
pub use picture::history_image;
mod payload;
pub use payload::{Activity, ReadError, Reader};
mod peek;
mod port;
mod shortcut;
pub mod surface;
use super::{
    ClipboardFrame, copy,
    journal::Record,
    monitor::{self, Monitor},
    selection,
};
use crate::{ai::presenter, workspace::DesktopWorkspace};
use andthen_core::{
    Rect,
    input::clipboard::{
        self as board,
        control::{Gesture, andthen_gesture},
    },
};
pub use peek::{andthen_peek_selected, peek_action, peek_view};
pub use port::{Facts, Op, Post, Reading, TargetPort};
pub use shortcut::{expand_history, open_history, shortcut, shortcut_input};
use std::{
    cell::{Cell, RefCell},
    pin::Pin,
    rc::Rc,
};

pub type Clock = fn(u32) -> Pin<Box<dyn Future<Output = ()>>>;
struct Owner {
    driver: Rc<Driver>,
    monitor: Rc<Monitor>,
}
thread_local! {
    static ACTIVE:RefCell<Option<Owner>>=const{RefCell::new(None)};
}

#[derive(Clone)]
pub(super) struct Transient {
    pub event: Record,
    pub member: usize,
    pub ticket: u64,
    pub special: bool,
    pub peek: bool,
    pub anchor: Rect,
    pub bundle: Option<std::sync::Arc<str>>,
}

#[derive(Default)]
struct State {
    press: Cell<u32>,
    probe: RefCell<selection::Probe>,
    peek: RefCell<Option<peek::Book>>,
    snapshot: RefCell<Option<monitor::NativeSnapshot>>,
    grants: RefCell<Option<(u64, std::sync::Arc<[andthen_core::content::UseGrant]>)>>,
    generation: Cell<u64>,
    copying: Cell<bool>,
    picture: Cell<u64>,
    frame: Cell<u64>,
    active: Cell<u64>,
    copy_event: Cell<Option<[u8; 16]>>,
    anchor: Cell<Rect>,
    cycle: Cell<Option<crate::preferences::tools::Shortcut>>,
}
struct Driver {
    screens: Rc<dyn surface::Screens>,
    surface: surface::Surface,
    native: Rc<dyn TargetPort>,
    board: Rc<dyn Reader>,
    clock: Clock,
    state: State,
}

fn driver() -> Option<Rc<Driver>> {
    ACTIVE.with_borrow(|active| active.as_ref().map(|owner| owner.driver.clone()))
}

fn bind(active: &Rc<Driver>) -> Option<Rc<Monitor>> {
    ACTIVE.with_borrow(|owner| {
        owner
            .as_ref()
            .filter(|owner| Rc::ptr_eq(&owner.driver, active))
            .map(|owner| owner.monitor.clone())
    })
}

/// Only one global dispatcher is permitted. A trial, library switch or exit
/// detaches before the next workspace can claim any events.
pub fn start(
    adapter: Rc<dyn TargetPort>,
    board: Rc<dyn Reader>,
    count: i64,
    clock: Clock,
    screens: Rc<dyn surface::Screens>,
) -> bool {
    let Some(app) = DesktopWorkspace::application() else {
        return false;
    };
    if driver().is_some() {
        return false;
    }
    let owner = Owner {
        driver: Rc::new(Driver {
            native: adapter,
            screens,
            surface: surface::Surface::default(),
            board,
            clock,
            state: State::default(),
        }),
        monitor: app.clipboard(count),
    };
    ACTIVE.replace(Some(owner));
    if let Some(profile) = app.preferences.get() {
        profile.refresh_input(1);
    }
    true
}

fn allowed(selection: bool, id: Option<&str>) -> bool {
    DesktopWorkspace::application().is_some_and(|app| {
        app.preferences
            .get()
            .is_some_and(|p| p.allowed(selection, id.unwrap_or("")))
    })
}

impl State {
    fn ticket(&self) -> u64 {
        let v = self.generation.get().wrapping_add(1).max(1);
        self.generation.set(v);
        v
    }
    fn cancel_probe(&self) {
        self.press.set(0);
        self.probe
            .borrow_mut()
            .advance(selection::Sample::default());
    }
}

impl Driver {
    fn processing_focus(&self) -> bool {
        let frame = self.state.frame.get();
        frame != 0
            && self.state.active.get() == self.state.generation.get()
            && self.screens.processing_focus() == Some(frame)
    }
    fn live(self: &Rc<Self>, ticket: u64) -> bool {
        self.state.generation.get() == ticket && bind(self).is_some()
    }
    fn retire(&self) {
        self.state.peek.take();
        self.state.snapshot.take();
        self.state.grants.take();
        self.state.copy_event.take();
        let token = self.state.frame.take();
        if token != 0 {
            if let Some(ui) = UI.get() {
                (ui.retire)(token);
            }
            ClipboardFrame::retire(token);
        }
        let active = self.state.active.take();
        if active != 0 {
            self.native.release(active);
        }
    }
    fn reset(&self) {
        self.state.ticket();
        self.state.cycle.take();
        self.state.cancel_probe();
        self.retire();
    }
    fn gesture(self: &Rc<Self>, mut gesture: Gesture, mouse: Rect) {
        gesture.press = self.state.press.get();
        gesture.copying = self.state.copying.get();
        let result = andthen_gesture(gesture);
        if result.cancel {
            self.state.cancel_probe();
        }
        if result.close {
            self.close();
        }
        self.state.press.set(result.press);
        if result.probe {
            self.schedule((gesture.event == 2).then_some(mouse));
        }
    }
    fn sample(&self, op: i32, ticket: u64) -> selection::Sample {
        let now = self.board.activity();
        selection::Sample {
            op,
            ticket,
            pid: now.pid,
            mode: self.surface.mode.get(),
            external_app: now.pid > 0 && now.pid != std::process::id() as i32,
            pressed: op != selection::SCHEDULE && now.pressed,
            copying: self.state.copying.get(),
            allowed: allowed(true, now.bundle.as_deref()),
            ..Default::default()
        }
    }
    fn schedule(self: &Rc<Self>, mouse: Option<Rect>) {
        let sample = self.sample(selection::SCHEDULE, 0);
        let step = selection::andthen_selection_advance(&mut self.state.probe.borrow_mut(), sample);
        if step.action != selection::Action::Wait {
            return;
        }
        let probe = self.state.probe.borrow().ticket;
        let active = self.clone();
        let ticket = self.state.ticket();
        crate::workspace::jobs::task(async move {
            (active.clock)(step.delay_millis).await;
            if active.live(ticket) && !active.resolve_selection(ticket, probe, mouse) {
                active.native.release(ticket);
            }
            Ok(())
        });
    }
    fn resolve_selection(self: &Rc<Self>, ticket: u64, probe: u64, mouse: Option<Rect>) -> bool {
        let due = self.sample(selection::DUE, probe);
        if self.state.probe.borrow_mut().advance(due) != selection::Action::Read {
            return false;
        }
        let Some(source) = self.observation(Op::Selection, ticket) else {
            return false;
        };
        if source.facts.pid != due.pid || !self.live(ticket) || source.text.is_none() {
            return false;
        }
        let Some(anchor) = source
            .facts
            .located
            .then_some(source.facts.anchor)
            .or(mouse)
        else {
            return false;
        };
        let Some(check) = self.native.read(Op::Check, ticket) else {
            return false;
        };
        let mut reply = self.sample(selection::RESOLVED, probe);
        reply.current = check.facts.current;
        reply.matches = source.text == check.text;
        if self.state.probe.borrow_mut().advance(reply) != selection::Action::Show {
            return false;
        }
        self.show(ticket, source, anchor, false, None)
    }
    fn show(
        self: &Rc<Self>,
        ticket: u64,
        source: Reading,
        anchor: Rect,
        special: bool,
        copy: Option<Record>,
    ) -> bool {
        if !self.live(ticket) {
            return false;
        }
        let info = Transient {
            event: copy.unwrap_or_else(Record::now),
            member: 0,
            ticket,
            peek: false,
            special,
            anchor,
            bundle: source.bundle.map(Into::into),
        };
        let frame = ClipboardFrame::bubble(
            DesktopWorkspace::worker_token().unwrap_or_default(),
            info,
            source.text.unwrap_or_default(),
            source.app,
            source.url,
            source.items,
            source.image,
        );
        let Some(frame) = frame else {
            return false;
        };
        self.state.active.set(ticket);
        self.state.frame.set(frame);
        self.state.copy_event.set(copy.map(|event| event.id));
        self.state.anchor.set(anchor);
        presenter::dismiss();
        if !self.claim(ticket, special)
            || !self.live(ticket)
            || UI.get().is_some_and(|ui| !(ui.present)(frame, anchor))
        {
            if self.state.active.get() == ticket {
                self.retire();
                self.close();
            }
            return false;
        }
        if UI.get().is_some() {
            let clock = self.clock;
            crate::workspace::jobs::task(async move {
                loop {
                    clock(350).await;
                    if !validate(frame) {
                        break;
                    }
                }
                Ok(())
            });
        }
        true
    }

    fn special(self: &Rc<Self>) {
        let Some(monitor) = bind(self) else {
            return;
        };
        if self.state.copying.get() || self.surface.blocked() {
            return;
        }
        let previous = self.state.active.get();
        let anchor = if previous != 0
            && self.state.frame.get() != 0
            && self.surface.mode.get() == 5
            && self
                .native
                .read(Op::Position, previous)
                .is_some_and(|s| s.facts.current)
        {
            Some(self.state.anchor.get())
        } else {
            None
        };
        self.close();
        let ticket = self.state.ticket();
        self.state.copying.set(true);
        let active = self.clone();
        if !crate::workspace::jobs::task(async move {
            let result = active.copy(ticket, &monitor, anchor).await;
            active.state.copying.set(false);
            if let Err(error) = result {
                if active.live(ticket) {
                    active.alert(error);
                }
                active.native.release(ticket);
            }
            Ok(())
        }) {
            self.state.copying.set(false);
        }
    }

    async fn copy(
        self: &Rc<Self>,
        ticket: u64,
        monitor: &Monitor,
        anchor: Option<Rect>,
    ) -> Result<(), i32> {
        if !self.live(ticket) {
            return Err(0);
        }
        let epoch = monitor.state.get().recording_epoch();
        let mut source = self.observation(Op::CopyTarget, ticket).ok_or(1)?;
        let generation = self.board.generation().ok_or(0)?;
        let record = allowed(false, source.bundle.as_deref());
        if !self.live(ticket) || !monitor::andthen_monitor_begin(monitor, generation, epoch, record)
        {
            return Err(2);
        }
        let outcome = async {
            let gate = || {
                self.live(ticket)
                    && monitor.state.get().active_copy()
                    && self.board.generation() == Some(generation)
            };
            match self.native.post(ticket, true, false, &gate) {
                port::Post::Ok => {}
                port::Post::Lost | port::Post::Unknown => return Err(3),
                port::Post::Denied => {
                    self.board.control(
                        source.bundle.as_deref(),
                        source.app.as_deref().unwrap_or_default(),
                    );
                    return Err(0);
                }
                port::Post::Protected => return Err(7),
                port::Post::Changed => {
                    return Err(if self.board.generation().is_some() {
                        2
                    } else {
                        0
                    });
                }
            }
            let mut sample = copy::Sample::default();
            let mut acquired = None;
            loop {
                if !self.live(ticket) {
                    return Err(0);
                }
                sample.count = self.board.generation().ok_or(0)?;
                let step = monitor::andthen_monitor_advance(monitor, sample);
                let count = sample.count;
                sample = copy::Sample::default();
                match step.action {
                    copy::Action::Wait => {
                        (self.clock)(step.delay_millis).await;
                        if !self.live(ticket) {
                            return Err(0);
                        }
                        sample.focused = self
                            .native
                            .read(Op::Position, ticket)
                            .ok_or(0)?
                            .facts
                            .current;
                    }
                    copy::Action::Markers => {
                        let meta = self.board.header().ok_or(0)?;
                        sample.empty = meta.empty;
                        sample.source_matches = meta
                            .markers
                            .iter()
                            .all(|id| !id.is_empty() && Some(id) == source.bundle.as_ref());
                    }
                    copy::Action::Content => {
                        let (payload, mut material) = self.fetch(ticket)?;
                        if payload.image && self.protect(ticket, &mut material).await.is_none() {
                            return Err(0);
                        }
                        acquired = Some(material);
                        source.text = payload.text;
                        source.items = payload.items;
                        source.image = payload.image;
                    }
                    copy::Action::Verify => {
                        sample.focused = self
                            .native
                            .read(Op::Position, ticket)
                            .ok_or(0)?
                            .facts
                            .current;
                        sample.allowed = allowed(false, source.bundle.as_deref());
                    }
                    copy::Action::Record | copy::Action::Present => {
                        let save = step.action == copy::Action::Record;
                        let url = source.url.clone().filter(|_| save);
                        monitor.remember(count, source.app.clone(), url.clone());
                        let (tx, rx) = if source.image && UI.get().is_some() {
                            let (tx, rx) = async_channel::bounded(1);
                            (Some(tx), Some(rx))
                        } else {
                            (None, None)
                        };
                        let port = acquired.take().ok_or(0)?;
                        if let monitor::NativeSnapshot::Group(items) = port {
                            let event = if save {
                                monitor::NativeSnapshot::Group(items.clone()).enqueue(
                                    monitor,
                                    (source.app.clone(), url),
                                    None,
                                )
                            } else {
                                Record::now()
                            };
                            source.facts.anchor = anchor.unwrap_or(source.facts.anchor);
                            peek::group(self, ticket, source, items, Some(event));
                            return Ok(());
                        }
                        self.state.snapshot.replace(Some(port.clone()));
                        let event = if save {
                            Some(port.enqueue(monitor, (source.app.clone(), url), tx))
                        } else {
                            if let Some(tx) = tx {
                                payload::thumbnail(&port, tx);
                            }
                            None
                        };
                        let rect = anchor.unwrap_or(source.facts.anchor);
                        if !self.show(ticket, source, rect, true, event) {
                            return Err(0);
                        }
                        if let Some(rx) = rx {
                            let frame = self.state.frame.get();
                            crate::workspace::jobs::task(async move {
                                if let Ok(image) = rx.recv().await
                                    && driver()
                                        .is_some_and(|active| active.state.frame.get() == frame)
                                    && let Some(ui) = UI.get()
                                {
                                    (ui.thumbnail)(frame, image);
                                }
                                Ok(())
                            });
                        }
                        return Ok(());
                    }
                    copy::Action::Lost => return Err(3),
                    copy::Action::Timeout => return Err(4),
                    copy::Action::Incomplete => return Err(5),
                    copy::Action::Reject => return Err(2),
                }
            }
        }
        .await;
        let count = self.board.generation().unwrap_or(generation);
        monitor.change(board::END, count, false);
        outcome
    }
}

impl Transient {
    pub(in crate::input) fn grant(&self) -> Option<andthen_core::content::UseGrant> {
        let d = driver().filter(|d| d.state.active.get() == self.ticket)?;
        d.state
            .grants
            .borrow()
            .as_ref()
            .filter(|(ticket, _)| *ticket == self.ticket)
            .and_then(|(_, grants)| grants.get(self.member).cloned())
    }

    pub(in crate::input) fn frozen(&self) -> Option<monitor::NativeSnapshot> {
        let d = driver().filter(|d| d.state.active.get() == self.ticket && d.live(self.ticket))?;
        d.state.snapshot.borrow().clone()
    }
    pub(super) fn anchor(&self) -> Rect {
        driver()
            .filter(|active| active.state.active.get() == self.ticket)
            .map_or(self.anchor, |active| active.state.anchor.get())
    }

    pub(super) fn document(&self) -> Option<crate::ai::runner::document::Document> {
        let d = driver().filter(|d| d.state.active.get() == self.ticket)?;
        let monitor::NativeSnapshot::Image { data, masks, .. } =
            d.state.snapshot.borrow().as_ref()?.clone()
        else {
            return None;
        };
        Some(crate::ai::runner::document::Document::from_composite(
            data.as_slice().into(),
            masks.map(Into::into),
            d.board.vision()?,
            Some(self.grant()?),
        ))
    }

    pub(crate) fn current(&self, text: &str) -> bool {
        let Some(active) = driver().filter(|d| d.state.active.get() == self.ticket) else {
            return false;
        };
        if self.peek {
            return active.live(self.ticket) && active.state.peek.borrow().is_some();
        }
        // The source was verified before expanding the action panel. Its
        // own focus must not invalidate the immutable input during the job.
        if active.processing_focus() {
            return active.live(self.ticket)
                && (self.special || allowed(true, self.bundle.as_deref()));
        }
        let Some(check) = active.native.read(
            if self.special {
                Op::Position
            } else {
                Op::Check
            },
            self.ticket,
        ) else {
            return false;
        };
        check.facts.current
            && (self.special
                || (check.text.as_deref() == Some(text) && allowed(true, check.bundle.as_deref())))
            && active.live(self.ticket)
    }
}

pub fn stop() {
    if let Some(active) = driver() {
        if let Some(ui) = UI.get() {
            (ui.cancel_hint)();
        }
        active.close();
        active.end_queue();
        ACTIVE.take();
    }
}

fn button_width(frame: u64, en: bool) -> f64 {
    let Some(source) = ClipboardFrame::get(frame) else {
        return 0.;
    };
    let buttons = source.toolbar(frame, false).menu().width(en);
    let suggestion = source.image.is_none()
        && source.files.is_empty()
        && !matches!(
            source.suggestion().kind,
            andthen_core::intelligence::Kind::None
        );
    buttons + if suggestion { 100. } else { 0. }
}

/// Commands arriving on a secondary menu retain the original immutable frame.
/// Screen movement repositions the same source without minting a new lease.
pub struct Display {
    pub disable: bool,
    pub width: f64,
    pub special: bool,
}
#[derive(Clone, Copy)]
pub struct Presenter {
    pub present: fn(u64, Rect) -> bool,
    pub retire: fn(u64),
    pub cancel_hint: fn(),
    pub movie: fn(&[String]) -> bool,
    pub thumbnail: fn(u64, Vec<u8>),
    pub peek: fn(),
    pub history_changed: fn(),
}
thread_local! {
    static UI:Cell<Option<Presenter>>=const{Cell::new(None)};
}
pub fn install(ui: Presenter) {
    UI.set(Some(ui));
}
pub fn describe(frame: u64, english: bool) -> Option<Display> {
    let content = ClipboardFrame::get(frame)?;
    let t = content.transient.as_ref()?;
    let disable = t
        .bundle
        .as_ref()
        .is_some_and(|s| !s.is_empty() && allowed(true, Some(s)));
    let width = (if t.special { 240. } else { 86. })
        + button_width(frame, english)
        + if content.image.is_some() { 86. } else { 20. };
    Some(Display {
        disable,
        width,
        special: t.special,
    })
}
pub fn open_hint(generation: i64) {
    let Some(d) = driver() else {
        return;
    };
    let Some(m) = bind(&d) else {
        return;
    };
    if m.change(board::HINT, generation, false).effect == board::Effect::Ready
        && d.board.generation() == Some(generation)
    {
        peek::open(&d, false);
    }
}
/// A late timer, menu or AX callback must never dismiss the next source.
fn validate(frame: u64) -> bool {
    let Some(d) = driver().filter(|d| d.state.frame.get() == frame) else {
        return false;
    };
    let valid = ClipboardFrame::get(frame).is_some_and(|f| f.bubble_valid());
    if d.state.frame.get() != frame {
        return false;
    }
    if !valid {
        d.close();
    }
    valid
}

/// Restore the selection owner only while our own Windows action panel
/// still has focus. Later commands must pass the normal field/text checks.
#[cfg(any(windows, test))]
pub fn resume_toolbar(frame: u64, panel: i64) {
    let Some(d) = driver().filter(|d| frame != 0 && panel != 0 && d.state.frame.get() == frame)
    else {
        return;
    };
    let ticket = d.state.active.get();
    if ticket != 0 && d.live(ticket) {
        d.surface.resumed.take();
        d.native.target(Op::Bind, ticket, panel);
        let restored = d.state.frame.get() == frame && d.live(ticket) && d.native.resume(ticket);
        d.native.target(Op::Bind, ticket, 0);
        if restored
            && let Some(source) = d.native.read(Op::Position, ticket)
            && source.facts.current
            && d.state.frame.get() == frame
            && d.live(ticket)
        {
            d.surface.resumed.set(Some((frame, source.facts.pid)));
        }
    }
}

pub fn command(frame: u64, op: &str) {
    let Some(d) = driver().filter(|d| d.state.frame.get() == frame) else {
        return;
    };
    if matches!(op, "close" | "finishPreview") {
        d.close();
        return;
    }
    if !validate(frame) {
        return;
    }
    match op {
        "details" => {
            let keep = ClipboardFrame::get(frame)
                .and_then(|v| v.transient.as_ref().map(|t| t.special))
                .unwrap_or(false);
            shortcut::history(&d, keep, None, None);
        }
        "exclude" => {
            keys::exclude(frame);
            if d.state.frame.get() == frame {
                d.close();
            }
        }
        "pin" | "ocr" | "qr" => picture::launch(frame, picture::Source::Special, op),
        _ => (),
    }
}
