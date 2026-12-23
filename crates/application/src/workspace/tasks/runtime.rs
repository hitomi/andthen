//! The workspace owns every accepted attempt. Background work can only post
//! a receipt. All changes to the execution table occur on its owning thread.
use super::*;
use crate::workspace::{DesktopWorkspace, jobs};
use std::{cell::Cell, rc::Rc, sync::Mutex};

mod deletion;
mod observation;

mod pending;
pub use observation::{Handoff, Persistence, Snapshot, Subscription};
pub(crate) use pending::Actions;
pub use pending::Pending;

pub(crate) enum Activity {
    Operation {
        choice: Box<Choice>,
        values: HashMap<String, String>,
    },
    Delivery(delivery::Progress),
}

impl Activity {
    fn receipts(&self) -> Vec<delivery::Receipt> {
        match self {
            Self::Operation { .. } => Vec::new(),
            Self::Delivery(progress) => progress.receipts(),
        }
    }
}

pub(crate) struct Entry {
    pub(crate) activity: Activity,
    publication: publish::Slot,
    pub(crate) previous: Option<ExecutionId>,
    pub(crate) state: State,
    pub(crate) intent: Uuid,
    attempt: u64,
    pub(crate) cancel: Arc<Cancellation>,
    sequence: u64,
    // Direct API users own the initial handle until release or subscribe.
    held: bool,
    observers: HashMap<Uuid, Option<(Uuid, u64)>>,
    pub(crate) device_cancel: Option<crate::images::vision::Cancel>,
}

impl Entry {
    pub(crate) fn purpose(&self) -> UsePurpose {
        match &self.activity {
            Activity::Operation { choice, .. } => choice.definition.operation.purpose(),
            Activity::Delivery(progress) => UsePurpose::Deliver(progress.operation),
        }
    }
    fn disposable(&self) -> bool {
        !self.held
            && self.observers.is_empty()
            && !matches!(self.state, State::Running | State::PendingSave(_))
    }
}

pub(crate) enum Notice {
    Returned {
        id: ExecutionId,
        attempt: u64,
        receipt: Option<State>,
    },
    Frozen(ExecutionId, u64),
    Delivery(delivery::Update),
}

// Wakeups may be coalesced. The queue of unsettled receipts cannot be.
pub(crate) struct Mailbox {
    sender: async_channel::Sender<Notice>,
    watchers: Mutex<HashMap<Uuid, async_channel::Sender<()>>>,
}
impl Mailbox {
    pub(crate) fn post(&self, event: Notice) {
        if self.sender.try_send(event).is_ok() {
            self.notify();
        }
    }
    fn notify(&self) {
        for sender in self.watchers.lock().unwrap().values() {
            let _ = sender.try_send(());
        }
    }
}

pub(crate) struct Guard {
    mailbox: Option<Arc<Mailbox>>,
    id: ExecutionId,
    attempt: u64,
    receipt: Option<State>,
}
impl Guard {
    pub(crate) fn frozen(&self) {
        if let Some(mailbox) = self.mailbox.as_ref() {
            mailbox.post(Notice::Frozen(self.id, self.attempt));
        }
    }
    pub(crate) fn preserve(&mut self, state: &State) {
        self.receipt = Some(state.clone());
    }
    pub(crate) fn disarm(&mut self) {
        self.mailbox = None;
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(mailbox) = self.mailbox.take() {
            mailbox.post(Notice::Returned {
                id: self.id,
                attempt: self.attempt,
                receipt: self.receipt.take(),
            });
        }
    }
}

