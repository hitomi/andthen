//! Simulated asynchronous transfers through the real intake and delivery paths.
//! A source can supply material, but cannot request an operation or a paste.
use crate::{
    content::Acquisition, content::Origin, content::Selection, content::access::Intent,
    delivery::Outcome, operations::Builtin, workspace::tasks::Error,
};
use crate::{
    input::{
        monitor::NativeSnapshot,
        output::{ClipboardDevice, CopyIntent, Write},
    },
    workspace::Application,
};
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
    /// source. Regranting does not reactivate incomplete transfers.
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
            workspace: self.tasks.active.clone(),
        })
    }
    pub fn begin_import(&self, grant: &SourceGrant, event: Uuid) -> Result<Incoming, Error> {
        self.incoming(grant, event, Intent::Preview)
    }
    /// Explicit direct import shares the source event reservation with
    /// temporary intake. The writer retains the original write epoch on retry.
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
        if !Arc::ptr_eq(&grant.workspace, &self.tasks.active) || event.is_nil() {
            return Err(Error::Stale);
        }
        let acquisition = self
            .tasks
            .reader()?
            .begin_event(Origin::Import, mode, event)?;
        // A retransmission cannot supersede the first receipt or its optional copy.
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
                cancel: CancelImport::default(),
            },
            persistent: mode == Intent::Confirm,
            acquisition,
            intent: None,
        })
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
}
impl EventGrant {
    fn check(&self) -> Result<(), Error> {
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
    persistent: bool,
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
    selection: Selection,
    copy: Option<AutomaticCopy>,
}
struct AutomaticCopy {
    grant: EventGrant,
    intent: CopyIntent,
    items: std::cell::Cell<Result<Vec<NativeSnapshot>, Error>>,
}

impl Incoming {
    /// Only a local copy gesture can arm an automatic write. Reception
    /// alone never reads the board or supersedes another operation.
    pub fn with_copy(mut self, board: &impl ClipboardDevice) -> Result<Self, Error> {
        self.grant.check()?;
        if self.persistent {
            return Err(Error::Denied);
        }
        if self.intent.is_some() {
            return Err(Error::Duplicate);
        }
        self.intent = Some(CopyIntent::observe(|| board.sequence()));
        self.grant.check()?;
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
                self.acquisition.text(&text, app, url, timestamp_ms)?
            }
            Imported::Image { pixels, protection } => {
                if pixels.len() > 64 * 1024 * 1024 {
                    return Err(Error::LargeFile);
                }
                self.acquisition
                    .image_from(pixels, protection, app, url, timestamp_ms)?
            }
        };
        if !self.persistent {
            self.grant.check()?;
        }
        // Only the optional delivery still depends on the source. Conversion
        // runs off the UI thread and can fail without discarding the receipt.
        let copy = self.intent.map(|intent| AutomaticCopy {
            grant: self.grant,
            intent,
            items: reader.native_items(&selection).into(),
        });
        Ok(Received { selection, copy })
    }
}

impl Received {
    /// A local user may independently choose Save Selected or another
    /// compatible command. Receiving or copying never exercises that choice.
    pub fn selection(&self, app: &Application) -> Result<Selection, Error> {
        if !app.tasks.owns(&self.selection) {
            return Err(Error::Stale);
        }
        Ok(self.selection.clone())
    }
    pub fn copy(&self, app: &Application, board: &impl ClipboardDevice) -> Result<Write, Error> {
        let input = self.selection(app)?;
        let copy = self.copy.as_ref().ok_or(Error::Denied)?;
        copy.grant.check()?;
        let intent = copy.intent;
        let items = copy.items.replace(Err(Error::Duplicate))?;
        let tasks = &app.tasks;
        if !intent.accepts(board.sequence()) {
            return Err(Error::Stale);
        }
        let batch = tasks.reserve_clipboard(Uuid::new_v4(), Builtin::Copy, input)?;
        tasks.single_attempt(batch.id());
        // Only session material is accepted. Preparing this transfer cannot
        // entail reopening an asset, a file or a durable delivery journal.
        let transfer = batch.prepare(0)?;
        let (result, report) = transfer.dispatch_many(|_, selected| {
            let write =
                app.copy_materials(false, tasks.history_access(), selected, items, |items| {
                    // The sequence callback can cancel this transfer or revoke the source.
                    let observed = board.sequence();
                    if copy.grant.check().is_err() {
                        return Write::Failed;
                    }
                    app.write_clipboard_at(intent, board, items, observed)
                });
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
