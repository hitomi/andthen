//! A single run consumes one HTTP fragment at a time. The main-thread owner
//! serializes terminal events with checkpoint invalidation and notifications.
use super::super::{
    StreamEvent,
    run::{Event, Kind, Op, Port, Receipt},
    runner::State,
    transport::Call,
};
use super::*;
use crate::workspace::{DesktopWorkspace, jobs::runtime};
use media::Prepared;
use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::Rc,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

pub enum Advance<'a> {
    Wake,
    Cancel,
    Remove,
    Captured,
    Abort(&'a str),
}

enum Packet {
    Ready(Result<Box<Prepared>, String>),
    Secret(Result<String, String>),
    Reply(u16, String),
    Tick(u64),
    Written(u64, bool),
}
struct Mailbox {
    system: Arc<dyn System>,
    queue: Mutex<VecDeque<Packet>>,
    stopped: AtomicBool,
    writer: AtomicU64,
}
impl Mailbox {
    fn push(&self, packet: Packet) {
        self.queue.lock().unwrap().push_back(packet);
        self.system.wake();
    }
    fn write(&self) -> u64 {
        self.writer.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
    }
}

#[cfg(test)]
thread_local! {
    // Simulate losing the storage response immediately after durable registration.
    pub(in crate::ai) static AFTER_REGISTRATION: std::cell::Cell<Option<fn(&Live)>>=const{std::cell::Cell::new(None)};
}

pub(crate) struct Driver {
    access: Access,
    input: andthen_core::intelligence::request::Input,
    store: Arc<Live>,
    admission: RefCell<Option<Admission>>,
    prepared: RefCell<Option<Box<Prepared>>>,
    connection: RefCell<Option<Call>>,
    runtime: &'static tokio::runtime::Runtime,
    inbox: Arc<Mailbox>,
    timer: std::cell::Cell<u64>,
    final_key: std::cell::Cell<Option<Uuid>>,
    issue: RefCell<String>,
    en: bool,
    direct: bool,
}
impl Drop for Driver {
    fn drop(&mut self) {
        self.inbox.stopped.store(true, Ordering::Release);
        self.inbox.write();
    }
}
impl Session {
    pub(in crate::ai) fn submit(
        &self,
        plan: Admission,
        system: Arc<dyn System>,
        now: f64,
        state: &mut State,
    ) -> bool {
        let Some(runtime) = runtime() else {
            return false;
        };
        if self.admission_owner(&plan.store).is_none()
            || self.instance != plan.access.session
            || !plan.access.valid()
            || self.running.borrow().is_some()
            || self.delivery.borrow().is_some()
            || plan.journal.id != key(self.id)
        {
            return false;
        }
        let baseline = self.journal.borrow();
        if baseline.as_ref().map_or(0, |j| j.turns.len()) != plan.journal.turns.len()
            || baseline
                .as_ref()
                .zip(plan.journal.turns.last())
                .is_some_and(|(j, row)| j.turns.last().is_none_or(|last| !Arc::ptr_eq(last, row)))
        {
            return false;
        }
        drop(baseline);
        let event = Event {
            input: plan.input,
            kind: Kind::Begin,
            now,
            capture: plan.capture,
            english: plan.journal.english,
        };
        let job = Rc::new(Driver {
            access: plan.access.clone(),
            input: plan.input,
            store: plan.store.clone(),
            en: plan.journal.english,
            direct: plan.turn.target["directAnswer"] == true,
            admission: RefCell::new(Some(plan)),
            prepared: RefCell::default(),
            connection: RefCell::default(),
            runtime,
            timer: std::cell::Cell::new(0),
            final_key: std::cell::Cell::new(None),
            issue: RefCell::default(),
            inbox: Arc::new(Mailbox {
                system,
                queue: Mutex::default(),
                stopped: AtomicBool::new(false),
                writer: AtomicU64::new(0),
            }),
        });
        if let Some(e) = self.editor.borrow_mut().as_mut() {
            e.awaiting = false
        }
        *self.delivery.borrow_mut() = Some(job.clone());
        job.process(self, event, "", state);
        true
    }