impl Tasks {
    pub(crate) fn with_directory(builtins: Vec<Definition>) -> Self {
        let (sender, incoming) = async_channel::unbounded();
        Self {
            captures: Default::default(),
            scope: Uuid::new_v4(),
            history: Default::default(),
            live: OnceCell::new(),
            active: Arc::new(AtomicBool::new(true)),
            writes: WriteAccess::default(),
            closing: Arc::default(),
            accepting: Arc::default(),
            content: Default::default(),
            deleting: Default::default(),
            uncertain: Default::default(),
            devices: Cell::default(),
            editor: Cell::default(),
            player: Cell::default(),
            worker: RefCell::default(),
            directory: RefCell::new(builtins.into_iter().map(Arc::new).collect()),
            executions: RefCell::default(),
            accepted: Arc::default(),
            deliveries: RefCell::default(),
            mailbox: Arc::new(Mailbox {
                sender,
                watchers: Mutex::default(),
            }),
            incoming,
        }
    }

    pub fn new(live: Arc<Live>) -> Self {
        let result = Self::default();
        result.attach(live);
        result
    }

    pub(crate) fn guard(&self, id: ExecutionId, attempt: u64) -> Guard {
        Guard {
            mailbox: Some(self.mailbox.clone()),
            id,
            attempt,
            receipt: None,
        }
    }

