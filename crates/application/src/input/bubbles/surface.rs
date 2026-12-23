//! The workspace owns the active interaction, its destination, the frozen
//! deletion proof and any pending queue. OS capabilities are leased by ID.
//! No menu state or clipboard descriptor is round-tripped through the host.
use super::*;
use crate::{
    content::Selection,
    input::{archive::index, history::browser, paste},
};
use andthen_core::input::{
    CYCLE, PEEK,
    clipboard::{
        control::{Destination, Entry, andthen_revalidate},
        transfer::Transfer,
    },
};
use std::rc::Weak;
use uuid::Uuid;
mod delivery;

const QUICK: i32 = 1;
const HISTORY: i32 = 2;
pub(super) const SELECTION: i32 = 5;
const SPECIAL: i32 = 6;
const PERMISSION: i32 = -610;
const LOST: i32 = -611;

pub struct Projection {
    pub mode: i32,
    pub blocked: bool,
    pub permission: bool,
    pub target: Option<String>,
    pub failure: i32,
    pub retry: Option<Uuid>,
    pub review: Option<u64>,
}
pub trait Screens {
    /// The frozen toolbar frame whose processing view or pending receiver is key.
    fn processing_focus(&self) -> Option<u64>;
    fn observe(&self, mode: i32, queued: bool, reset: bool);
    fn present(&self, anchor: Rect, count: usize, state: Projection) -> u64;
    fn refresh(&self, id: u64, state: Projection);
    fn close(&self, id: u64);
    fn progress(&self, anchor: Rect, blocked: bool, permission: bool, error: i32) -> u64;
    fn end_progress(&self, id: u64);
    fn focus(&self, id: u64, visible: bool);
    fn move_window(&self, id: u64, anchor: Rect, count: usize);
    fn feedback(&self, code: i32);
}

/// An editor is scoped to its exact window, document, selection and IME state.
/// Never re-capture the active input after a picker has taken focus.
pub trait LocalEditor {
    fn bind(&self, window: i64);
    fn current(&self) -> bool;
    fn insert(&self, input: &Selection, gate: &dyn Fn() -> bool) -> bool;
}
pub struct Editor {
    pub name: String,
    pub bundle: Option<String>,
    pub lease: Box<dyn LocalEditor>,
}

struct Target {
    editor: Option<Box<dyn LocalEditor>>,
    driver: Weak<Driver>,
    handle: u64,
    pid: i32,
    name: String,
    bundle: Option<String>,
    local: bool,
}
impl Target {
    fn sample(&self, driver: &Driver, op: Op) -> Option<port::Facts> {
        if let Some(editor) = &self.editor {
            let mut facts = port::Facts {
                local: true,
                current: editor.current(),
                ..Default::default()
            };
            if op == Op::Anchor {
                facts.anchor = driver.board.position();
            }
            Some(facts)
        } else {
            driver.observation(op, self.handle).map(|s| s.facts)
        }
    }
    fn insert(
        &self,
        driver: &Driver,
        text: Option<&Selection>,
        gate: &dyn Fn() -> bool,
    ) -> crate::delivery::Outcome {
        use crate::delivery::Outcome;
        if let Some(editor) = &self.editor {
            if text.is_some_and(|input| {
                input
                    .single()
                    .and_then(|item| item.text())
                    .is_some_and(|body| !body.is_empty())
                    && editor.insert(input, gate)
            }) {
                Outcome::Confirmed
            } else {
                Outcome::Failed
            }
        } else {
            match driver.native.post(self.handle, false, text.is_some(), gate) {
                port::Post::Ok => Outcome::Sent,
                port::Post::Unknown => Outcome::Unknown,
                _ => Outcome::Failed,
            }
        }
    }
}
impl Drop for Target {
    fn drop(&mut self) {
        if self.editor.is_none()
            && let Some(d) = self.driver.upgrade()
        {
            d.native.release(self.handle);
        }
    }
}

