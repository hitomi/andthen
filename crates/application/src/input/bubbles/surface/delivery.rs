use super::*;
use andthen_core::input::clipboard::{
    control::Delivery,
    history::Cursor,
    transfer::{Effect, Event, andthen_retry_plain, andthen_transfer},
};
use paste::{Host, Operation, Session, native};

pub(super) struct Queue {
    session: Rc<Session>,
    target: Rc<Target>,
    blocked: Cell<bool>,
    failure: Cell<i32>,
}
struct TransferJob<'a> {
    d: &'a Driver,
    queue: Rc<Queue>,
    ticket: u64,
    expected: Entry,
    first: bool,
    problem: Cell<i32>,
}

impl Surface {
    fn step(&self, op: i32, ticket: u64, current: bool, permission: bool) -> Effect {
        let event = Event {
            op,
            ticket,
            mode: self.mode.get(),
            sequence: self.queued(),
            deleting: self.reviewing(),
            current,
            permission,
        };
        let next = andthen_transfer(self.transfer.get(), event);
        self.transfer.set(next.state);
        next.effect
    }
    fn delivery(&self) -> Delivery {
        Delivery {
            mode: self.mode.get(),
            queued: browser::queued(),
            busy: self.queued(),
            deleting: self.reviewing(),
            has_target: self.target.borrow().is_some(),
        }
    }
    fn queue(&self) -> Option<Rc<Queue>> {
        self.queue.borrow().clone()
    }
}

impl Driver {
    pub(super) fn invalidate(&self) {
        self.surface.step(4, 0, false, false);
    }
    pub(super) fn copy_entry(self: &Rc<Self>, entry: Entry) {
        let driver = self.clone();
        let queued = self.surface.queue();
        let focused = browser::active();
        let request = native::Request::selected(entry, false);
        if !crate::workspace::jobs::task(async move {
            let current = || {
                bind(&driver).is_some()
                    && match &queued {
                        Some(queue) => driver.surface.queue().is_some_and(|q| {
                            Rc::ptr_eq(&q, queue) && q.session.current() == Some(entry)
                        }),
                        None => {
                            focused == browser::active()
                                && focused.is_some_and(|(_, item)| item == entry)
                        }
                    }
            };
            if let Err(code) = native::copy_entry(request, current).await
                && current()
            {
                driver.alert(code);
            }
            Ok(())
        }) {
            self.alert(-605)
        }
    }
    pub(super) fn confirm(self: &Rc<Self>, batch: bool, retry: Option<Entry>) {
        let s = &self.surface;
        let Some(target) = s.target() else { return };
        let state = s.delivery();
        if batch != state.queued || s.sending.get() {
            return;
        }
        let expected = match retry {
            Some(e) => Entry { plain: true, ..e },
            None => browser::active().map(|(_, e)| e).unwrap_or_default(),
        };
        let Some(session) = browser::freeze(state, expected, retry.is_some()) else {
            return;
        };
        s.clear_error(0);
        self.run_queue(
            Rc::new(Queue {
                session,
                target,
                blocked: Cell::new(false),
                failure: Cell::new(0),
            }),
            true,
            false,
        );
    }
    fn run_queue(self: &Rc<Self>, queue: Rc<Queue>, first: bool, skip: bool) {
        let Some(expected) = queue.session.current() else {
            return;
        };
        let s = &self.surface;
        if s.step(if first { 2 } else { 3 }, 0, true, false) != Effect::Allow {
            return;
        }
        let ticket = s.transfer.get().ticket;
        s.sending.set(true);
        let request = native::Request::selected(expected, queue.target.editor.is_some());
        let d = self.clone();
        let fallback = request.clone();
        let pending = queue.clone();
        if !skip
            && crate::workspace::jobs::task(async move {
                let prepared = if let Some(runtime) = crate::workspace::jobs::runtime() {
                    let read = request.clone();
                    runtime
                        .spawn_blocking(move || read.prepare())
                        .await
                        .unwrap_or_else(|_| request.unavailable())
                        .reserve()
                        .await
                } else {
                    request.unavailable()
                };
                d.finish_queue(pending, first, skip, ticket, prepared);
                Ok(())
            })
        {
            return;
        }
        // A skip checks only the frozen descriptor, including offline items.
        // A detached dispatcher cannot publish to an application in teardown.
        self.finish_queue(queue, first, skip, ticket, fallback.unavailable());
    }
    fn finish_queue(
        self: &Rc<Self>,
        queue: Rc<Queue>,
        first: bool,
        skip: bool,
        ticket: u64,
        prepared: native::Prepared,
    ) {
        let expected = prepared.entry;
        let s = &self.surface;
        let job = TransferJob {
            d: self,
            queue: queue.clone(),
            ticket,
            expected,
            first,
            problem: Cell::default(),
        };
        // The foreground may have closed the panel, changed workspaces or
        // dismissed a queue while decoding a large image. Never restore stale UI.
        if bind(self).is_some() && job.authorized() {
            queue
                .session
                .execute(prepared, skip, queue.target.local, &job);
        }
        if s.step(7, ticket, false, false) == Effect::Allow {
            s.sending.set(false);
        }
    }
    pub(in crate::input::bubbles) fn end_queue(&self) {
        let s = &self.surface;
        self.screens.end_progress(s.progress.take());
        if s.queue.take().is_some() {
            self.observe(false);
            self.update();
        }
    }
    pub(super) fn check_progress(&self) {
        if let Some(q) = self.surface.queue() {
            let current = q
                .target
                .sample(self, Op::Inspect)
                .is_some_and(|s| s.current);
            if current == q.blocked.get() {
                self.show_progress();
            }
        }
    }
    pub(super) fn show_progress(&self) {
        let s = &self.surface;
        let Some(q) = s.queue().filter(|q| q.session.current().is_some()) else {
            self.end_queue();
            return;
        };
        let Some(view) = q.target.sample(self, Op::Anchor) else {
            self.end_queue();
            return;
        };
        q.blocked.set(!view.current);
        self.screens.end_progress(s.progress.take());
        let token =
            self.screens
                .progress(view.anchor, q.blocked.get(), view.denied, q.failure.get());
        s.progress.set(token);
        if token == 0 {
            self.end_queue();
        }
    }
    pub(super) fn progress_command(self: &Rc<Self>, op: &str) {
        let Some(queue) = self.surface.queue() else {
            return;
        };
        match op {
            "skip" | "advance" => self.run_queue(queue, false, op == "skip"),
            "copy" => {
                if let Some(entry) = queue.session.current() {
                    self.copy_entry(entry);
                }
            }
            "close" => self.end_queue(),
            "access" => self.permission(Some(queue.target.clone())),
            _ => (),
        }
    }
}