    pub(crate) fn register(
        &self,
        id: ExecutionId,
        intent: Uuid,
        activity: Activity,
        cancel: Arc<Cancellation>,
        publication: publish::Slot,
    ) {
        self.drain();
        self.executions.borrow_mut().insert(
            id,
            Entry {
                intent,
                publication,
                activity,
                previous: None,
                attempt: 1,
                cancel,
                state: State::Running,
                sequence: 1,
                held: true,
                observers: HashMap::new(),
                device_cancel: None,
            },
        );
    }
    pub(crate) fn check_open(&self) -> Result<(), Error> {
        if !self.active.load(Ordering::Acquire) || self.closing.load(Ordering::Acquire) {
            return Err(Error::Retired);
        }
        Ok(())
    }
    pub(crate) fn original_input(&self, id: ExecutionId) -> Result<Selection, Error> {
        let entries = self.executions.borrow();
        let Activity::Operation { choice, .. } = &entries.get(&id).ok_or(Error::Stale)?.activity
        else {
            return Err(Error::Invalid);
        };
        Ok(choice.selection.clone())
    }
    pub fn previous(&self, id: ExecutionId) -> Option<ExecutionId> {
        self.executions
            .borrow()
            .get(&id)
            .and_then(|entry| entry.previous)
    }
    pub fn observe(&self, id: ExecutionId) -> Option<State> {
        self.drain();
        self.executions.borrow().get(&id).map(|e| e.state.clone())
    }
    fn reduce(
        &self,
        id: ExecutionId,
        attempt: u64,
        receipt: Option<State>,
    ) -> Result<State, Error> {
        let mut table = self.executions.borrow_mut();
        let entry = table.get_mut(&id).ok_or(Error::Stale)?;
        if entry.attempt != attempt || !matches!(entry.state, State::Running) {
            return Err(Error::Stale);
        }
        // A retry only borrows the original frozen publication. Losing the
        // task before dispatch must not consume it or rerun the processor.
        let state = match receipt {
            Some(state) => state,
            None if entry.publication.current().is_some() => State::PendingSave(Error::Invalid),
            None => {
                entry.held = false;
                State::Failed(Error::Invalid)
            }
        };
        let state = if entry.cancel.cancelled() && matches!(state, State::Failed(_)) {
            State::Cancelled
        } else {
            state
        };
        if !matches!(state, State::PendingSave(_)) {
            entry.publication.release();
        }
        entry.state = state.clone();
        entry.sequence += 1;
        if entry.disposable() {
            table.remove(&id);
        }
        drop(table);
        self.mailbox.notify();
        Ok(state)
    }
    pub(crate) fn apply(&self, notice: Notice) {
        match notice {
            Notice::Returned {
                id,
                attempt,
                receipt,
            } => {
                let _ = self.reduce(id, attempt, receipt);
            }
            Notice::Frozen(id, attempt) => {
                if let Some(entry) = self.executions.borrow_mut().get_mut(&id)
                    && entry.attempt == attempt
                    && matches!(entry.state, State::Running)
                {
                    entry.sequence += 1;
                }
                self.mailbox.notify();
            }
            Notice::Delivery(update) => {
                let updated = self.deliveries.borrow_mut().apply(update);
                if let Some((id, receipt)) = updated {
                    let mut table = self.executions.borrow_mut();
                    if let Some(entry) = table.get_mut(&id)
                        && let Activity::Delivery(progress) = &mut entry.activity
                    {
                        entry.sequence += 1;
                        if progress.record(receipt) && matches!(entry.state, State::Running) {
                            entry.state = if entry.cancel.cancelled() && progress.all_failed() {
                                State::Cancelled
                            } else {
                                State::Delivered
                            };
                        }
                        if entry.disposable() {
                            table.remove(&id);
                        }
                    }
                }
                self.mailbox.notify();
            }
        }
    }
    pub(crate) fn discard_receipt(&self, id: ExecutionId, index: u32) {
        let mut table = self.executions.borrow_mut();
        if let Some(entry) = table.get_mut(&id)
            && let Activity::Delivery(progress) = &mut entry.activity
            && progress.discard(index)
        {
            entry.sequence += 1;
            drop(table);
            self.mailbox.notify();
        }
    }
    pub(crate) fn drain(&self) {
        while let Ok(notice) = self.incoming.try_recv() {
            self.apply(notice)
        }
    }
    pub(crate) fn finish(&self, mut completion: Completion) -> Result<State, Error> {
        if !self.active.load(Ordering::Acquire) || self.scope != completion.scope {
            return Err(Error::Retired);
        }
        completion.guard.disarm();
        self.reduce(completion.id, completion.attempt, Some(completion.state))
    }
    pub(crate) fn retry_save(&self, id: ExecutionId) -> Result<Run, Error> {
        self.check_open()?;
        let writes = self.writes.snapshot();
        if !writes.valid() {
            return Err(Error::Denied);
        }
        self.drain();
        let live = self.live.get().cloned().ok_or(Error::Retired)?;
        let mut table = self.executions.borrow_mut();
        let entry = table.get_mut(&id).ok_or(Error::Missing)?;
        if !matches!(entry.state, State::PendingSave(_)) {
            return Err(Error::Stale);
        }
        let pending = entry.publication.current().ok_or(Error::Stale)?;
        entry.attempt = entry.attempt.checked_add(1).ok_or(Error::Invalid)?;
        entry.state = State::Running;
        entry.sequence += 1;
        entry.cancel = Arc::new(Cancellation::default());
        let run = Run {
            scope: self.scope,
            intent: entry.intent,
            id,
            attempt: entry.attempt,
            live,
            writes,
            cancel: entry.cancel.clone(),
            work: execution::Work::Save(pending),
            verified: Default::default(),
            frame_seconds: None,
            publication: entry.publication.clone(),
            content: self.content.clone(),
            guard: self.guard(id, entry.attempt),
        };
        drop(table);
        self.mailbox.notify();
        Ok(run)
    }
    pub fn cancel(&self, id: ExecutionId) -> bool {
        self.drain();
        // Delivery can outlive its view or a completed content publication.
        // Revoking unsent tickets must never roll back the published result.
        let revoked = self
            .deliveries
            .borrow()
            .revoke(|execution, _| execution == id);
        let mut table = self.executions.borrow_mut();
        let Some(entry) = table.get_mut(&id) else {
            return revoked;
        };
        match (&entry.state, &entry.activity) {
            (State::Running, Activity::Delivery(_)) if !revoked => return false,
            (State::Running, _) => {}
            _ => return revoked,
        }
        entry.publication.cancel_before_freeze(&entry.cancel);
        let device = entry.device_cancel.take();
        entry.sequence += 1;
        drop(table);
        if let Some(cancel) = device {
            cancel();
        }
        self.mailbox.notify();
        true
    }

