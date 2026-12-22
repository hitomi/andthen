//! Workspace-scoped grants for asynchronous, explicitly initiated imports.
//! A source can supply material, but cannot request an operation or a paste.
use crate::{
    content::Acquisition, content::Origin, content::Selection, content::access, delivery,
    operations::Builtin, operations::Capabilities, operations::OperationId,
    workspace::tasks::Error,
};
use crate::{
    input::{
        monitor::NativeSnapshot,
        output::{ClipboardDevice, CopyIntent, Write},
    },
    workspace::Application,
};
use access::{Intent, Policy};
use delivery::Outcome;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct Sources {
    sources: RefCell<HashMap<Uuid, Arc<AtomicBool>>>,
    accepted: RefCell<HashSet<(Uuid, Uuid)>>,
}

#[derive(Clone)]
pub struct SourceGrant {
    source: Uuid,
    active: Arc<AtomicBool>,
    workspace: Arc<AtomicBool>,
}
impl SourceGrant {
    pub fn revoke(&self) {
        self.active.store(false, Ordering::Release)
    }
    fn check(&self) -> Result<(), Error> {
        if self.active.load(Ordering::Acquire) && self.workspace.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(Error::Denied)
        }
    }
}
impl Application {
    /// Called by the workspace when its owner explicitly enables this
    /// source. Regranting does not reactivate outstanding receipts.
    pub fn authorize_import(&self, source: Uuid) -> Result<SourceGrant, Error> {
        self.tasks.check_open()?;
        if source.is_nil() {
            return Err(Error::Invalid);
        }
        let active = Arc::new(AtomicBool::new(true));
        if let Some(old) = self
            .imports
            .sources
            .borrow_mut()
            .insert(source, active.clone())
        {
            old.store(false, Ordering::Release);
        }
        Ok(SourceGrant {
            source,
            active,
            workspace: self.tasks.lifetime(),
        })
    }
    pub fn begin_import(
        &self,
        grant: &SourceGrant,
        event: Uuid,
        board: &impl ClipboardDevice,
    ) -> Result<Incoming, Error> {
        self.tasks.check_open()?;
        grant.check()?;
        if !Arc::ptr_eq(&grant.workspace, &self.tasks.lifetime()) || event.is_nil() {
            return Err(Error::Stale);
        }
        // Deduplicate *before* issuing a new copy intent. A retransmission
        // must not invalidate the first gesture, even during a device call.
        if !self
            .imports
            .accepted
            .borrow_mut()
            .insert((grant.source, event))
        {
            return Err(Error::Duplicate);
        }
        let acquisition = self
            .tasks
            .reader()?
            .begin(Origin::Import, Intent::Probe, policy())?;
        let intent = CopyIntent::observe(|| board.sequence());
        self.tasks.check_open()?;
        grant.check()?;
        if !intent.accepts(intent.sequence()) {
            return Err(Error::Denied);
        }
        Ok(Incoming {
            grant: EventGrant {
                source: grant.clone(),
                cancel: CancelImport::default(),
            },
            acquisition,
            intent,
        })
    }
}

fn policy() -> Policy {
    Policy {
        same_library: true,
        authorized: true,
        current: true,
        ..Default::default()
    }
}

/// Cancels one transfer without revoking other sends from the same device.
#[derive(Clone, Default)]
pub struct CancelImport(Arc<AtomicBool>);
impl CancelImport {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release)
    }
}
struct EventGrant {
    source: SourceGrant,
    cancel: CancelImport,
}
impl EventGrant {
    fn check(&self) -> Result<(), Error> {
        self.source.check()?;
        if self.cancel.0.load(Ordering::Acquire) {
            return Err(Error::Stale);
        }
        Ok(())
    }
}
#[must_use]
pub struct Incoming {
    grant: EventGrant,
    acquisition: Acquisition,
    intent: CopyIntent,
}
pub enum Imported {
    Text(String),
    Image {
        pixels: Arc<[u8]>,
        protection: Option<Arc<[u8]>>,
    },
}
pub struct Received {
    copied: std::cell::Cell<bool>,
    grant: EventGrant,
    selection: Selection,
    intent: CopyIntent,
    snapshot: NativeSnapshot,
}
pub(crate) fn preview(bytes: &[u8]) -> Option<(String, Vec<u8>)> {
    crate::local::preview(&crate::local::decode(bytes).ok()?).ok()
}

