//! Native Vision receives one verified, flattened image and its exclusion
//! layer. The catalog owns the queue, pixels, cancellation and completion.
use super::*;
use crate::{images::publication, workspace::DesktopWorkspace};
use andthen_storage::live::Live;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::{cell::RefCell, rc::Rc};
use uuid::Uuid;

#[derive(Clone)]
pub enum Failure {
    Cancelled,
    Changed,
    Missing,
    Unavailable,
    Storage(i32),
    Reader(String),
}
impl Failure {
    pub fn message(&self, en: bool) -> String {
        match self {
            Self::Cancelled => "",
            Self::Changed => {
                if en {
                    "This image has changed or was removed."
                } else {
                    "图片已更改或删除。"
                }
            }
            Self::Missing => {
                if en {
                    "Connect the image volume and try again."
                } else {
                    "请接回图片卷后重试。"
                }
            }
            Self::Unavailable => {
                if en {
                    "Text recognition is unavailable."
                } else {
                    "文字识别不可用。"
                }
            }
            Self::Storage(code) => {
                return if en {
                    format!("Could not read or update the library ({code}).")
                } else {
                    format!("无法读取或更新资料库（{code}）。")
                };
            }
            Self::Reader(message) => return message.clone(),
        }
        .to_owned()
    }
}
impl From<i32> for Failure {
    fn from(status: i32) -> Self {
        match status {
            -14 => Self::Changed,
            -3 => Self::Cancelled,
            _ => Self::Storage(status),
        }
    }
}

pub type Outcome = Result<Rc<str>, Failure>;
pub type Completion = Box<dyn FnOnce(Outcome)>;
pub type Cancel = Box<dyn FnOnce()>;
pub type Reader = fn(Vec<u8>, Option<Arc<[u8]>>, Completion) -> Cancel;
pub struct Subject {
    pub id: Uuid,
    version: i64,
    digest: String,
    markup: Option<Arc<[u8]>>,
    known: Option<bool>,
}
impl Subject {
    pub fn new(id: Uuid, version: i64, digest: &str, markup: Option<&[u8]>) -> Self {
        Self {
            id,
            version,
            digest: digest.into(),
            markup: markup.map(Arc::from),
            known: None,
        }
    }
    pub fn selected(id: Uuid) -> Option<Self> {
        let card = DesktopWorkspace::library()?
            .active_card()
            .filter(|c| c.key == *id.as_bytes() && c.picture)?;
        let mut subject = Self::new(
            id,
            card.version,
            card.payload.image.as_deref()?,
            card.payload.markup.as_deref(),
        );
        subject.known = card.payload.recognized;
        Some(subject)
    }
    pub fn current(&self) -> bool {
        DesktopWorkspace::library()
            .and_then(|lib| lib.active_card())
            .is_some_and(|card| {
                card.key == *self.id.as_bytes()
                    && card.version == self.version
                    && card.payload.image.as_deref() == Some(&self.digest)
                    && card.payload.markup.as_deref() == self.markup.as_deref()
            })
    }
    fn target(&self) -> Target<'_> {
        Target {
            id: self.id.into_bytes().into(),
            version: self.version,
            image: self.digest.as_bytes(),
            markup: self.markup.as_deref(),
            recognized: self.known,
        }
    }
    fn worker(
        &self,
        op: Op,
        live: &Live,
        text: Option<String>,
        cancel: &AtomicBool,
        permission: &Permission,
    ) -> Result<Done, Failure> {
        if !permission.valid() || cancel.load(Ordering::Acquire) {
            return Err(Failure::Cancelled);
        }
        let view = publication::Target {
            id: self.id.to_string().to_uppercase(),
            version: self.version,
            image: &self.digest,
            markup: self.markup.as_deref(),
        };
        match op {
            Op::Inspect => Ok(view.inspect(live)?.map_or(Done::Empty, Done::Cached)),
            Op::Read => {
                let pixels = live
                    .read(|db, reserved| {
                        view.current(&db, |_, _| Ok(()))?;
                        db.original_for_paste(live.root(), &self.digest, reserved)
                    })?
                    .ok_or(Failure::Missing)?;
                Ok(Done::Pixels(pixels))
            }
            Op::Commit => Ok(Done::Stored(view.commit_authorized(
                live,
                &text.ok_or(Failure::Cancelled)?,
                || permission.valid() && !cancel.load(Ordering::Acquire),
            )?)),
            _ => Err(Failure::Cancelled),
        }
    }
}
enum Done {
    Empty,
    Cached(String),
    Pixels(Vec<u8>),
    Stored(bool),
}
#[derive(Clone)]
struct Permission(
    crate::workspace::tasks::WriteSnapshot,
    andthen_core::content::RecognitionGrant,
);
impl Permission {
    fn capture(app: &crate::workspace::Application) -> Self {
        Self(app.tasks.history_access(), app.tasks.recognition_grant())
    }
    fn valid(&self) -> bool {
        self.0.valid() && self.1.valid()
    }
}
pub(super) struct Resource {
    permission: Permission,
    target: Arc<Subject>,
    callback: Option<Completion>,
    answer: Option<Outcome>,
    cancelled: Arc<AtomicBool>,
    abort: Option<Cancel>,
    read: Reader,
    english: bool,
}
impl Drop for Resource {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(cancel) = self.abort.take() {
            cancel()
        }
    }
}

