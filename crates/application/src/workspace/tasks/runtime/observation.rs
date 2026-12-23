use super::*;

#[derive(Clone)]
pub struct Snapshot {
    pub sequence: u64,
    pub state: State,
    /// A frozen result can be reselected independently of persistence.
    pub ready: Option<Results>,
    pub persistence: Persistence,
    pub deliveries: Vec<delivery::Receipt>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Persistence {
    None,
    Temporary,
    Saving,
    Pending,
    Stored,
}

impl Snapshot {
    fn persistence(state: &State, ready: &Option<Results>) -> Persistence {
        match state {
            State::Running if ready.is_some() => Persistence::Saving,
            State::PendingSave(_) => Persistence::Pending,
            State::CommittedUnavailable(_) => Persistence::Stored,
            State::Complete(results) if !results.is_empty() => {
                if results
                    .items()
                    .iter()
                    .all(|item| item.retention() == Retention::Library)
                {
                    Persistence::Stored
                } else {
                    Persistence::Temporary
                }
            }
            _ => Persistence::None,
        }
    }
}

/// Independent main-thread lease. A completed publication and a failed
/// delivery are observable together, even if the UI missed all progress.
pub struct Subscription {
    tasks: Rc<Tasks>,
    id: ExecutionId,
    token: Uuid,
    sequence: Cell<u64>,
    wake: async_channel::Receiver<()>,
}

impl Tasks {
    pub fn subscribe(self: &Rc<Self>, id: ExecutionId) -> Result<Subscription, Error> {
        self.check_open()?;
        self.drain();
        let token = Uuid::new_v4();
        let mut entries = self.executions.borrow_mut();
        let entry = entries.get_mut(&id).ok_or(Error::Missing)?;
        entry.held = false;
        entry.observers.insert(token, None);
        let (sender, wake) = async_channel::bounded(1);
        self.mailbox.watchers.lock().unwrap().insert(token, sender);
        Ok(Subscription {
            tasks: self.clone(),
            id,
            token,
            sequence: Cell::new(entry.sequence),
            wake,
        })
    }
    fn unsubscribe(&self, id: ExecutionId, token: Uuid) {
        self.mailbox.watchers.lock().unwrap().remove(&token);
        let mut entries = self.executions.borrow_mut();
        let Some(entry) = entries.get_mut(&id) else {
            return;
        };
        if entry.observers.remove(&token).is_none() {
            return;
        }
        if entry.observers.is_empty()
            && matches!(entry.state, State::Running)
            && matches!(entry.purpose(), UsePurpose::Script | UsePurpose::Ai)
            && entry.publication.current().is_none()
        {
            entry.publication.cancel_before_freeze(&entry.cancel);
        }
        if entry.disposable() {
            entries.remove(&id);
        }
    }
}
impl Subscription {
    /// For a synchronous presenter that reads snapshots on the same event loop.
    /// Use this or changed(), not both on the same subscription.
    pub fn wakeups(&self) -> async_channel::Receiver<()> {
        self.wake.clone()
    }
    pub fn id(&self) -> ExecutionId {
        self.id
    }
    pub fn snapshot(&self) -> Result<Snapshot, Error> {
        self.tasks.drain();
        let entries = self.tasks.executions.borrow();
        let entry = entries
            .get(&self.id)
            .filter(|entry| entry.observers.contains_key(&self.token))
            .ok_or(Error::Stale)?;
        self.sequence.set(entry.sequence);
        let ready = match &entry.state {
            State::Complete(outputs) => Some(outputs.clone()),
            State::CommittedUnavailable(receipt) => receipt.ready.clone(),
            _ => entry.publication.current().map(|p| p.ready.clone()),
        };
        Ok(Snapshot {
            sequence: entry.sequence,
            state: entry.state.clone(),
            persistence: Snapshot::persistence(&entry.state, &ready),
            ready,
            deliveries: entry.activity.receipts(),
        })
    }
    /// A confirmed write can only be read again. Keep the frozen positions
    /// usable while I/O runs. A stale completion cannot replace a newer view.
    pub fn reread(&self) -> Result<(), Error> {
        let read = self.read_again()?;
        jobs::task(async move {
            read.await;
            Ok(())
        })
        .then_some(())
        .ok_or(Error::Retired)
    }