#[derive(Default)]
pub(super) struct Surface {
    pub(super) mode: Cell<i32>,
    panel: Cell<u64>,
    window: Cell<i64>,
    handles: Cell<u64>,
    target: RefCell<Option<Rc<Target>>>,
    // One foreground notification after collapsing the processing panel.
    // This identifies a toolbar frame and process, never an insertion target.
    pub(super) resumed: Cell<Option<(u64, i32)>>,
    denied: RefCell<Option<Rc<Target>>>,
    review: RefCell<Option<index::Review>>,
    retry: Cell<Option<(Uuid, Entry)>>,
    error: Cell<i32>,
    pub(super) transfer: Transfer,
    queue: RefCell<Option<Rc<delivery::Queue>>>,
    progress: Cell<u64>,
}
impl Surface {
    pub(super) fn owns(&self, token: u64) -> bool {
        token != 0 && self.panel.get() == token
    }
    pub(super) fn owner(&self) -> Option<i32> {
        self.target.borrow().as_ref().map(|t| t.pid)
    }
    fn target(&self) -> Option<Rc<Target>> {
        self.target.borrow().clone()
    }
    fn queued(&self) -> bool {
        self.queue.borrow().is_some()
    }
    fn reviewing(&self) -> bool {
        self.review.borrow().is_some()
    }
    pub(super) fn blocked(&self) -> bool {
        self.transfer.busy() || self.reviewing()
    }
    fn review(&self, id: index::Request) -> Result<(), i32> {
        let proof = index::apply(id)?;
        browser::reviewing(proof.is_some());
        self.review.replace(proof);
        Ok(())
    }
    fn state(&self) -> Projection {
        let permission = self.denied.borrow().is_some();
        Projection {
            mode: self.mode.get(),
            blocked: self.queued(),
            permission,
            target: self.target.borrow().as_ref().map(|t| t.name.clone()),
            failure: if permission { 0 } else { self.error.get() },
            retry: self.retry.get().map(|(id, _)| id),
            review: self.review.borrow().as_ref().map(|r| r.0),
        }
    }
    fn clear_error(&self, code: i32) {
        self.error.set(code);
        self.retry.take();
    }
}

