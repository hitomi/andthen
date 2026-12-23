//! A linear ticket for each external effect. Only a confirmed failure can
//! create a new ticket. A failed receipt write never calls a device again.
use crate::workspace::tasks::runtime::{Mailbox, Notice};
pub(crate) mod clipboard;
mod folder;
mod mounts;
use crate::{
    content::{media, *},
    operations::{processors, *},
    workspace::tasks::{runtime, *},
};
pub use folder::ExportFolder;
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use uuid::Uuid;

use crate::workspace::jobs;
pub use andthen_storage::content::delivery::Outcome;
use andthen_storage::content::delivery::Pending as Stored;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub index: u32,
    pub operation: Delivery,
    pub attempt: u32,
    pub outcome: Outcome,
    /// A paste has already published the clipboard. Its outcome now refers
    /// to the insertion, even if reserving that step failed.
    pub clipboard_confirmed: bool,
    pub pending_record: bool,
}

/// One receipt per real effect. Repair replaces its status without
/// admitting another operation or retaining its input in the observer.
pub(crate) struct Progress {
    pub(crate) operation: Delivery,
    total: usize,
    settled: std::collections::BTreeMap<u32, Receipt>,
}
impl Progress {
    pub(crate) fn record(&mut self, receipt: Receipt) -> bool {
        self.settled.insert(receipt.index, receipt);
        self.settled.len() == self.total
    }
    pub(crate) fn receipts(&self) -> Vec<Receipt> {
        self.settled.values().copied().collect()
    }
    pub(crate) fn all_failed(&self) -> bool {
        self.settled
            .values()
            .all(|r| !r.clipboard_confirmed && r.outcome == Outcome::Failed)
    }
    pub(crate) fn discard(&mut self, index: u32) -> bool {
        self.settled
            .get_mut(&index)
            .is_some_and(|r| std::mem::take(&mut r.pending_record))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Key {
    pub(crate) intent: Uuid,
    pub(crate) index: u32,
}

#[derive(Clone)]
enum Source {
    Selected(Selection),
    Reference(Stored),
    Released,
}
impl Source {
    fn resolve(&self, reader: &Reader) -> Result<Selection, Error> {
        match self {
            Self::Selected(s) => Ok(s.clone()),
            Self::Released => Err(Error::Stale),
            Self::Reference(data) => {
                let mut positions = HashMap::<usize, Selected>::new();
                let items = data
                    .materials
                    .iter()
                    .map(|material| {
                        let chosen = match positions.entry(material.source_position) {
                            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                            std::collections::hash_map::Entry::Vacant(e) => e.insert(
                                reader
                                    .select_member(
                                        material.source,
                                        material.event,
                                        material.member,
                                        None,
                                    )?
                                    .single()
                                    .ok_or(Error::Stale)?
                                    .clone(),
                            ),
                        };
                        if chosen.reference() != material.source
                            || chosen.event() != material.event
                            || chosen.member() != material.member
                        {
                            return Err(Error::Stale);
                        }
                        let mut selected = chosen
                            .clone()
                            .represent(material.representation)?
                            .with_role(material.role);
                        if material.representation == Representation::OcrText
                            && selected.ocr_revision() != material.ocr_revision
                        {
                            return Err(Error::Stale);
                        }
                        if let Some(range) = material.range.clone() {
                            selected = selected.fragment(range)?;
                        }
                        Ok::<_, Error>(selected)
                    })
                    .collect::<Result<Vec<_>, Error>>()?;
                Ok(Selection::bound(
                    items,
                    data.materials.iter().map(|m| m.source_position).collect(),
                )?)
            }
        }
    }
    fn can_retry(&self) -> bool {
        match self {
            Self::Selected(s) => s.valid(),
            Self::Reference(data) => !data.requires_source,
            Self::Released => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Active,
    Retry,
    Unknown,
    Record(Outcome),
}
struct Item {
    id: ExecutionId,
    mount: Option<mounts::PinContext>,
    retryable: bool,
    dispatch: Option<Arc<AtomicBool>>,
    source: Source,
    op: Delivery,
    durable: bool,
    clipboard_confirmed: bool,
    // The last attempt admitted to the durable ledger, even when preparation
    // of a later retry failed before touching the device.
    attempt: u32,
    phase: Phase,
    token: Uuid,
}
#[derive(Default)]
pub(crate) struct Ledger {
    items: HashMap<Key, Item>,
}

#[derive(Clone, Copy)]
enum Resolution {
    Unprepared,
    Record(Outcome),
    Recorded(Outcome),
    Acknowledged,
    Revert(Phase),
}
pub(crate) struct Update {
    key: Key,
    token: Uuid,
    attempt: u32,
    resolution: Resolution,
    clipboard_confirmed: bool,
    journal: Option<bool>,
}

impl Ledger {
    /// A transient authorization may be valid for one handoff only. Neither
    /// failure nor a dropped preflight turns it into a fresh user gesture.
    #[cfg(test)]
    pub(crate) fn single_attempt(&mut self, id: ExecutionId) {
        for item in self
            .items
            .values_mut()
            .filter(|entry| entry.id == id && !entry.durable)
        {
            item.retryable = false;
        }
    }
    /// Cancellation and dispatch compete for the same single-use permission.
    /// A retry gets its own permission even if the original view has closed.
    pub(crate) fn revoke(&self, matches: impl Fn(ExecutionId, Delivery) -> bool) -> bool {
        let mut cancelled = false;
        for item in self.items.values() {
            if matches(item.id, item.op)
                && let Some(permit) = &item.dispatch
            {
                cancelled |= permit.swap(false, Ordering::AcqRel);
            }
        }
        cancelled
    }
    pub(crate) fn forget_deleted(&mut self) {
        self.items.retain(|_, item| {
            !matches!(item.phase,Phase::Retry|Phase::Record(Outcome::Failed))
                || !matches!(&item.source,Source::Selected(s) if s.items().iter().any(Selected::deleted))
        });
    }
    pub(crate) fn blocks_close(&self) -> bool {
        self.items.values().any(|item| match item.phase {
            Phase::Active | Phase::Record(_) => true,
            // A refused preparation or a private input has no durable
            // ticket. Closing would silently discard its retry material.
            Phase::Retry => !item.durable || item.attempt == 0,
            Phase::Unknown => false,
        })
    }
    pub(crate) fn apply(&mut self, update: Update) -> Option<(ExecutionId, Receipt)> {
        let Update {
            key,
            token,
            attempt,
            resolution,
            clipboard_confirmed,
            journal,
        } = update;
        let item = self.items.get_mut(&key)?;
        if item.token != token || item.phase != Phase::Active {
            return None;
        }
        item.dispatch = None;
        if (!item.retryable
            || matches!(&item.source,Source::Selected(source) if source.items().iter().any(Selected::deleted)))
            && matches!(
                resolution,
                Resolution::Unprepared
                    | Resolution::Record(Outcome::Failed)
                    | Resolution::Recorded(Outcome::Failed)
            )
        {
            let id = item.id;
            let op = item.op;
            self.items.remove(&key);
            return Some((
                id,
                Receipt {
                    index: key.index,
                    operation: op,
                    attempt,
                    outcome: Outcome::Failed,
                    clipboard_confirmed,
                    pending_record: false,
                },
            ));
        }
        if let Some(durable) = journal {
            item.durable = durable;
            item.clipboard_confirmed = clipboard_confirmed;
        }
        let id = item.id;
        let outcome = match resolution {
            Resolution::Revert(phase) => {
                item.phase = phase;
                return None;
            }
            Resolution::Acknowledged => {
                self.items.remove(&key);
                return None;
            }
            Resolution::Unprepared => {
                item.phase = Phase::Retry;
                Outcome::Failed
            }
            Resolution::Record(outcome) => {
                item.attempt = attempt;
                item.phase = Phase::Record(outcome);
                outcome
            }
            Resolution::Recorded(outcome) => {
                item.attempt = attempt;
                item.phase = match outcome {
                    Outcome::Failed => Phase::Retry,
                    Outcome::Unknown => Phase::Unknown,
                    Outcome::Sent | Outcome::Confirmed => Phase::Active,
                };
                outcome
            }
        };
        // There is no legal device retry for unknown or successful effects.
        // Retain only metadata while recording or awaiting acknowledgement.
        if outcome != Outcome::Failed || clipboard_confirmed {
            item.mount = None;
            item.source = Source::Released;
        }
        let receipt = Receipt {
            index: key.index,
            operation: item.op,
            attempt,
            outcome,
            clipboard_confirmed,
            pending_record: matches!(item.phase, Phase::Record(_)),
        };
        if matches!(
            resolution,
            Resolution::Recorded(Outcome::Sent | Outcome::Confirmed)
        ) {
            self.items.remove(&key);
        }
        Some((id, receipt))
    }
    fn install(&mut self, records: Vec<Stored>) {
        for record in records {
            let key = Key {
                intent: record.intent,
                index: record.item_index,
            };
            self.items.entry(key).or_insert_with(|| Item {
                mount: None,
                retryable: true,
                id: ExecutionId(Uuid::new_v4()),
                dispatch: None,
                op: record.op,
                durable: true,
                clipboard_confirmed: record.clipboard_confirmed,
                attempt: record.attempt,
                phase: if record.outcome == Outcome::Failed {
                    Phase::Retry
                } else {
                    Phase::Unknown
                },
                token: Uuid::new_v4(),
                source: if record.outcome == Outcome::Failed
                    && !record.clipboard_confirmed
                    && !record.requires_source
                {
                    Source::Reference(record)
                } else {
                    Source::Released
                },
            });
        }
    }
}

// A worker that is rejected, panics, or loses its observer still hands its
// last known fact back to the workspace.
struct Return {
    mailbox: Arc<Mailbox>,
    update: Option<Update>,
}
impl Return {
    fn set(&mut self, resolution: Resolution) {
        self.update.as_mut().expect("unsettled ticket").resolution = resolution;
    }
    fn record(
        &mut self,
        live: &andthen_storage::live::Live,
        outcome: Outcome,
    ) -> Result<(), Error> {
        let update = self.update.as_ref().ok_or(Error::Stale)?;
        let Key { intent, index } = update.key;
        if update.clipboard_confirmed && outcome == Outcome::Failed {
            live.finish_unsent_paste(intent, index, update.attempt)?;
        } else {
            live.finish_delivery(intent, index, update.attempt, outcome)?;
        }
        self.set(Resolution::Recorded(outcome));
        Ok(())
    }
}
impl Drop for Return {
    fn drop(&mut self) {
        if let Some(update) = self.update.take() {
            self.mailbox.post(Notice::Delivery(update));
        }
    }
}
struct Ticket {
    reader: Reader,
    requires_mount: bool,
    key: Key,
    attempt: u32,
    op: Delivery,
    caps: Capabilities,
    durable: bool,
    dispatch: Arc<AtomicBool>,
    back: Return,
}
impl Ticket {
    fn check(&self) -> Result<(), Error> {
        self.reader.check()?;
        if !self.dispatch.load(Ordering::Acquire) {
            return Err(Error::Stale);
        }
        Ok(())
    }
    fn fallback(&mut self, outcome: Outcome) {
        self.back.set(if self.durable {
            Resolution::Record(outcome)
        } else {
            Resolution::Recorded(outcome)
        });
    }
}

#[must_use]
pub struct Batch {
    id: ExecutionId,
    plans: Vec<RefCell<Option<(Ticket, Source)>>>,
}
impl Batch {
    pub(crate) fn no_trace(&self) {
        for plan in &self.plans {
            if let Some((ticket, _)) = plan.borrow_mut().as_mut() {
                ticket.durable = false
            }
        }
    }
    pub fn id(&self) -> ExecutionId {
        self.id
    }
    pub fn len(&self) -> usize {
        self.plans.len()
    }
    pub fn is_empty(&self) -> bool {
        self.plans.is_empty()
    }
    /// Each plan must be prepared off the UI thread. A retry batch contains
    /// exactly one plan and retains the original item's ordinal in its ticket.
    pub fn prepare(&self, index: usize) -> Result<Transfer, Error> {
        self.prepare_with(index, None)
    }
    fn prepare_with(&self, index: usize, pixels: Option<&[u8]>) -> Result<Transfer, Error> {
        let (mut ticket, source) = self
            .plans
            .get(index)
            .ok_or(Error::Invalid)?
            .take()
            .ok_or(Error::Duplicate)?;
        ticket.check()?;
        let material = source.resolve(&ticket.reader)?;
        // The journal verifies frozen revisions in its transaction. Only the
        // first OCR read also binds the text currently shown in the inspector.
        let check_ocr = ticket.attempt == 1
            && material
                .items()
                .iter()
                .any(|item| item.representation() == Representation::OcrText);
        if check_ocr || !ticket.durable || material.retention() == Retention::Session {
            let reader = &ticket.reader;
            if ticket.attempt == 1 {
                reader.content.check(&reader.live, &material)?;
            } else {
                reader.content.frozen(&reader.live, &material)?;
            }
        }
        if matches!(source, Source::Reference(_)) {
            verify(ticket.op, &material, &ticket.caps)?;
        }
        if let Some(pixels) = pixels {
            if ticket.op != Delivery::Copy {
                return Err(Error::Denied);
            }
            if !media::matches_render(material.single().ok_or(Error::Invalid)?, pixels)? {
                return Err(Error::Stale);
            }
        }
        for selected in material.items() {
            if let Some(files) = selected.files() {
                for mut file in files.iter().cloned() {
                    andthen_storage::content::recheck_file(&mut file);
                    if file.availability != Availability::Ready {
                        return Err(Error::Stale);
                    }
                }
            }
            if let Some(asset) = selected.asset()
                && pixels.is_none()
            {
                match selected.reference().version() {
                    Some(_)
                        if !ticket
                            .reader
                            .live
                            .repository(|r| r.original_available(&asset.digest))? =>
                    {
                        return Err(Error::Missing);
                    }
                    None if selected.session_image().is_none() => {
                        return Err(Error::Missing);
                    }
                    _ => {}
                }
            }
        }
        if ticket.durable {
            ticket.durable = ticket
                .reader
                .live
                .prepare_materials(
                    ticket.key.intent,
                    ticket.key.index,
                    ticket.attempt,
                    ticket.op,
                    &material,
                    ticket.requires_mount,
                )
                .map_err(|code| match code {
                    andthen_storage::VOLUME_STALE => Error::Stale,
                    _ => Error::Storage(code),
                })?;
        }
        ticket.back.update.as_mut().ok_or(Error::Stale)?.journal = Some(ticket.durable);
        ticket.fallback(Outcome::Failed);
        ticket.check()?;
        Ok(Transfer { ticket, material })
    }
}
#[must_use]
pub struct Transfer {
    ticket: Ticket,
    material: Selection,
}
impl Transfer {
    pub(crate) async fn mount(
        mut self,
        show: impl FnOnce(Box<dyn FnOnce(bool)>) -> bool,
    ) -> Result<Report, Error> {
        if self.ticket.op != Delivery::Pin || self.material.single().is_none() {
            return Err(Error::Invalid);
        }
        self.begin_effect()?;
        let (tx, rx) = async_channel::bounded(1);
        let opened = show(Box::new(move |painted| {
            let _ = tx.try_send(painted);
        }));
        let outcome = if opened {
            match rx.recv().await {
                Ok(true) => Outcome::Confirmed,
                Ok(false) => Outcome::Failed,
                Err(_) => Outcome::Unknown,
            }
        } else {
            Outcome::Failed
        };
        Ok(self.report(outcome))
    }
    pub(crate) fn recordable(&self) -> bool {
        self.ticket.durable
    }
    pub(crate) fn materials(&self) -> &Selection {
        &self.material
    }
    /// The destination owner verifies its live focus, instance or file
    /// identity inside the call, before performing the single external effect.
    pub fn dispatch<T>(
        self,
        deliver: impl FnOnce(Delivery, &Selected) -> (T, Outcome),
    ) -> Result<(T, Report), Error> {
        if self.material.single().is_none() {
            return Err(Error::Invalid);
        }
        self.dispatch_many(|op, items| deliver(op, &items[0]))
    }

    pub fn dispatch_many<T>(
        mut self,
        deliver: impl FnOnce(Delivery, &[Selected]) -> (T, Outcome),
    ) -> Result<(T, Report), Error> {
        if self.ticket.op == Delivery::Paste {
            return Err(Error::Denied);
        }
        self.begin_effect()?;
        let (value, outcome) = deliver(self.ticket.op, self.material.items());
        Ok((value, self.report(outcome)))
    }

    /// An owned text field accepts the text directly. Its acknowledgement
    /// is the only effect of this attempt. No clipboard permit is consumed.
    pub(crate) fn insert_local(
        mut self,
        insert: impl FnOnce() -> Outcome,
    ) -> Result<Report, Error> {
        if self.ticket.op != Delivery::Paste
            || self
                .material
                .single()
                .is_none_or(|item| item.representation() != Representation::PlainText)
        {
            return Err(Error::Denied);
        }
        self.begin_effect()?;
        Ok(self.report(insert()))
    }

    /// The second call cannot start until the first one is known to have
    /// published the board. Each closure performs its own live target check.
    pub(crate) fn paste(
        mut self,
        write: impl FnOnce() -> Outcome,
        insert: impl FnOnce() -> Outcome,
    ) -> Result<Report, Error> {
        if self.ticket.op != Delivery::Paste {
            return Err(Error::Denied);
        }
        self.begin_effect()?;
        let written = write();
        if written != Outcome::Confirmed {
            return Ok(self.report(written));
        }
        let ticket = &mut self.ticket;
        // Until the insertion is actually attempted its failure is known.
        // A lost reservation reply cannot invalidate the clipboard receipt.
        ticket
            .back
            .update
            .as_mut()
            .ok_or(Error::Stale)?
            .clipboard_confirmed = true;
        ticket.fallback(Outcome::Failed);
        if ticket.durable
            && ticket
                .reader
                .live
                .begin_insertion(ticket.key.intent, ticket.key.index, ticket.attempt)
                .is_err()
        {
            return Ok(self.report(Outcome::Failed));
        }
        let outcome = if ticket.reader.check().is_err() || !self.material.valid() {
            Outcome::Failed
        } else {
            ticket.fallback(Outcome::Unknown);
            insert()
        };
        Ok(self.report(outcome))
    }

    fn begin_effect(&mut self) -> Result<(), Error> {
        self.ticket.reader.check()?;
        if !self.material.valid() {
            return Err(Error::Stale);
        }
        if !self.ticket.dispatch.swap(false, Ordering::AcqRel) {
            return Err(Error::Stale);
        }
        self.ticket.fallback(Outcome::Unknown);
        Ok(())
    }

    fn report(mut self, outcome: Outcome) -> Report {
        self.ticket.fallback(outcome);
        Report {
            ticket: self.ticket,
            outcome,
        }
    }
    pub fn abandon(self) -> Report {
        self.ticket.dispatch.store(false, Ordering::Release);
        Report {
            ticket: self.ticket,
            outcome: Outcome::Failed,
        }
    }
}

#[must_use]
pub struct Report {
    ticket: Ticket,
    outcome: Outcome,
}
impl Report {
    pub fn settle_background(self) {
        if let Some(rt) = jobs::runtime() {
            rt.spawn_blocking(move || self.settle());
        }
    }
    pub fn settle(mut self) -> Result<(), Error> {
        let ticket = &mut self.ticket;
        if ticket.durable {
            return ticket.back.record(&ticket.reader.live, self.outcome);
        }
        ticket.back.set(Resolution::Recorded(self.outcome));
        Ok(())
    }
}

fn verify(op: Delivery, input: &Selection, caps: &Capabilities) -> Result<(), Error> {
    let status = Operation::delivery(op).preflight(input, caps, &HashMap::new());
    if status != Status::Ready {
        return Err(Error::Rejected(status));
    }
    Ok(())
}

impl Tasks {
    pub(crate) fn delivery(
        &self,
        id: ExecutionId,
        intent: Uuid,
        op: Delivery,
        input: &Selection,
        caps: &Capabilities,
        position: u32,
    ) -> Result<Batch, Error> {
        self.check_open()?;
        let reader = self.reader()?;
        let mut ledger = self.deliveries.borrow_mut();
        if input.items().len() > u32::MAX as usize
            || (position != 0 && (op != Delivery::Export || input.single().is_none()))
        {
            return Err(Error::Invalid);
        }
        // The binding already matched all positions against the operation.
        // A clipboard write is one effect, however many positions it carries.
        // Exports are independent effects and may settle in any order.
        let units = if matches!(op, Delivery::Copy | Delivery::Paste) {
            vec![input.clone()]
        } else {
            input
                .items()
                .iter()
                .cloned()
                .enumerate()
                .map(|(i, item)| Selection::bound(vec![item], vec![input.source_position(i)]))
                .collect::<Result<Vec<_>, _>>()?
        };
        let mut plans = Vec::with_capacity(units.len());
        let progress = Progress {
            operation: op,
            total: units.len(),
            settled: Default::default(),
        };
        for (index, selected) in units.into_iter().enumerate() {
            let durable = selected
                .items()
                .iter()
                .all(|s| s.retention() == Retention::Library || s.publication().is_some());
            let key = Key {
                intent,
                index: position + index as u32,
            };
            let mut item = Item {
                mount: None,
                retryable: true,
                id,
                dispatch: None,
                source: Source::Selected(selected),
                op,
                durable,
                clipboard_confirmed: false,
                attempt: 0,
                phase: Phase::Active,
                token: Uuid::new_v4(),
            };
            plans.push(self.ticket(reader.clone(), key, &mut item, *caps));
            ledger.items.insert(key, item);
        }
        drop(ledger);
        self.register(
            id,
            intent,
            runtime::Activity::Delivery(progress),
            Default::default(),
            Default::default(),
        );
        Ok(Batch { id, plans })
    }
    fn ticket(
        &self,
        reader: Reader,
        key: Key,
        item: &mut Item,
        caps: Capabilities,
    ) -> RefCell<Option<(Ticket, Source)>> {
        let dispatch = Arc::new(AtomicBool::new(true));
        item.dispatch = Some(dispatch.clone());
        let attempt = item.attempt + 1;
        let back = Return {
            mailbox: self.mailbox.clone(),
            update: Some(Update {
                key,
                token: item.token,
                attempt,
                resolution: Resolution::Unprepared,
                clipboard_confirmed: false,
                journal: None,
            }),
        };
        let ticket = Ticket {
            reader,
            requires_mount: item.mount.is_some(),
            key,
            attempt,
            op: item.op,
            caps,
            durable: item.durable,
            dispatch,
            back,
        };
        RefCell::new(Some((ticket, item.source.clone())))
    }
    pub fn retry_delivery(&self, pending: Pending, caps: &Capabilities) -> Result<Batch, Error> {
        self.check_open()?;
        let caps = &self.writes.snapshot().effective(caps);
        let (key, token) = pending.delivery(self)?;
        let reader = self.reader()?;
        let mut ledger = self.deliveries.borrow_mut();
        let item = ledger
            .items
            .get_mut(&key)
            .filter(|i| i.token == token && i.phase == Phase::Retry && i.source.can_retry())
            .ok_or(Error::Stale)?;
        if let Source::Selected(source) = &item.source {
            verify(item.op, source, caps)?;
        }
        item.attempt.checked_add(1).ok_or(Error::Invalid)?;
        item.phase = Phase::Active;
        item.token = Uuid::new_v4();
        let plan = self.ticket(reader, key, item, *caps);
        Ok(Batch {
            id: item.id,
            plans: vec![plan],
        })
    }

    /// Recording a known outcome and acknowledging an unresolved item are
    /// storage actions. Neither path has access to a device callback.
    pub(crate) fn repair(&self, pending: Pending, abandon: bool) -> Result<(), Error> {
        self.check_open()?;
        let (key, token) = pending.delivery(self)?;
        let live = self.live.get().cloned().ok_or(Error::Retired)?;
        let mut ledger = self.deliveries.borrow_mut();
        let item = ledger
            .items
            .get_mut(&key)
            .filter(|item| item.token == token)
            .ok_or(Error::Stale)?;
        let phase = item.phase;
        let outcome = match (abandon, phase) {
            (false, Phase::Record(outcome)) => Some(outcome),
            (true, Phase::Retry | Phase::Unknown | Phase::Record(_)) => None,
            _ => return Err(Error::Denied),
        };
        let attempt = item.attempt;
        // Explicit discard of an unwritten receipt leaves the durable
        // prepare unresolved. Reopen will report unknown and cannot retry.
        if attempt == 0 || !item.durable || abandon && matches!(phase, Phase::Record(_)) {
            let id = item.id;
            ledger.items.remove(&key);
            drop(ledger);
            self.discard_receipt(id, key.index);
            self.refresh();
            return Ok(());
        }
        let runtime = jobs::runtime().ok_or(Error::Invalid)?;
        item.phase = Phase::Active;
        item.token = Uuid::new_v4();
        let mut back = Return {
            mailbox: self.mailbox.clone(),
            update: Some(Update {
                key,
                token: item.token,
                attempt,
                resolution: Resolution::Revert(phase),
                clipboard_confirmed: item.clipboard_confirmed,
                journal: None,
            }),
        };
        drop(ledger);
        runtime.spawn_blocking(move || {
            if let Some(outcome) = outcome {
                // A failed repair returns the original pending phase.
                let _ = back.record(&live, outcome);
            } else if live
                .acknowledge_delivery(key.intent, key.index, attempt)
                .is_ok()
            {
                back.set(Resolution::Acknowledged);
            }
        });
        Ok(())
    }

    fn restore(&self, records: Vec<Stored>) {
        if !self.active.load(Ordering::Acquire) {
            return;
        }
        let mut accepted = self.accepted.lock().unwrap();
        let records = records
            .into_iter()
            .filter(|item| !accepted.contains(&item.intent))
            .collect::<Vec<_>>();
        accepted.extend(records.iter().map(|item| item.intent));
        drop(accepted);
        self.deliveries.borrow_mut().install(records);
    }
    pub(crate) fn restore_deliveries(self: &Rc<Self>, english: bool) {
        let Some(live) = self.live.get().cloned() else {
            return;
        };
        let weak = Rc::downgrade(self);
        let Some(runtime) = jobs::runtime() else {
            return;
        };
        jobs::task(async move {
            let error = || {
                if english {
                    "Could not load delivery receipts.".to_owned()
                } else {
                    "无法读取交付回执。".to_owned()
                }
            };
            let records = runtime
                .spawn_blocking(move || live.read(|db, _| db.pending_deliveries()))
                .await
                .map_err(|_| error())?
                .map_err(|_| error())?;
            if !records.is_empty()
                && let Some(tasks) = weak.upgrade()
            {
                tasks.restore(records);
                tasks.refresh();
            }
            Ok(())
        });
    }
}

mod pending;