    /// Release only the direct caller's initial claim. Every subscribed
    /// view has its own lease and cannot be detached by another caller.
    pub fn release(&self, id: ExecutionId) -> bool {
        self.drain();
        let mut table = self.executions.borrow_mut();
        let Some(entry) = table.get_mut(&id) else {
            return false;
        };
        entry.held = false;
        if entry.disposable() {
            table.remove(&id);
            true
        } else {
            false
        }
    }
    pub fn pending_saves(&self) -> Vec<ExecutionId> {
        self.drain();
        self.executions
            .borrow()
            .iter()
            .filter_map(|(id, entry)| matches!(entry.state, State::PendingSave(_)).then_some(*id))
            .collect()
    }
    pub(crate) fn blocks_close(&self) -> bool {
        self.drain();
        if self.content.unresolved_records() || !self.uncertain.borrow().is_empty() {
            let _ = self.reconcile();
        }
        self.content.unresolved_records()
            || !self.uncertain.borrow().is_empty()
            || self.content.imports.busy()
            || self.accepting.load(Ordering::SeqCst) != 0
            || self
                .executions
                .borrow()
                .values()
                .any(|e| matches!(e.state, State::Running | State::PendingSave(_)))
            || self.deliveries.borrow().blocks_close()
            || self.history.busy()
            || self.captures.blocks_close()
            || crate::pins::registry::managed::unresolved_copies(self)
    }
    pub(crate) fn retire(&self) {
        self.active.store(false, Ordering::Release);
        self.writes.0.fetch_or(1, Ordering::AcqRel);
        self.deliveries.borrow().revoke(|_, _| true);
        self.incoming.close();
        self.drain();
        for (_, entry) in self.executions.take() {
            entry.cancel.cancel();
            if let Some(cancel) = entry.device_cancel {
                cancel();
            }
        }
        self.mailbox.watchers.lock().unwrap().clear();
        self.deliveries.take();
        self.directory.take();
    }

    /// Prevent a nested native callback from accepting work after a successful
    /// exit/switch vote. A failed vote restores admission to the same owner.
    pub(crate) fn close_vote(&self) -> Option<CloseVote<'_>> {
        if !self.active.load(Ordering::Acquire) || self.closing.swap(true, Ordering::SeqCst) {
            return None;
        }
        Some(CloseVote {
            tasks: self,
            approved: false,
        })
    }

    pub(crate) fn refresh(&self) {
        if let Some(app) = DesktopWorkspace::application()
            && std::ptr::eq(self, Rc::as_ptr(&app.tasks))
        {
            app.library.notify_commit()
        }
    }

    /// Consumer for dropped asynchronous receipts, independent of any view.
    /// Tests and synchronous hosts can also pull via observe()/pending().
    pub(crate) fn listen(self: &Rc<Self>, english: bool) {
        let tasks = Rc::downgrade(self);
        let incoming = self.incoming.clone();
        jobs::task(async move {
            while let Ok(notice) = incoming.recv().await {
                let Some(owner) = tasks.upgrade() else {
                    break;
                };
                owner.apply(notice);
                owner.refresh();
            }
            Ok(())
        });
        self.restore_deliveries(english);
    }
}

pub(crate) struct CloseVote<'a> {
    tasks: &'a Tasks,
    approved: bool,
}
impl CloseVote<'_> {
    pub(crate) fn approved(mut self) {
        // Keep the gate closed through the published switch or final shutdown.
        self.approved = true;
    }
}
impl Drop for CloseVote<'_> {
    fn drop(&mut self) {
        if !self.approved {
            self.tasks.closing.store(false, Ordering::Release);
        }
    }
}
impl Drop for Tasks {
    fn drop(&mut self) {
        self.retire()
    }
}

#[cfg(test)]
mod tests;
