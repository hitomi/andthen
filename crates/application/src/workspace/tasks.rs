//! Active workspace, task admission and cancellation. Content, definitions,
//! the library writer and external effects own their own protocols.
mod dispatch;
pub(crate) mod runtime;
use crate::{
    content::{self, media, *},
    delivery::{self, Batch},
    library::publish,
    operations::{
        catalog,
        execution::{self, Admission, Completion, Run},
        *,
    },
    script::Cancellation,
};
use andthen_storage::live::Live;
pub use runtime::{Handoff, Pending, Persistence, Snapshot, Subscription};
use std::{
    cell::{OnceCell, RefCell},
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use uuid::Uuid;
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ExecutionId(pub(crate) Uuid);
impl ExecutionId {
    pub fn uuid(self) -> Uuid {
        self.0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Error {
    Retired,
    Stale,
    Duplicate,
    Missing,
    Deleted,
    Invalid,
    LargeFile,
    OutputLimit(usize),
    UnreadableFile,
    ImportPending(Uuid),
    CommittedUnavailable(Committed),
    Encoding,
    Denied,
    Rejected(Status),
    Storage(i32),
    Script(String),
}
impl Error {
    pub fn message(&self, english: bool) -> String {
        let (zh, en) = match self {
            Self::Retired => ("资料库已切换。", "The library has changed."),
            Self::Stale => (
                "内容或操作已更改，请重新选择。",
                "The content or action changed. Select it again.",
            ),
            Self::Duplicate => ("本次操作已受理。", "This action was already submitted."),
            Self::Missing => ("所选内容已不可用。", "The selected content is unavailable."),
            Self::OutputLimit(limit) => {
                return if english {
                    format!("This action can return at most {limit} items. Select a smaller range.")
                } else {
                    format!("一次最多生成 {limit} 项结果，请缩小选择范围。")
                };
            }
            Self::LargeFile => (
                "单个文本文件不能超过 4 MiB。",
                "Choose a text file of 4 MiB or less.",
            ),
            Self::ImportPending(_) => (
                "导入尚未结清，可重试原任务。",
                "Import pending. Retry the existing task.",
            ),
            Self::Deleted => (
                "内容已保存，之后已被删除。",
                "The saved content was deleted.",
            ),
            Self::CommittedUnavailable(receipt) if receipt.revoked() => (
                "内容已保存，来源授权已失效。",
                "Saved, but the source is no longer authorized.",
            ),
            Self::CommittedUnavailable(receipt) if !receipt.can_reread() => {
                return Self::Deleted.message(english);
            }
            Self::CommittedUnavailable(_) => (
                "内容已保存，暂时无法读取。",
                "Saved, but the content is unavailable.",
            ),
            Self::UnreadableFile => (
                "无法读取文件，请选择可用的本地文件。",
                "Choose a readable local file.",
            ),
            Self::Encoding => ("请选择 UTF-8 编码的文本文件。", "Choose a UTF-8 text file."),
            Self::Invalid => ("无法处理此选择。", "This selection cannot be processed."),
            Self::Denied | Self::Rejected(_) => (
                "当前权限或输入不允许此操作。",
                "This action is unavailable for this input or permission.",
            ),
            Self::Storage(_) => (
                "无法保存结果，请重试保存。",
                "Couldn’t save the result. Retry saving.",
            ),
            Self::Script(s) => return s.clone(),
        };
        if english { en } else { zh }.to_owned()
    }
}
impl From<i32> for Error {
    fn from(code: i32) -> Self {
        Self::Storage(code)
    }
}
impl From<andthen_core::content::Error> for Error {
    fn from(_: andthen_core::content::Error) -> Self {
        Self::Invalid
    }
}

#[derive(Clone)]
pub enum State {
    Running,
    PendingSave(Error),
    Delivered,
    HandedOff,
    Complete(Results),
    /// Durable, but at least one result can no longer be opened.
    CommittedUnavailable(Committed),
    Failed(Error),
    Cancelled,
}

#[must_use]
pub(crate) enum Submission {
    Compute(Run),
    Interactive(Admission),
    Delivery(Batch),
}
impl Submission {
    #[cfg(test)]
    fn test_job(self) -> Result<Run, Error> {
        match self {
            Self::Compute(run) => Ok(run),
            _ => Err(Error::Invalid),
        }
    }
}

/// Even generations accept content writes. Revoking permission invalidates
/// existing work permanently, including when access is restored before commit.
#[derive(Clone, Default)]
pub(crate) struct WriteAccess(Arc<AtomicUsize>);

#[derive(Clone)]
pub(crate) struct WriteSnapshot {
    generation: usize,
    access: WriteAccess,
}
impl WriteAccess {
    pub(crate) fn snapshot(&self) -> WriteSnapshot {
        WriteSnapshot {
            generation: self.0.load(Ordering::Acquire),
            access: self.clone(),
        }
    }
}
impl WriteSnapshot {
    pub(crate) fn valid(&self) -> bool {
        self.generation.is_multiple_of(2)
            && self.access.0.load(Ordering::Acquire) == self.generation
    }
    pub(crate) fn effective(&self, caps: &Capabilities) -> Capabilities {
        Capabilities {
            library: caps.library && self.valid(),
            ..*caps
        }
    }
}

use runtime::{Entry, Mailbox, Notice};
use std::{cell::Cell, sync::Mutex};
pub struct Tasks {
    pub(crate) history: crate::input::archive::order::Orders,
    pub(crate) captures: crate::capture::first::Captures,
    pub(crate) scope: Uuid,
    pub(crate) live: OnceCell<Arc<Live>>,
    pub(crate) active: Arc<AtomicBool>,
    pub(crate) writes: WriteAccess,
    pub(crate) closing: Arc<AtomicBool>,
    pub(crate) accepting: Arc<AtomicUsize>,
    deleting: RefCell<HashMap<(Uuid, usize), usize>>,
    uncertain: RefCell<HashSet<(Uuid, usize)>>,
    pub(crate) content: content::Content,
    pub(crate) devices: Cell<Option<Devices>>,
    pub(crate) editor: Cell<Option<media::EditorPort>>,
    pub(crate) player: Cell<Option<crate::recording::media::playback::ActivePlayer>>,
    pub(crate) worker: RefCell<Option<crate::script::Runner>>,
    pub(crate) directory: RefCell<Vec<Arc<Definition>>>,
    pub(crate) executions: RefCell<HashMap<ExecutionId, Entry>>,
    pub(crate) accepted: Arc<Mutex<HashSet<Uuid>>>,
    pub(crate) deliveries: RefCell<delivery::Ledger>,
    pub(crate) mailbox: Arc<Mailbox>,
    incoming: async_channel::Receiver<Notice>,
}
impl Tasks {
    pub(crate) fn lifetime(&self) -> Arc<AtomicBool> {
        self.active.clone()
    }
    pub(crate) fn single_attempt(&self, id: ExecutionId) {
        self.deliveries.borrow_mut().single_attempt(id);
    }
    pub(crate) fn history_access(&self) -> WriteSnapshot {
        self.writes.snapshot()
    }
    /// Workspace-wide content write permission. An individual invocation may
    /// further restrict it. History settings govern acquisition independently.
    pub fn set_library_writable(&self, allowed: bool) -> Result<(), Error> {
        self.check_open()?;
        let previous = self.writes.0.load(Ordering::Acquire);
        if previous.is_multiple_of(2) == allowed {
            return Ok(());
        }
        let next = previous.checked_add(1).ok_or(Error::Retired)?;
        // Invalidate in-process attempts before waiting for the writer. A
        // storage error leaves the local gate closed rather than reopening it.
        self.writes.0.store(next, Ordering::Release);
        if !allowed {
            // A pin creates a recoverable copy. Retire queued mounts before
            // the library can be re-enabled, without cancelling other effects.
            self.deliveries.borrow().revoke(|_, op| op == Delivery::Pin);
            self.live.get().ok_or(Error::Retired)?.revoke_writes()?;
        }
        Ok(())
    }

    pub(crate) fn submit(
        &self,
        intent: Uuid,
        choice: &Choice,
        selection: Selection,
        values: HashMap<String, String>,
        caps: &Capabilities,
    ) -> Result<Submission, Error> {
        self.admit_position(intent, choice, selection, 0, values, caps)
    }
    pub(crate) fn admit_position(
        &self,
        intent: Uuid,
        choice: &Choice,
        selection: Selection,
        position: u32,
        values: HashMap<String, String>,
        caps: &Capabilities,
    ) -> Result<Submission, Error> {
        self.check_open()?;
        if !self.content.owns(&selection) {
            return Err(Error::Retired);
        }
        if intent.is_nil() || choice.trial().is_some_and(|t| t.intent != intent) {
            return Err(Error::Stale);
        }
        let writes = self.writes.snapshot();
        let caps = &writes.effective(caps);
        let binding = self.bind_choice(choice, &selection, &values, caps)?;
        let live = self.live.get().cloned().ok_or(Error::Retired)?;
        // Reserve the intent on the event loop. Persistent evidence is
        // checked by the owning job before it can borrow or call a device.
        if !binding.selection().valid() {
            return Err(Error::Stale);
        }
        if !self
            .accepted
            .lock()
            .map_err(|_| Error::Retired)?
            .insert(intent)
        {
            return Err(Error::Duplicate);
        }
        let id = ExecutionId(Uuid::new_v4());
        if let catalog::Implementation::Delivery(op) = choice.definition.implementation {
            if binding.operation().outputs() != Outputs::Delivery(op) {
                return Err(Error::Invalid);
            }
            return self
                .delivery(id, intent, op, binding.selection(), caps, position)
                .map(Submission::Delivery);
        }
        let run = Run {
            intent,
            id,
            scope: self.scope,
            attempt: 1,
            live,
            writes,
            cancel: Arc::new(Cancellation::default()),
            verified: Default::default(),
            frame_seconds: None,
            publication: Default::default(),
            content: self.content.clone(),
            guard: self.guard(id, 1),
            work: execution::Work::Compute(Box::new(binding)),
        };
        self.register(
            id,
            intent,
            runtime::Activity::Operation {
                choice: Box::new(choice.clone()),
                values,
            },
            run.cancel.clone(),
            run.publication.clone(),
        );
        match choice.definition.implementation {
            catalog::Implementation::Interactive(_) => Ok(Submission::Interactive(Admission(run))),
            _ => Ok(Submission::Compute(run)),
        }
    }
    /// An explicit recomputation is a new execution. It must still match the
    /// current definition and permissions. A failed save uses retry_save instead.
    fn rerun(&self, id: ExecutionId, intent: Uuid, caps: &Capabilities) -> Result<Run, Error> {
        let (choice, values) = {
            let entries = self.executions.borrow();
            let entry = entries.get(&id).ok_or(Error::Missing)?;
            if matches!(
                entry.state,
                State::Running | State::PendingSave(_) | State::CommittedUnavailable(_)
            ) {
                return Err(Error::Stale);
            }
            let runtime::Activity::Operation { choice, values } = &entry.activity else {
                return Err(Error::Invalid);
            };
            (choice.clone(), values.clone())
        };
        if !choice.definition.ordinary() || choice.trial().is_some() {
            return Err(Error::Invalid);
        }
        let Submission::Compute(run) =
            self.submit(intent, &choice, choice.selection.clone(), values, caps)?
        else {
            return Err(Error::Invalid);
        };
        self.executions
            .borrow_mut()
            .get_mut(&run.id)
            .expect("just admitted")
            .previous = Some(id);
        Ok(run)
    }
}