type Queue = Rc<RefCell<Catalog>>;
pub(crate) fn stop(app: &crate::workspace::Application) {
    let queue = app.images(false);
    queue.borrow_mut().stop();
    drain(&queue);
}

pub fn start(
    subject: Arc<Subject>,
    retry: bool,
    read: Reader,
    english: bool,
    callback: Option<Completion>,
) {
    let Some(app) = DesktopWorkspace::application() else {
        if let Some(done) = callback {
            done(Err(Failure::Cancelled));
        }
        return;
    };
    let permission = Permission::capture(&app);
    if app.tasks.check_open().is_err() || !permission.valid() {
        if let Some(done) = callback {
            done(Err(Failure::Cancelled))
        }
        return;
    }
    let queue = app.images(false);
    let id = subject.id.into_bytes().into();
    {
        let mut state = queue.borrow_mut();
        let key = Uuid::new_v4().into_bytes().into();
        state.request(subject.target(), key, retry, callback.is_some());
        state.resources.insert(
            key,
            Resource {
                permission,
                target: subject,
                callback,
                answer: None,
                read,
                english,
                cancelled: Default::default(),
                abort: None,
            },
        );
    }
    app.library.media_changed(id);
    drain(&queue);
}

fn settle(queue: &Queue, id: ImageId, ticket: ImageId, outcome: Option<Outcome>) {
    let mut state = queue.borrow_mut();
    let mut message = String::new();
    let reply = match &outcome {
        None => Reply::Missing,
        Some(Ok(_)) => Reply::Success,
        Some(Err(Failure::Cancelled)) => Reply::Cancelled,
        Some(Err(Failure::Changed)) => Reply::Deleted,
        Some(Err(issue)) => {
            message
                .push_str(&issue.message(state.resources.get(&ticket).is_some_and(|r| r.english)));
            Reply::Error(message.as_bytes())
        }
    };
    if let Some(unit) = state.resources.get_mut(&ticket) {
        unit.abort.take();
        unit.answer = outcome;
    }
    state.reply(id, ticket, reply);
    drop(state);
    if let Some(lib) = DesktopWorkspace::library() {
        lib.media_changed(id)
    }
    drain(queue)
}