impl TransferJob<'_> {
    fn owns(&self) -> bool {
        self.d
            .surface
            .queue()
            .is_some_and(|q| Rc::ptr_eq(&q, &self.queue))
    }
    fn authorized(&self) -> bool {
        let current =
            self.first || self.owns() && self.queue.session.current() == Some(self.expected);
        self.d.surface.step(5, self.ticket, current, false) == Effect::Allow
    }
}
impl native::Destination for TransferJob<'_> {
    fn name(&self) -> &str {
        &self.queue.target.name
    }
    fn bundle(&self) -> Option<&str> {
        self.queue.target.bundle.as_deref()
    }
    fn local(&self) -> bool {
        self.queue.target.editor.is_some()
    }
    fn insert(
        &self,
        text: Option<&Selection>,
        check: &dyn Fn() -> bool,
    ) -> crate::delivery::Outcome {
        self.queue
            .target
            .insert(self.d, text, &|| self.authorized() && check())
    }
    fn reject(&self, code: i32) {
        self.problem.set(match code {
            v if v == paste::Outcome::Changed as i32 => -615,
            v if v == paste::Outcome::CopyOnly as i32 => -616,
            _ => code,
        });
    }
}
impl Host for TransferJob<'_> {
    fn call(&self, op: Operation, cursor: Cursor) -> i32 {
        use Operation::*;
        let d = self.d;
        let s = &d.surface;
        let target = &self.queue.target;
        let code = self.problem.get();
        match op {
            Validate => {
                if let Err(e) = d.validate(target) {
                    self.problem.set(e);
                    return -1;
                }
            }
            Authorized => return self.authorized() as i32,
            Hide => {
                if !d.native.resume(target.handle) {
                    self.problem.set(LOST);
                    return -1;
                }
                d.screens.focus(s.panel.get(), false)
            }
            Owner => return self.owns() as i32,
            Pause => self.queue.failure.set(code),
            Commit => {
                if !cursor.paused {
                    self.queue.failure.set(0);
                }
                if self.first {
                    if target.editor.is_none() {
                        d.native.read(Op::After, target.handle);
                    }
                    s.queue.replace(Some(self.queue.clone()));
                    d.observe(false);
                }
            }
            Close => d.close(),
            Progress => d.show_progress(),
            Failure => {
                let current = target.sample(d, Op::Inspect).is_some_and(|v| v.current);
                return s.step(6, self.ticket, current, code == PERMISSION) as i32;
            }
            Alert => {
                if code == PERMISSION {
                    d.permission(Some(target.clone()));
                } else {
                    d.alert(code);
                }
            }
            Access => {
                s.denied.replace(Some(target.clone()));
                s.target.take();
                s.clear_error(0);
            }
            Detach => {
                s.target.take();
            }
            Report => {
                s.clear_error(code);
                if code == -602
                    && let Some((token, entry)) = browser::active()
                    && let Some(frame) = ClipboardFrame::get(token)
                    && andthen_retry_plain(
                        s.delivery(),
                        self.expected,
                        entry,
                        frame.image.is_none() && frame.files.is_empty() && !frame.grouped(),
                    )
                {
                    s.retry.set(Some((Uuid::new_v4(), self.expected)));
                }
            }
            Restore => {
                d.update();
                d.screens.focus(s.panel.get(), true);
            }
            _ => return -1,
        }
        1
    }
}