impl Driver {
    fn observe(&self, reset: bool) {
        self.screens
            .observe(self.surface.mode.get(), self.surface.queued(), reset)
    }
    fn update(&self) {
        let s = &self.surface;
        let id = s.panel.get();
        if id != 0 {
            self.screens.refresh(id, s.state());
        }
    }
    pub(super) fn alert(&self, code: i32) {
        if code != 0 {
            self.screens.feedback(code);
        }
    }
    fn unmount(&self) {
        self.surface.window.set(0);
        let id = self.surface.panel.take();
        if id != 0 {
            self.screens.close(id)
        }
    }
    pub(super) fn close(&self) {
        self.reset();
        self.surface.transfer.invalidate_panel();
        let s = &self.surface;
        s.mode.set(0);
        s.target.take();
        s.resumed.take();
        s.denied.take();
        s.clear_error(0);
        s.review.take();
        browser::close();
        self.unmount();
        self.observe(false);
    }
    fn present(&self, mode: i32, anchor: Rect) {
        self.unmount();
        let s = &self.surface;
        s.mode.set(mode);
        self.state.anchor.set(anchor);
        self.observe(false);
        let id = self.screens.present(anchor, browser::count(), s.state());
        s.panel.set(id);
        if id == 0 {
            self.close();
        }
    }
    fn acquire(self: &Rc<Self>, prior: Option<u64>) -> Option<Rc<Target>> {
        let id = self.surface.handles.get().wrapping_add(1).max(1);
        self.surface.handles.set(id);
        let handle = id | (1 << 63);
        if prior.is_none()
            && let Some(local) = self.board.editor(self.surface.window.get())
        {
            return Some(Rc::new(Target {
                driver: Rc::downgrade(self),
                editor: Some(local.lease),
                handle,
                pid: std::process::id() as i32,
                name: local.name,
                bundle: local.bundle,
                local: true,
            }));
        }
        let facts = self.native.target(
            if prior.is_some() {
                Op::Retain
            } else {
                Op::Acquire
            },
            handle,
            prior.map_or(self.surface.window.get(), |v| v as i64),
        )?;
        Some(Rc::new(Target {
            driver: Rc::downgrade(self),
            handle,
            editor: None,
            pid: facts.facts.pid,
            name: facts.app.unwrap_or_default(),
            bundle: facts.bundle,
            local: facts.facts.local,
        }))
    }
    pub(super) fn claim(self: &Rc<Self>, ticket: u64, special: bool) -> bool {
        let Some(target) = self.acquire(Some(ticket)) else {
            return false;
        };
        self.surface.target.replace(Some(target));
        self.surface
            .mode
            .set(if special { SPECIAL } else { SELECTION });
        self.observe(false);
        true
    }
    fn validate(&self, target: &Target) -> Result<(), i32> {
        let sample = target.sample(self, Op::Validate).ok_or(LOST)?;
        if sample.current {
            Ok(())
        } else if sample.denied {
            Err(PERMISSION)
        } else if sample.protected {
            Err(7)
        } else {
            Err(LOST)
        }
    }
    fn permission(&self, target: Option<Rc<Target>>) {
        self.close();
        let target = target.as_ref().filter(|t| !t.local);
        self.board.control(
            target.and_then(|t| t.bundle.as_deref()),
            target.map_or("", |t| &t.name),
        );
    }
    fn check_target(&self) {
        let s = &self.surface;
        let mode = s.mode.get();
        // A processing view can keep the frozen input, never the right to
        // insert into a field that has lost focus. Queues have their own lease.
        if self.processing_focus() {
            s.target.take();
            self.check_progress();
            return;
        }
        if let Some(t) = s.target() {
            let status = t.sample(self, Op::Inspect).unwrap_or_default();
            let matches = mode != SELECTION || self.selection_current();
            if !s.target().is_some_and(|cur| Rc::ptr_eq(&t, &cur)) {
                return;
            }
            match andthen_revalidate(mode, status.current, matches, status.denied) {
                Destination::Close => self.close(),
                Destination::Detach | Destination::Permission => {
                    s.denied.replace(status.denied.then_some(t));
                    s.target.take();
                    self.update();
                }
                Destination::Keep => (),
            }
        }
        self.check_progress();
    }
    fn selection_current(&self) -> bool {
        ClipboardFrame::get(self.state.frame.get()).is_some_and(|f| f.bubble_valid())
    }
    fn layout(&self) {
        if let Some(ui) = UI.get() {
            (ui.cancel_hint)();
        }
        self.state.cancel_probe();
        let mode = self.surface.mode.get();
        match mode {
            HISTORY => return,
            PEEK => {
                self.close();
                return;
            }
            0 => {
                if self.state.copying.get() {
                    self.reset();
                }
                return;
            }
            _ => {}
        }
        let ticket = self.state.generation.get();
        let op = if mode == SELECTION {
            Op::Locate
        } else {
            Op::Anchor
        };
        let status = self
            .surface
            .target()
            .and_then(|t| t.sample(self, op))
            .filter(|s| s.current && (mode != SELECTION || s.located && self.selection_current()));
        if self.state.generation.get() != ticket {
            return;
        }
        let anchor = match status {
            Some(s) => s.anchor,
            // A verified copy can be repositioned without the original field.
            _ if mode == SPECIAL => {
                self.surface.target.take();
                self.board.position()
            }
            _ => return self.close(),
        };
        self.state.anchor.set(anchor);
        if matches!(mode, QUICK | CYCLE) {
            self.screens
                .move_window(self.surface.panel.get(), anchor, browser::count());
        } else if UI
            .get()
            .is_some_and(|ui| !(ui.present)(self.state.frame.get(), anchor))
        {
            self.close();
        }
    }
    fn capture(self: &Rc<Self>) {
        let target = self.acquire(None);
        self.close();
        self.surface.target.replace(target);
    }
    fn history(&self, keep: bool) {
        if let Some(target) = self.surface.target()
            && let Err(code) = self.validate(&target)
        {
            if code == PERMISSION {
                self.surface.denied.replace(Some(target));
            }
            self.surface.target.take();
        }
        let rect = if keep {
            self.state.anchor.get()
        } else {
            self.surface
                .target()
                .and_then(|t| t.sample(self, Op::Anchor))
                .map_or_else(|| self.board.position(), |v| v.anchor)
        };
        self.present(HISTORY, Rect::new(rect.x, rect.y, 0., 0.));
    }
    fn quick(self: &Rc<Self>, cycle: bool) {
        self.capture();
        let Some(target) = self.surface.target() else {
            self.alert(-612);
            return;
        };
        if self.surface.queued() {
            self.close();
            self.alert(-613);
            return;
        }
        if let Err(e) = self.validate(&target) {
            if e == PERMISSION {
                self.permission(Some(target));
            } else {
                self.close();
                self.alert(e);
            }
            return;
        }
        let Some(status) = target.sample(self, Op::Anchor) else {
            self.close();
            return;
        };
        match browser::quick(cycle) {
            Ok(0) => {
                self.close();
                self.alert(-614);
            }
            Ok(_) => self.present(if cycle { CYCLE } else { QUICK }, status.anchor),
            Err(e) => {
                self.close();
                self.alert(e);
            }
        }
    }
    pub(super) fn palette(self: &Rc<Self>, action: shortcut::Action) {
        use shortcut::Action::*;
        match action {
            Quick | Cycle => self.quick(action == Cycle),
            History | KeepHistoryTarget => self.history(action == KeepHistoryTarget),
            Peek => self.present(PEEK, self.board.position()),
            CaptureHistoryTarget => self.capture(),
            CheckTarget => self.check_target(),
            Observe => self.observe(false),
            Focus => self.screens.focus(self.surface.panel.get(), true),
            ScreenLayout => self.layout(),
            SubmitCycle => {
                if self.surface.mode.get() == CYCLE {
                    if self
                        .surface
                        .target()
                        .is_some_and(|t| t.sample(self, Op::Inspect).is_some_and(|s| s.current))
                    {
                        self.confirm(false, None)
                    } else {
                        self.close()
                    }
                }
            }
            Step => {
                self.surface
                    .clear_error(browser::step().err().unwrap_or_default());
                self.update();
            }
        }
    }
    fn reload(&self, clear: bool) {
        match browser::reload(clear) {
            Ok(false) => self.close(),
            Ok(true) => self.update(),
            Err(e) => {
                self.surface.clear_error(e);
                self.update();
            }
        }
        if self.surface.queued() {
            self.show_progress();
        }
    }
    fn handle_review(&self, op: &str, id: &str, token: u64) {
        if op != "escapeReview" && id.parse::<u64>() != Ok(token) {
            return;
        }
        let outcome = match op {
            "cancel" | "escapeReview" => Ok(None),
            "delete" => index::apply(index::Request::Remove(token)),
            _ => return,
        };
        if self
            .surface
            .review
            .borrow()
            .as_ref()
            .is_none_or(|r| r.0 != token)
        {
            return;
        }
        self.surface.review.take();
        browser::reviewing(false);
        self.surface
            .clear_error(outcome.as_ref().err().copied().unwrap_or(0));
        if op == "delete" {
            self.reload(outcome.is_ok())
        } else {
            self.update();
        }
    }
    fn command(self: &Rc<Self>, op: &str, id: &str) {
        let s = &self.surface;
        if op == "close" || op == "finishPreview" {
            self.close();
            return;
        }
        let proof = s.review.borrow().as_ref().map(|r| r.0);
        if let Some(token) = proof {
            self.handle_review(op, id, token);
            return;
        }
        if s.transfer.busy() {
            return;
        }
        match op {
            "access" => {
                let blocked = s.denied.borrow().clone();
                self.permission(blocked.or_else(|| s.target()));
            }
            "pasteThrough" => {
                let target = s.target();
                if let Some(target) = target.as_ref().filter(|t| !t.local)
                    && !self.native.resume(target.handle)
                {
                    self.close();
                    self.alert(LOST);
                    return;
                }
                self.close();
                if let Some(t) = target {
                    if let Err(e) = self.validate(&t) {
                        if e == PERMISSION {
                            self.permission(Some(t))
                        } else {
                            self.alert(e)
                        }
                    } else if t.local {
                        self.alert(LOST);
                    } else {
                        match self.native.post(t.handle, false, false, &|| true) {
                            port::Post::Ok => {}
                            port::Post::Denied => self.permission(Some(t)),
                            _ => self.alert(LOST),
                        }
                    }
                }
            }
            "plainRetry" => {
                if let Some((key, entry)) = s.retry.get()
                    && Uuid::parse_str(id) == Ok(key)
                {
                    self.confirm(false, Some(entry));
                }
            }
            "copy" => {
                if let Some((_, entry)) = browser::active() {
                    self.copy_entry(entry);
                }
            }
            "clear" | "remove" | "top" | "favorite" if s.mode.get() == HISTORY => {
                let request = if op == "clear" {
                    index::Request::Clear(id == "all")
                } else {
                    let Some((token, _)) = browser::active() else {
                        return;
                    };
                    match op {
                        "remove" => index::Request::ReviewSelection(token),
                        "top" => index::Request::Pin(token),
                        _ => index::Request::Favorite(token),
                    }
                };
                let result = s.review(request);
                s.clear_error(result.err().unwrap_or(0));
                if s.reviewing() || s.error.get() != 0 {
                    self.update();
                } else {
                    self.reload(false);
                }
            }
            "sync" => {
                s.clear_error(0);
                self.update();
            }
            _ => (),
        }
    }
}
pub fn accessibility_changed() {
    let Some(d) = driver() else { return };
    d.state.cancel_probe();
    d.observe(true);
    if d.surface.mode.get() == HISTORY {
        let denied = d.surface.denied.borrow().clone();
        if let Some(target) = denied
            && target.sample(&d, Op::Inspect).is_some_and(|s| !s.denied)
        {
            d.surface.denied.take();
        }
        if let Some(target) = d.surface.target()
            && target.sample(&d, Op::Inspect).is_some_and(|s| s.denied)
        {
            d.surface.denied.replace(Some(target));
            d.surface.target.take();
        }
        d.update();
    }
}

