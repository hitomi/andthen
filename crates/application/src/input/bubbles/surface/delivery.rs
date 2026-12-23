use super::*;
use andthen_core::input::clipboard::{
    control::Delivery,
    transfer::{Effect, andthen_retry_plain, failure},
};
use paste::{Session, native, native::Destination as _};

pub(super) struct Queue {
    session: Rc<Session>,
    target: Rc<Target>,
    blocked: Cell<bool>,
    failure: Cell<i32>,
}
struct Paste {
    d: Rc<Driver>,
    target: Rc<Target>,
    queue: Option<Rc<Queue>>,
    ticket: u64,
    expected: Entry,
    first: bool,
}

impl Surface {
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
        if batch != state.queued || s.transfer.busy() {
            return;
        }
        let expected = match retry {
            Some(e) => Entry { plain: true, ..e },
            None => browser::active().map(|(_, e)| e).unwrap_or_default(),
        };
        let Some((entry, session)) = browser::freeze(state, expected, retry.is_some()) else {
            return;
        };
        s.clear_error(0);
        let queue = session.map(|session| {
            Rc::new(Queue {
                session,
                target: target.clone(),
                blocked: Cell::new(false),
                failure: Cell::new(0),
            })
        });
        self.paste_entry(target, entry, queue, true, false);
    }

    fn paste_entry(
        self: &Rc<Self>,
        target: Rc<Target>,
        expected: Entry,
        queue: Option<Rc<Queue>>,
        first: bool,
        skip: bool,
    ) {
        let s = &self.surface;
        if s.reviewing() || first == s.queued() {
            return;
        }
        let Some(ticket) = s.transfer.begin(s.mode.get(), !first) else {
            return;
        };
        let job = Rc::new(Paste {
            d: self.clone(),
            target,
            expected,
            queue,
            first,
            ticket,
        });
        if skip {
            job.finish(None);
            return;
        }
        let request = native::Request::selected(expected, job.local());
        let pending = job.clone();
        if !crate::workspace::jobs::task(async move {
            let packet = request.prepare(crate::operations::Builtin::Paste).await;
            pending.finish(Some(packet));
            Ok(())
        }) {
            job.finish(Some(Err(-605)));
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
            "skip" | "advance" => {
                if let Some(entry) = queue.session.current() {
                    self.paste_entry(
                        queue.target.clone(),
                        entry,
                        Some(queue),
                        false,
                        op == "skip",
                    );
                }
            }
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

impl Paste {
    fn deliver(&self, packet: native::Packet) -> Result<(), i32> {
        // Restore the external field once. Writing and posting a key have
        // separate focus checks and separate receipts.
        self.validate()?;
        if self.first && !self.local() {
            if !self.active() || !self.d.native.resume(self.target.handle) {
                return Err(LOST);
            }
            self.d.screens.focus(self.d.surface.panel.get(), false);
        }
        packet.send(Some(self))
    }

    /// A missing packet denotes an explicit skip. A failed preparation always
    /// carries an error and cannot advance the cursor.
    fn finish(&self, packet: Option<Result<native::Packet, i32>>) {
        let s = &self.d.surface;
        if self.active() {
            let result = if let Some(queue) = &self.queue {
                queue.session.submit(
                    self.expected,
                    packet.is_none(),
                    || self.active(),
                    || {
                        if let Some(packet) = packet {
                            return self.deliver(packet?).map(|_| true);
                        }
                        let session = DesktopWorkspace::worker_token().ok_or(LOST)?;
                        match crate::input::archive::load::caption(session, self.expected) {
                            Ok(_) => Ok(false),
                            Err(-14) => Ok(true),
                            Err(code) => Err(code),
                        }
                    },
                )
            } else {
                packet.map(|packet| packet.and_then(|packet| self.deliver(packet)).map(|_| true))
            };
            if let Some(result) = result {
                self.complete(result);
            }
        }
        s.transfer.finish(self.ticket);
    }

    fn complete(&self, result: Result<bool, i32>) {
        let d = &self.d;
        let s = &d.surface;
        if !self.first {
            if let Some(queue) = &self.queue {
                queue.failure.set(result.err().unwrap_or_default());
                d.show_progress();
            }
            return;
        }
        if !self.active() {
            return;
        }
        if let Err(code) = result {
            self.failure(code);
            return;
        }
        if let Some(queue) = &self.queue
            && queue.session.current().is_some()
        {
            if !self.local() {
                d.native.read(Op::After, self.target.handle);
            }
            if !self.active() {
                return;
            }
            s.queue.replace(Some(queue.clone()));
            d.observe(false);
        }
        d.close();
        if self.queue.is_some() {
            d.show_progress();
        }
    }

    fn failure(&self, code: i32) {
        let d = &self.d;
        let s = &d.surface;
        let current = self
            .target
            .sample(d, Op::Inspect)
            .is_some_and(|v| v.current);
        if !self.active() {
            return;
        }
        match failure(s.mode.get(), current, code == PERMISSION) {
            Effect::Close => {
                if code == PERMISSION {
                    d.permission(Some(self.target.clone()));
                } else {
                    d.close();
                    d.alert(code);
                }
                return;
            }
            Effect::Access => {
                s.denied.replace(Some(self.target.clone()));
                s.target.take();
                s.clear_error(0);
            }
            effect @ (Effect::Detach | Effect::Report) => {
                if effect == Effect::Detach {
                    s.target.take();
                }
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
        }
        d.update();
        d.screens.focus(s.panel.get(), true);
    }
}

impl native::Destination for Paste {
    fn validate(&self) -> Result<(), i32> {
        self.d.validate(&self.target)
    }
    fn active(&self) -> bool {
        let s = &self.d.surface;
        let current = self.first
            || self.queue.as_ref().is_some_and(|queue| {
                s.queue().is_some_and(|q| Rc::ptr_eq(&q, queue))
                    && queue.session.current() == Some(self.expected)
            });
        current
            && !s.reviewing()
            && bind(&self.d).is_some()
            && s.transfer.current(self.ticket, s.mode.get(), s.queued())
    }
    fn name(&self) -> &str {
        &self.target.name
    }
    fn bundle(&self) -> Option<&str> {
        self.target.bundle.as_deref()
    }
    fn local(&self) -> bool {
        self.target.editor.is_some()
    }
    fn insert(
        &self,
        text: Option<&Selection>,
        check: &dyn Fn() -> bool,
    ) -> crate::delivery::Outcome {
        self.target.insert(&self.d, text, check)
    }
}
