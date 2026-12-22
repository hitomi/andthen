//! Workspace-scoped grants for asynchronous, explicitly initiated imports.
//! A source can supply material, but cannot request an operation or a paste.
use crate::{
    content::Acquisition, content::Origin, content::Permission, content::Selection,
    content::access, delivery, operations::Builtin, workspace::tasks::Error,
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
    uses: [(Permission, Arc<AtomicBool>); 4],
}
impl SourceGrant {
    pub fn revoke_use(&self, purpose: Permission) {
        self.flag(purpose).store(false, Ordering::Release);
    }
    fn flag(&self, purpose: Permission) -> &Arc<AtomicBool> {
        &self
            .uses
            .iter()
            .find(|(kind, _)| *kind == purpose)
            .expect("one flag per purpose")
            .1
    }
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
            uses: [
                Permission::Process,
                Permission::Save,
                Permission::Model,
                Permission::Clipboard,
            ]
            .map(|kind| (kind, Arc::new(AtomicBool::new(true)))),
        })
    }
    pub fn begin_import(&self, grant: &SourceGrant, event: Uuid) -> Result<Incoming, Error> {
        self.incoming(grant, event, Intent::Probe)
    }
    /// Explicit direct import shares the source event reservation with
    /// temporary intake. The writer retains the original authority on retry.
    pub fn begin_persistent_import(
        &self,
        grant: &SourceGrant,
        event: Uuid,
    ) -> Result<Incoming, Error> {
        self.incoming(grant, event, Intent::Confirm)
    }
    fn incoming(&self, grant: &SourceGrant, event: Uuid, mode: Intent) -> Result<Incoming, Error> {
        self.tasks.check_open()?;
        grant.check()?;
        let persistent = mode == Intent::Confirm;
        if persistent && !grant.flag(Permission::Save).load(Ordering::Acquire) {
            return Err(Error::Denied);
        }
        if !Arc::ptr_eq(&grant.workspace, &self.tasks.lifetime()) || event.is_nil() {
            return Err(Error::Stale);
        }
        // A retransmission cannot supersede the first receipt or its optional copy.
        let acquisition = self.tasks.reader()?.begin(Origin::Import, mode, policy())?;
        let cancel = CancelImport::default();
        let acquisition = acquisition.with_source(
            event,
            vec![
                grant.active.clone(),
                grant.workspace.clone(),
                cancel.0.clone(),
            ],
            grant.uses.to_vec(),
        );
        if !self
            .imports
            .accepted
            .borrow_mut()
            .insert((grant.source, event))
        {
            return Err(Error::Duplicate);
        }
        Ok(Incoming {
            grant: EventGrant {
                source: grant.clone(),
                cancel,
                persistent,
            },
            acquisition,
            intent: None,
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
#[derive(Clone)]
pub struct CancelImport(Arc<AtomicBool>);
impl Default for CancelImport {
    fn default() -> Self {
        Self(Arc::new(AtomicBool::new(true)))
    }
}
impl CancelImport {
    pub fn cancel(&self) {
        self.0.store(false, Ordering::Release)
    }
}
struct EventGrant {
    source: SourceGrant,
    cancel: CancelImport,
    persistent: bool,
}
impl EventGrant {
    fn check(&self) -> Result<(), Error> {
        self.check_active()?;
        if self.persistent && !self.source.flag(Permission::Save).load(Ordering::Acquire) {
            return Err(Error::Denied);
        }
        Ok(())
    }
    fn check_active(&self) -> Result<(), Error> {
        self.source.check()?;
        if !self.cancel.0.load(Ordering::Acquire) {
            return Err(Error::Stale);
        }
        Ok(())
    }
}
#[must_use]
pub struct Incoming {
    grant: EventGrant,
    acquisition: Acquisition,
    intent: Option<CopyIntent>,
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
    intent: Option<CopyIntent>,
    items: Vec<NativeSnapshot>,
}
pub(crate) fn preview(bytes: &[u8]) -> Option<(String, Vec<u8>)> {
    crate::local::preview(&crate::local::decode(bytes).ok()?).ok()
}

impl Incoming {
    /// Only a local copy gesture can arm an automatic write. Reception
    /// alone never reads the board or supersedes another operation.
    pub fn with_copy(mut self, board: &impl ClipboardDevice) -> Result<Self, Error> {
        self.grant.check()?;
        if self.grant.persistent
            || !self
                .grant
                .source
                .flag(Permission::Clipboard)
                .load(Ordering::Acquire)
        {
            return Err(Error::Denied);
        }
        if self.intent.is_some() {
            return Err(Error::Duplicate);
        }
        let intent = CopyIntent::observe(|| board.sequence());
        self.grant.check()?;
        if !intent.accepts(intent.sequence()) {
            return Err(Error::Denied);
        }
        self.intent = Some(intent);
        Ok(self)
    }

    pub fn cancellation(&self) -> CancelImport {
        self.grant.cancel.clone()
    }
    /// The reader runs outside the UI thread. Dropping before this call
    /// cancels the reservation without reading the source.
    pub fn read(self, read: impl FnOnce() -> Result<Imported, Error>) -> Result<Received, Error> {
        self.read_at(None, None, 0, read)
    }
    pub fn read_at(
        self,
        app: Option<String>,
        url: Option<String>,
        timestamp_ms: i64,
        read: impl FnOnce() -> Result<Imported, Error>,
    ) -> Result<Received, Error> {
        self.grant.check()?;
        let material = read()?;
        self.grant.check()?;
        let reader = self.acquisition.reader().clone();
        let selection = match material {
            Imported::Text(text) => {
                if text.len() > 4 * 1024 * 1024 {
                    return Err(Error::LargeFile);
                }
                self.acquisition
                    .text(policy(), &text, app, url, timestamp_ms)?
            }
            Imported::Image { pixels, protection } => {
                if pixels.len() > 64 * 1024 * 1024 {
                    return Err(Error::LargeFile);
                }
                self.acquisition
                    .image_from(policy(), pixels, protection, app, url, timestamp_ms)?
            }
        };
        let items = if self.intent.is_some() {
            if !selection.allows(Permission::Clipboard) {
                return Err(Error::Denied);
            }
            reader.native_items(&selection)?
        } else {
            Vec::new()
        };
        if !self.grant.persistent {
            self.grant.check()?;
        }
        Ok(Received {
            copied: Default::default(),
            grant: self.grant,
            intent: self.intent,
            selection,
            items,
        })
    }
}

struct Authorized<'a, D>(&'a D, &'a EventGrant);
impl<D: ClipboardDevice> ClipboardDevice for Authorized<'_, D> {
    fn sequence(&self) -> Option<crate::platform::Sequence> {
        let number = self.0.sequence()?;
        self.1.check().ok()?;
        if !self
            .1
            .source
            .flag(Permission::Clipboard)
            .load(Ordering::Acquire)
        {
            return None;
        }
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
        if self.1.check().is_err()
            || !self
                .1
                .source
                .flag(Permission::Clipboard)
                .load(Ordering::Acquire)
        {
            return crate::input::output::NativeWrite::Failed;
        }
        self.0.write(items, intent)
    }
}
impl Received {
    /// A local user may independently choose Save Selected or another
    /// compatible command. Receiving or copying never exercises that choice.
    pub fn selection(&self, app: &Application) -> Result<Selection, Error> {
        // Save is required until commit. Subsequent uses each have their own grant.
        self.grant.check_active()?;
        app.tasks.check_open()?;
        if !app.tasks.owns(&self.selection) {
            return Err(Error::Stale);
        }
        Ok(self.selection.clone())
    }
    pub fn copy(&self, app: &Application, board: &impl ClipboardDevice) -> Result<Write, Error> {
        let input = self.selection(app)?;
        let intent = self.intent.ok_or(Error::Denied)?;
        if !input.allows(Permission::Clipboard) {
            return Err(Error::Denied);
        }
        if self.copied.replace(true) {
            return Err(Error::Duplicate);
        }
        let tasks = &app.tasks;
        if !intent.accepts(board.sequence()) {
            return Err(Error::Stale);
        }
        let batch = tasks.reserve_clipboard(Uuid::new_v4(), Builtin::Copy, input)?;
        tasks.single_attempt(batch.id());
        // Only session material is accepted. Preparing this transfer cannot
        // entail reopening an asset, a file or a durable delivery journal.
        let transfer = batch.prepare(0)?;
        let (result, report) = transfer.dispatch(|_, _| {
            let write = if self.grant.check().is_ok() && intent.accepts(board.sequence()) {
                app.write_clipboard(intent, &Authorized(board, &self.grant), &self.items)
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