impl Incoming {
    pub fn cancellation(&self) -> CancelImport {
        self.grant.cancel.clone()
    }
    /// The reader runs outside the UI thread. Dropping before this call
    /// cancels the reservation without reading the source.
    pub fn read(self, read: impl FnOnce() -> Result<Imported, Error>) -> Result<Received, Error> {
        self.grant.check()?;
        let material = read()?;
        self.grant.check()?;
        let (selection, snapshot) = match material {
            Imported::Text(text) => {
                if text.len() > 4 * 1024 * 1024 {
                    return Err(Error::LargeFile);
                }
                let selection = self.acquisition.text(policy(), &text, None, None, 0)?;
                (selection, NativeSnapshot::plain(text))
            }
            Imported::Image { pixels, protection } => {
                if pixels.len() > 64 * 1024 * 1024 {
                    return Err(Error::LargeFile);
                }
                let image = crate::local::decode(&pixels).map_err(|_| Error::Invalid)?;
                let seal = protection
                    .as_deref()
                    .map(|v| {
                        crate::markup::flattened(v, image.width(), image.height())
                            .ok_or(Error::Denied)
                    })
                    .transpose()?
                    .filter(|s| !s.is_empty());
                let snapshot = NativeSnapshot::Image {
                    data: Arc::new(pixels.to_vec()),
                    masks: seal.clone(),
                    preview,
                };
                let selection = self
                    .acquisition
                    .image(policy(), pixels, seal.map(Arc::from))?;
                (selection, snapshot)
            }
        };
        self.grant.check()?;
        Ok(Received {
            copied: Default::default(),
            grant: self.grant,
            intent: self.intent,
            selection,
            snapshot,
        })
    }
}

struct Authorized<'a, D>(&'a D, &'a EventGrant);
impl<D: ClipboardDevice> ClipboardDevice for Authorized<'_, D> {
    fn sequence(&self) -> Option<crate::platform::Sequence> {
        let number = self.0.sequence()?;
        self.1.check().ok()?;
        Some(number)
    }
    fn layout(&self) -> crate::input::output::Layout {
        self.0.layout()
    }
    fn write(
        &self,
        items: &[NativeSnapshot],
        intent: CopyIntent,
    ) -> crate::input::output::NativeWrite {
        if self.1.check().is_err() {
            return crate::input::output::NativeWrite::Failed;
        }
        self.0.write(items, intent)
    }
}
impl Received {
    /// A local user may independently choose Save Selected or another
    /// compatible command. Receiving or copying never exercises that choice.
    pub fn selection(&self, app: &Application) -> Result<Selection, Error> {
        self.grant.check()?;
        app.tasks.check_open()?;
        if !app.tasks.owns(&self.selection) {
            return Err(Error::Stale);
        }
        Ok(self.selection.clone())
    }
    pub fn copy(&self, app: &Application, board: &impl ClipboardDevice) -> Result<Write, Error> {
        let input = self.selection(app)?;
        if self.copied.replace(true) {
            return Err(Error::Duplicate);
        }
        let tasks = &app.tasks;
        if !self.intent.accepts(board.sequence()) {
            return Err(Error::Stale);
        }
        let caps = Capabilities {
            clipboard_write: true,
            ..Default::default()
        };
        let choice = tasks
            .available(&self.selection, &caps)
            .into_iter()
            .find(|choice| choice.offer.id == OperationId::Builtin(Builtin::Copy))
            .ok_or(Error::Denied)?;
        let batch = tasks.begin_delivery(Uuid::new_v4(), &choice, input, &caps)?;
        tasks.single_attempt(batch.id());
        tasks.release(batch.id());
        // Only session material is accepted. Preparing this transfer cannot
        // entail reopening an asset, a file or a durable delivery journal.
        let transfer = batch.prepare(0)?;
        let (result, report) = transfer.dispatch(|_, _| {
            let write = if self.grant.check().is_ok() && self.intent.accepts(board.sequence()) {
                app.write_clipboard(
                    self.intent,
                    &Authorized(board, &self.grant),
                    std::slice::from_ref(&self.snapshot),
                )
            } else {
                Write::Failed
            };
            let fact = match write {
                Write::Published { .. } => Outcome::Confirmed,
                Write::Unknown(_) => Outcome::Unknown,
                _ => Outcome::Failed,
            };
            (write, fact)
        })?;
        report.settle()?;
        Ok(result)
    }
}