    pub(in crate::ai) fn advance(
        &self,
        id: TurnId,
        event: Advance<'_>,
        now: f64,
        revision: isize,
        state: &mut State,
    ) {
        let Some(job) = self.delivery.borrow().clone().filter(|j| j.id() == id) else {
            return;
        };
        let (kind, text) = match event {
            Advance::Wake => (Kind::Pull, ""),
            Advance::Cancel => (Kind::Cancel, ""),
            Advance::Remove => (Kind::Remove, ""),
            Advance::Captured => (Kind::Captured, ""),
            Advance::Abort(s) => (Kind::Abort, s),
        };
        let mut input = job.input;
        input.revision = revision;
        job.process(
            self,
            Event {
                input,
                kind,
                now,
                capture: false,
                english: job.en,
            },
            text,
            state,
        );
    }
}

impl Driver {
    pub(in crate::ai) fn supersede(&self) {
        self.inbox.write();
    }
    pub(in crate::ai) fn pending(&self) -> usize {
        self.inbox.queue.lock().unwrap().len()
    }
    pub(crate) fn id(&self) -> TurnId {
        self.input.id
    }
    fn save(&self, journal: &Journal, initial: bool) -> Result<bool, i32> {
        let mut issue = None;
        let registering = journal
            .turns
            .last()
            .is_some_and(|row| row.status == Status::Running);
        let mut registered = None;
        let result = self.store.publish_record::<_, i32>(false, |repo| {
            let db = repo.catalog();
            db.chat_transaction(|| {
                if !self.access.valid() {
                    return Err(-2);
                }
                if journal
                    .turns
                    .last()
                    .is_some_and(|row| row.status == Status::Running)
                    && let Some(proof) = self
                        .prepared
                        .borrow()
                        .as_ref()
                        .and_then(|p| p.proof.as_ref())
                    && let Err(error) = proof.verify(&db)
                {
                    issue = Some(error);
                    return Err(-2);
                }
                journal.save(&db, initial)?;
                if registering {
                    registered = Some(
                        db.finalization_key(Uuid::from_bytes(self.id().bytes))?
                            .ok_or(-2)?,
                    );
                }
                Ok(())
            })
        });
        if let Some(issue) = issue {
            *self.issue.borrow_mut() = issue
        }
        #[cfg(test)]
        let result = if result.is_ok()
            && registering
            && let Some(after) = AFTER_REGISTRATION.take()
        {
            after(&self.store);
            Err(-1)
        } else {
            result
        };
        let confirmed = journal.reconcile(&self.store, result)?;
        if registering && confirmed {
            self.final_key.set(Some(registered.ok_or(-2)?));
        }
        Ok(confirmed)
    }
    fn prepare(&self) {
        let Some(plan) = self.admission.borrow_mut().take() else {
            return;
        };
        let inbox = self.inbox.clone();
        self.runtime.spawn_blocking(move || {
            let result = plan.prepare(&*inbox.system, &inbox.stopped).map(Box::new);
            inbox.push(Packet::Ready(result));
        });
    }
    fn credential(&self) {
        let prepared = self.prepared.borrow();
        let Some(turn) = prepared.as_ref().and_then(|p| p.journal.turns.last()) else {
            return;
        };
        if prepared
            .as_ref()
            .and_then(|p| p.proof.as_ref())
            .is_some_and(|proof| !proof.authorized())
        {
            self.inbox
                .push(Packet::Secret(Err(errors::input_changed(self.en))));
            return;
        }
        let target = &turn.target;
        let service = target["serviceID"]
            .as_str()
            .and_then(|s| s.parse::<Uuid>().ok());
        let endpoint = target["url"].as_str().unwrap_or_default().to_owned();
        let inbox = self.inbox.clone();
        let en = self.en;
        let access = self.access.clone();
        let store = self.store.clone();
        let id = Uuid::from_bytes(self.id().bytes);
        self.runtime.spawn_blocking(move || {
            if inbox.stopped.load(Ordering::Acquire) {
                return;
            }
            if !permitted(&store, &access, id) {
                inbox.push(Packet::Secret(Err(errors::input_changed(en))));
                return;
            }
            let result = match service {
                Some(id) if super::super::http::destination(&endpoint).is_some() => {
                    inbox.system.key(id, &endpoint)
                }
                _ => Err(errors::response(8, false, en)),
            };
            inbox.push(Packet::Secret(result));
        });
    }
    fn pull(&self) {
        let Some(next) = self.connection.borrow().as_ref().map(Call::next) else {
            return;
        };
        let inbox = self.inbox.clone();
        self.runtime.spawn(async move {
            let (code, text) = next.await;
            inbox.push(Packet::Reply(code, text));
        });
    }
    fn progress(&self, journal: Journal) {
        let store = self.store.clone();
        let inbox = self.inbox.clone();
        let epoch = inbox.write();
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let result = store.publish_record::<_, i32>(false, |repo| {
                // Recheck only after obtaining the writer. A late checkpoint
                // must never overwrite the final answer or resurrect a deletion.
                if !access.valid() || inbox.writer.load(Ordering::Acquire) != epoch {
                    return Err(-1);
                }
                let db = repo.catalog();
                db.chat_transaction(|| journal.save(&db, false))
            });
            if inbox.writer.load(Ordering::Acquire) == epoch {
                inbox.push(Packet::Written(epoch, result.is_ok()));
            }
        });
    }
    fn tick(&self, delay: u32) {
        let timer = self.timer.get().wrapping_add(1);
        self.timer.set(timer);
        let inbox = self.inbox.clone();
        self.runtime.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay.into())).await;
            inbox.push(Packet::Tick(timer));
        });
    }

    fn process(&self, s: &Session, mut event: Event, text: &str, state: &mut State) {
        let mut execution = Execution {
            job: self,
            s,
            state,
            revision: event.input.revision,
        };
        let mut pull = false;
        let mut value = String::new();
        let remove = event.kind == Kind::Remove;
        let text = if event.kind == Kind::Pull {
            let Some(packet) = self.inbox.queue.lock().unwrap().pop_front() else {
                return;
            };
            event.kind = match packet {
                Packet::Ready(Ok(mut prepared)) => {
                    let Some(last) = prepared.journal.turns.last() else {
                        return;
                    };
                    prepared.journal.display_time = self.inbox.system.time_label(last.created);
                    *self.prepared.borrow_mut() = Some(prepared);
                    Kind::Ready
                }
                Packet::Ready(Err(issue)) => {
                    value = issue;
                    Kind::Abort
                }
                Packet::Secret(_)
                    if self.input.revision != event.input.revision
                        || self.inbox.stopped.load(Ordering::Acquire)
                        || !permitted(
                            &self.store,
                            &self.access,
                            Uuid::from_bytes(self.id().bytes),
                        )
                        || self
                            .prepared
                            .borrow()
                            .as_ref()
                            .and_then(|p| p.proof.as_ref())
                            .is_some_and(|proof| !proof.authorized()) =>
                {
                    value = errors::input_changed(self.en);
                    Kind::Stream(StreamEvent::Fail)
                }
                Packet::Secret(Ok(key)) => {
                    let Some(mut prepared) = self.prepared.borrow_mut().take() else {
                        return;
                    };
                    let Some(url) = prepared
                        .journal
                        .turns
                        .last()
                        .and_then(|t| t.target["url"].as_str())
                    else {
                        return;
                    };
                    if let Some(call) =
                        Call::start(url.into(), key, std::mem::take(&mut prepared.payload))
                    {
                        *self.connection.borrow_mut() = Some(call);
                        self.pull();
                        return;
                    }
                    value = errors::response(10, self.direct, self.en);
                    Kind::Stream(StreamEvent::Fail)
                }
                Packet::Secret(Err(issue)) => {
                    value = issue;
                    Kind::Stream(StreamEvent::Fail)
                }
                Packet::Reply(0, delta) => {
                    value = delta;
                    pull = true;
                    Kind::Stream(StreamEvent::Delta)
                }
                Packet::Reply(1, _) => Kind::Stream(StreamEvent::Complete),
                Packet::Reply(12, _) => Kind::Stream(StreamEvent::Stop),
                Packet::Reply(code, _) => {
                    value = errors::response(code, self.direct, self.en);
                    Kind::Stream(StreamEvent::Fail)
                }
                Packet::Tick(id) if id == self.timer.get() => Kind::Stream(StreamEvent::Tick),
                Packet::Written(epoch, ok)
                    if epoch == self.inbox.writer.load(Ordering::Acquire) =>
                {
                    execution.state.refresh |= ok;
                    Kind::Written(ok)
                }
                _ => return,
            };
            &value
        } else {
            text
        };
        s.perform(event, text, &mut execution);
        if remove {
            s.delivery.borrow_mut().take();
        } else if pull && !self.inbox.stopped.load(Ordering::Acquire) {
            self.pull();
        }
    }
}