fn drain(queue: &Queue) {
    if queue.borrow().draining {
        return;
    }
    queue.borrow_mut().draining = true;
    loop {
        let Some(cmd) = queue.borrow_mut().commands.pop_front() else {
            break;
        };
        let ticket = cmd.ticket;
        match cmd.op {
            Op::Inspect | Op::Read | Op::Commit => launch(queue, cmd),
            Op::DropPixels | Op::Idle => {}
            _ => {
                let answer = match cmd.op {
                    Op::Result => queue
                        .borrow()
                        .resources
                        .get(&cmd.source)
                        .and_then(|s| s.answer.clone())
                        .unwrap_or(Err(Failure::Cancelled)),
                    Op::Deleted => Err(Failure::Changed),
                    Op::MissingImage => Err(Failure::Missing),
                    Op::Unavailable => Err(Failure::Unavailable),
                    _ => Err(Failure::Cancelled),
                };
                let retired = queue.borrow_mut().resources.remove(&ticket);
                if let Some(mut unit) = retired
                    && let Some(callback) = unit.callback.take()
                {
                    callback(answer);
                }
            }
        }
    }
    queue.borrow_mut().draining = false;
}
fn launch(queue: &Queue, cmd: Command) {
    let ticket = cmd.ticket;
    let (subject, abort, read, text, permission) = {
        let state = queue.borrow();
        let Some(item) = state.resources.get(&ticket) else {
            return;
        };
        let text = item
            .answer
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map(|s| s.to_string());
        (
            item.target.clone(),
            item.cancelled.clone(),
            item.read,
            text,
            item.permission.clone(),
        )
    };
    let id = subject.id.into_bytes().into();
    let signal = Rc::downgrade(queue);
    let run = DesktopWorkspace::store()
        .zip(crate::workspace::jobs::runtime())
        .is_some_and(|(store, rt)| {
            crate::workspace::jobs::task(async move {
                let worker = subject.clone();
                let live = store.clone();
                let check = permission.clone();
                let done = rt
                    .spawn_blocking(move || worker.worker(cmd.op, &live, text, &abort, &check))
                    .await
                    .unwrap_or(Err(Failure::Cancelled));
                let Some(queue) = signal.upgrade() else {
                    return Ok(());
                };
                if !DesktopWorkspace::store().is_some_and(|s| Arc::ptr_eq(&s, &store)) {
                    return Ok(());
                }
                let answer = match if permission.valid() {
                    done
                } else {
                    Err(Failure::Cancelled)
                } {
                    Ok(Done::Empty) => None,
                    Ok(Done::Cached(text)) => Some(Ok(text.into())),
                    Ok(Done::Pixels(image)) if queue.borrow().resources.contains_key(&ticket) => {
                        let weak = Rc::downgrade(&queue);
                        let cancel = read(
                            image,
                            subject.markup.clone(),
                            Box::new(move |outcome| {
                                if let Some(queue) = weak.upgrade() {
                                    settle(&queue, id, ticket, Some(outcome));
                                }
                            }),
                        );
                        if let Some(item) = queue.borrow_mut().resources.get_mut(&ticket) {
                            item.abort = Some(cancel);
                        }
                        return Ok(());
                    }
                    Ok(Done::Pixels(_)) => Some(Err(Failure::Cancelled)),
                    Ok(Done::Stored(changed)) => {
                        if changed && let Some(lib) = DesktopWorkspace::library() {
                            lib.notify_commit();
                        }
                        queue
                            .borrow()
                            .resources
                            .get(&ticket)
                            .and_then(|r| r.answer.clone())
                    }
                    Err(issue) => Some(Err(issue)),
                };
                settle(&queue, id, ticket, answer);
                Ok(())
            })
        });
    if !run {
        settle(queue, id, ticket, Some(Err(Failure::Unavailable)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn joined_readers_share_the_flattened_layer_and_late_completion_cannot_replace_cached_text() {
        thread_local! {
            static READER:RefCell<Option<Completion>>=const{RefCell::new(None)};
            static RELEASED:Cell<usize>=const{Cell::new(0)};
        }
        let root = std::env::temp_dir().join(crate::library::new_record_id());
        let live = Live::open(&root, false, 1 << 28).unwrap();
        let workspace = DesktopWorkspace::isolated(live.clone());
        let id = Uuid::new_v4();
        let mut image = publication::Render::import(
            id.to_string().to_ascii_uppercase(),
            "image".into(),
            "16 × 32 px".into(),
            b"flattened",
            b"thumb",
        );
        image.original = b"hidden";
        image.markup = Some(b"exclusions");
        let record = image.publish(&live).unwrap().record;
        let subject = Arc::new(Subject::new(
            id,
            record.version,
            &record.digest,
            Some(b"exclusions"),
        ));
        let jobs = crate::workspace::jobs::bind();
        let step = || {
            crate::workspace::jobs::runtime()
                .unwrap()
                .block_on(jobs.try_recv().unwrap())
                .unwrap()
        };
        let read: Reader = |image, masks, callback| {
            assert_eq!(image, b"flattened");
            assert_eq!(masks.as_deref(), Some(b"exclusions".as_slice()));
            assert!(READER.replace(Some(callback)).is_none());
            Box::new(|| RELEASED.set(RELEASED.get() + 1))
        };
        let seen = Rc::new(Cell::new(0));
        let request = || {
            let seen = seen.clone();
            start(
                subject.clone(),
                false,
                read,
                false,
                Some(Box::new(move |answer| {
                    assert!(matches!(answer,Ok(s) if &*s=="原文"));
                    seen.set(seen.get() + 1);
                })),
            );
        };
        start(subject.clone(), false, read, false, None);
        request();
        step();
        step();
        READER.take().unwrap()(Ok("原文".into()));
        assert_eq!(seen.get(), 0);
        step();
        assert_eq!(seen.get(), 1);
        request();
        step();
        assert!(READER.take().is_none());
        assert_eq!(seen.get(), 2);
        start(
            subject.clone(),
            true,
            read,
            false,
            Some(Box::new(|value| {
                assert!(matches!(value, Err(Failure::Cancelled)))
            })),
        );
        step();
        step();
        let app = DesktopWorkspace::application().unwrap();
        let queued = Permission::capture(&app);
        app.tasks.set_library_writable(false).unwrap();
        app.tasks.set_library_writable(true).unwrap();
        assert!(
            subject
                .worker(
                    Op::Commit,
                    &live,
                    Some("revoked".into()),
                    &AtomicBool::new(false),
                    &queued
                )
                .is_err()
        );
        stop(&app);
        assert_eq!(RELEASED.get(), 1);
        READER.take().unwrap()(Ok("late".into()));
        assert!(jobs.is_empty());
        assert!(
            matches!(subject.worker(Op::Inspect,&live,None,&AtomicBool::new(false),&Permission::capture(&app)),Ok(Done::Cached(s)) if s=="原文")
        );

        drop(app);
        drop(workspace);
        drop(live);
        std::fs::remove_dir_all(root).unwrap();
        crate::workspace::jobs::shutdown();
    }
}