    pub(crate) fn read_again(&self) -> Result<impl Future<Output = ()> + use<>, Error> {
        let snapshot = self.snapshot()?;
        let State::CommittedUnavailable(receipt) = snapshot.state else {
            return Err(Error::Stale);
        };
        if !receipt.can_reread() {
            return Err(Error::Deleted);
        }
        let runtime = jobs::runtime().ok_or(Error::Retired)?;
        let reader = self.tasks.reader()?;
        let owner = self.tasks.clone();
        let id = self.id;
        Ok(async move {
            let read = runtime
                .spawn_blocking(move || reader.reread_results(&receipt))
                .await;
            if owner.check_open().is_ok()
                && let Some(entry) = owner.executions.borrow_mut().get_mut(&id)
                && entry.sequence == snapshot.sequence
            {
                match read {
                    Ok(Ok(results)) => entry.state = State::Complete(results),
                    Ok(Err(Error::Deleted)) => {
                        if let State::CommittedUnavailable(fact) = &mut entry.state {
                            fact.removed = true;
                        }
                    }
                    _ => {}
                }
                entry.sequence += 1;
                owner.mailbox.notify();
            }
        })
    }
    pub async fn changed(&self) -> Result<Snapshot, Error> {
        loop {
            let previous = self.sequence.get();
            let snapshot = self.snapshot()?;
            if previous != snapshot.sequence {
                return Ok(snapshot);
            }
            self.wake.recv().await.map_err(|_| Error::Retired)?;
        }
    }
    /// Pin shortcuts have a single destination. Enqueueing or receiving an
    /// unknown receipt cannot retire the source.
    pub async fn mounted(&self) -> Result<(), Error> {
        let mut frame = self.snapshot()?;
        while matches!(frame.state, State::Running) {
            frame = self.changed().await?;
        }
        match frame.state {
            State::Delivered
                if matches!(
                    frame.deliveries.as_slice(),
                    [crate::delivery::Receipt {
                        operation: andthen_core::operation::Delivery::Pin,
                        outcome: crate::delivery::Outcome::Confirmed,
                        ..
                    }]
                ) =>
            {
                Ok(())
            }
            State::Failed(e) => Err(e),
            State::Cancelled => Err(Error::Stale),
            _ => Err(Error::Invalid),
        }
    }
    pub async fn results(&self) -> Result<Results, Error> {
        let mut snapshot = self.snapshot()?;
        loop {
            match snapshot.state {
                State::Running => snapshot = self.changed().await?,
                State::Complete(results) => return Ok(results),
                State::CommittedUnavailable(receipt) => {
                    return Err(Error::CommittedUnavailable(receipt));
                }
                State::Failed(e) | State::PendingSave(e) => {
                    return Err(e);
                }
                State::Delivered | State::HandedOff => return Err(Error::Invalid),
                State::Cancelled => return Err(Error::Stale),
            }
        }
    }
    pub fn handoff(&self, target: u64) -> Result<Handoff, Error> {
        self.tasks.check_open()?;
        if target == 0 {
            return Err(Error::Invalid);
        }
        let mut entries = self.tasks.executions.borrow_mut();
        let slot = entries
            .get_mut(&self.id)
            .and_then(|e| e.observers.get_mut(&self.token))
            .ok_or(Error::Stale)?;
        if slot.is_some() {
            return Err(Error::Duplicate);
        }
        let ticket = Uuid::new_v4();
        *slot = Some((ticket, target));
        Ok(Handoff {
            tasks: self.tasks.clone(),
            id: self.id,
            source: self.token,
            ticket,
            target,
        })
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        self.tasks.unsubscribe(self.id, self.token);
    }
}

/// Hold until the recipient has mounted. A rejected or dropped handoff
/// never unsubscribes the source, and a closed source revokes its ticket.
#[must_use]
pub struct Handoff {
    tasks: Rc<Tasks>,
    id: ExecutionId,
    source: Uuid,
    ticket: Uuid,
    target: u64,
}
impl Handoff {
    pub fn accept(self, target: u64) -> Result<Subscription, Error> {
        let valid = self
            .tasks
            .executions
            .borrow()
            .get(&self.id)
            .and_then(|e| e.observers.get(&self.source))
            .is_some_and(|slot| *slot == Some((self.ticket, target)));
        if !valid {
            return Err(Error::Stale);
        }
        let next = self.tasks.subscribe(self.id)?;
        self.tasks.unsubscribe(self.id, self.source);
        Ok(next)
    }
}
impl Drop for Handoff {
    fn drop(&mut self) {
        if let Some(slot) = self
            .tasks
            .executions
            .borrow_mut()
            .get_mut(&self.id)
            .and_then(|e| e.observers.get_mut(&self.source))
            && *slot == Some((self.ticket, self.target))
        {
            *slot = None;
        }
    }
}