pub fn ready(token: u64, window: i64) {
    if let Some(d) = driver().filter(|d| d.surface.owns(token)) {
        d.surface.window.set(window);
        if let Some(target) = d.surface.target() {
            if let Some(editor) = &target.editor {
                editor.bind(window);
            } else {
                d.native.target(Op::Bind, target.handle, window);
            }
        }
    }
}
pub fn panel_event(token: u64, op: &str, id: &str) {
    if let Some((_, deliver)) = command(token, op, id, "") {
        deliver();
    }
}

pub fn progress_event(token: u64, op: &str) {
    if let Some(d) = driver().filter(|d| d.surface.progress.get() == token) {
        d.progress_command(op);
    }
}

/// Accept the gesture before yielding to the host. A paste may need to wait
/// for modifier release. Its destination, highlighted frame and exact entry
/// must still match then, in addition to the row, queue or retry ID checks.
pub fn command(
    token: u64,
    op: &str,
    id: &str,
    value: &str,
) -> Option<(bool, impl FnOnce() + use<>)> {
    let d = driver().filter(|d| d.surface.owns(token))?;
    let s = &d.surface;
    let paste = matches!(
        op,
        "enter" | "confirm" | "paste" | "batch" | "plainRetry" | "pasteThrough"
    );
    let origin = if paste {
        if s.blocked() || s.queued() {
            return None;
        }
        Some((s.target()?.handle, browser::active(), s.transfer.ticket()))
    } else {
        None
    };
    let (op, id, value) = (op.to_owned(), id.to_owned(), value.to_owned());
    Some((paste, move || {
        let s = &d.surface;
        if bind(&d).is_none()
            || !s.owns(token)
            || s.transfer.busy() && !matches!(op.as_str(), "close" | "finishPreview")
        {
            return;
        }
        if let Some((target, selected, ticket)) = origin
            && (s.reviewing()
                || s.queued()
                || s.transfer.ticket() != ticket
                || s.target().is_none_or(|t| t.handle != target)
                || browser::active() != selected)
        {
            return;
        }
        match op.as_str() {
            "enter" => d.confirm(false, None),
            "sync" | "escapeReview" | "pasteThrough" => d.command(&op, &id),
            _ => perform(&d, &op, &id, &value),
        }
    }))
}

fn perform(d: &Rc<Driver>, op: &str, id: &str, value: &str) {
    if peek_action(op, id) {
        return;
    }
    use browser::Effect;
    match browser::command(op, id, value) {
        Some(Effect::Ignore) => (),
        Some(Effect::Refresh) => d.command("sync", ""),
        Some(Effect::History) => {
            expand_history();
        }
        Some(Effect::Paste) => d.confirm(false, None),
        Some(Effect::Batch) => d.confirm(true, None),
        Some(Effect::Remove) => d.command("remove", ""),
        Some(Effect::Clear(all)) => d.command("clear", if all { "all" } else { "matches" }),
        Some(Effect::Native) if history_image(op, id) => (),
        Some(Effect::Native) | None => d.command(op, id),
    }
}