fn permitted(store: &Live, access: &Access, id: Uuid) -> bool {
    store
        .read(|db, _| {
            Ok(access.valid()
                && db.turn_recovery(id)? == andthen_storage::content::TurnRecovery::Resume)
        })
        .unwrap_or(false)
}

struct Execution<'a> {
    job: &'a Driver,
    s: &'a Session,
    state: &'a mut State,
    revision: isize,
}
impl Port for Execution<'_> {
    fn stage(&mut self, _: &Session, _: TurnId, _: &str, _: bool) -> Option<Journal> {
        self.job
            .prepared
            .borrow()
            .as_ref()
            .map(|p| p.journal.clone())
    }
    fn send(&mut self, op: Op, text: &str, journal: Option<&Journal>) -> Receipt {
        let job = self.job;
        let mut reply = Receipt {
            ok: true,
            current: true,
            revision: self.revision,
            tip: self.state.tip,
        };
        match op {
            Op::Prepare => job.prepare(),
            Op::Record if self.s.admission_owner(&job.store).is_none() => {
                reply.ok = false;
            }
            Op::Record | Op::Write => {
                reply.ok = journal.is_some_and(|j| {
                    match job.save(j, op == Op::Record && job.input.first) {
                        Ok(confirmed) => confirmed,
                        Err(_) if op == Op::Record => {
                            self.s
                                .unverified
                                .replace(Some((job.store.generation(), j.clone())));
                            self.state.unsaved = true;
                            false
                        }
                        Err(_) => false,
                    }
                });
                if reply.ok {
                    if op == Op::Write
                        && let Some(snapshot) = journal
                    {
                        self.s.committed_answer(&job.store, snapshot);
                    }
                    self.state.refresh = true;
                }
            }
            Op::Finalize(_) => {
                if let Some(publication) = job.final_key.take()
                    && let Some(app) = self.s.admission_owner(&job.store)
                    && let Some(row) = self.s.transcript.access().rows.last_mut()
                    && !row.running
                    && row.id == key(job.input.id)
                    && !row.answer.trim().is_empty()
                {
                    row.content = app.tasks.pending_text(publication, &row.answer).ok();
                }
            }
            Op::Send => job.credential(),
            Op::Schedule(delay) => job.tick(delay),
            Op::Progress => {
                if let Some(j) = self.s.checkpoint() {
                    job.progress(j)
                } else {
                    reply.ok = false
                }
            }
            Op::Claim => {
                job.inbox.write();
                job.timer.set(job.timer.get().wrapping_add(1));
            }
            Op::Cancel | Op::End => {
                job.inbox.stopped.store(true, Ordering::Release);
                job.inbox.write();
                job.connection.borrow_mut().take();
                if op == Op::End {
                    self.s.delivery.borrow_mut().take();
                }
            }
            Op::Start => self.state.error.clear(),
            Op::Notify => DesktopWorkspace::answer_done(),
            Op::Capture => self.state.capture_requested = true,
            Op::Publish => self.state.published = true,
            Op::Saved => {
                self.state.unsaved = false;
                self.state.refresh = true;
            }
            Op::Unsaved => self.state.unsaved = true,
            Op::Changed => self.state.changed(),
            Op::Stopped => self.state.fail("已停止", "Stopped"),
            Op::Failure if !job.issue.borrow().is_empty() => {
                self.state.error = job.issue.borrow().clone()
            }
            Op::Failure if text.is_empty() => self.state.fail(
                "无法保存调用记录，请求未发送。",
                "Couldn’t save this request. Nothing was sent.",
            ),
            Op::Failure => self.state.error = text.to_owned(),
            Op::Captured | Op::ClearQuestion | Op::ClearFields | Op::RetireInput | Op::Append => {}
        }
        reply
    }
}
