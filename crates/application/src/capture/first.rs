//! A live window's original publication outlives its thumbnail, the first
//! I/O attempt and the recovery editor. Only this owner can retry its key.
use crate::{
    content::Acquisition, content::ContentRef, content::Origin, content::Selection,
    content::access, delivery::clipboard::CaptureCopy, workspace::Application,
    workspace::tasks::Error, workspace::tasks::WriteSnapshot,
};
use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    sync::Arc,
};
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct Captures(RefCell<HashMap<Uuid, Rc<FirstFrame>>>);
impl Captures {
    pub(crate) fn blocks_close(&self) -> bool {
        !self.0.borrow().is_empty()
    }
    pub(crate) fn pending(&self) -> Vec<(Uuid, Uuid)> {
        self.0
            .borrow()
            .iter()
            .filter_map(|(&key, frame)| Some((key, frame.retry_token()?)))
            .collect()
    }
    pub(crate) fn repair(&self, key: Uuid, token: Uuid, discard: bool) -> Result<(), Error> {
        let frame = self.0.borrow().get(&key).cloned().ok_or(Error::Stale)?;
        frame.repair(token, discard)
    }
}

use crate::recording::snapshot::SnapshotSource;
use crate::{
    images::publication::{Baseline, Render},
    workspace::jobs,
};
use andthen_storage::content::OutputState;
use std::{
    cell::Cell,
    rc::{Rc, Weak},
};

#[derive(Clone)]
pub(crate) struct FirstReceipt {
    pub baseline: Baseline,
    pub selection: Selection,
    pub changed: bool,
}
#[derive(Clone)]
struct Details {
    title: String,
    dimensions: String,
    thumbnail: fn(&[u8]) -> Option<Vec<u8>>,
}

pub(crate) struct FirstFrame {
    owner: Weak<Application>,
    pub id: Uuid,
    key: Uuid,
    token: Cell<Uuid>,
    pixels: Arc<[u8]>,
    take: Option<SnapshotSource>,
    thumbnail: Option<Arc<[u8]>>,
    source: Option<String>,
    initial: RefCell<Option<WriteSnapshot>>,
    details: OnceCell<Details>,
    ready: OnceCell<FirstReceipt>,
    writing: RefCell<Option<async_channel::Receiver<()>>>,
    abandoned: Cell<bool>,
    copying: Cell<bool>,
}
struct Attempt<'a>(&'a FirstFrame, async_channel::Sender<()>);
impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        self.0.writing.take();
        self.0.token.set(Uuid::new_v4());
        self.1.close();
        if let Some(owner) = self.0.owner.upgrade() {
            owner.tasks.refresh()
        }
    }
}
impl Application {
    pub(crate) fn accept_capture(
        self: &Rc<Self>,
        pixels: Arc<[u8]>,
        source: Option<String>,
    ) -> Result<Rc<FirstFrame>, Error> {
        self.accept_frame(pixels, source, None, None)
    }
    pub(crate) fn accept_snapshot(
        self: &Rc<Self>,
        mut input: Acquisition,
        policy: access::Policy,
        take: SnapshotSource,
        still: crate::recording::snapshot::Still,
        english: bool,
    ) -> Result<Rc<FirstFrame>, Error> {
        input.authorize_snapshot(policy)?;
        if still.width == 0 || still.height == 0 {
            return Err(Error::Invalid);
        }
        let thumbnail = (!still.thumbnail.is_empty()).then(|| Arc::from(still.thumbnail));
        let shot = self.accept_frame(
            still.png.into(),
            Some("AndThen".into()),
            Some(take),
            thumbnail,
        )?;
        shot.describe(
            if english {
                "Recording Snapshot"
            } else {
                "录屏截图"
            }
            .into(),
            format!("{} × {} px", still.width, still.height),
            |_| None,
        );
        Ok(shot)
    }
    fn accept_frame(
        self: &Rc<Self>,
        pixels: Arc<[u8]>,
        source: Option<String>,
        take: Option<SnapshotSource>,
        thumbnail: Option<Arc<[u8]>>,
    ) -> Result<Rc<FirstFrame>, Error> {
        self.tasks.check_open()?;
        let permission = self.tasks.history_access();
        if !permission.valid() || pixels.is_empty() || pixels.len() > 64 * 1024 * 1024 {
            return Err(Error::Denied);
        }
        let task = Rc::new(FirstFrame {
            owner: Rc::downgrade(self),
            id: Uuid::new_v4(),
            key: Uuid::new_v4(),
            token: Cell::new(Uuid::new_v4()),
            pixels,
            source,
            take,
            thumbnail,
            initial: RefCell::new(Some(permission)),
            details: OnceCell::new(),
            ready: OnceCell::new(),
            writing: Default::default(),
            abandoned: Cell::new(false),
            copying: Cell::new(false),
        });
        self.tasks
            .captures
            .0
            .borrow_mut()
            .insert(task.key, task.clone());
        Ok(task)
    }
}
impl FirstFrame {
    pub(crate) async fn prepare_copy(&self) -> Result<CaptureCopy, Error> {
        let owner = self.owner.upgrade().ok_or(Error::Retired)?;
        if self.take.is_some() || self.abandoned.get() || self.ready.get().is_some() {
            return Err(Error::Stale);
        }
        let source =
            owner
                .tasks
                .pending_image(self.key, self.pixels.clone(), Origin::Screenshot)?;
        owner
            .tasks
            .capture_copy(source, Uuid::new_v4(), false)
            .await
    }
    pub(crate) fn copying(&self, value: bool) {
        self.copying.set(value);
    }
    pub(crate) fn describe(
        &self,
        title: String,
        dimensions: String,
        thumbnail: fn(&[u8]) -> Option<Vec<u8>>,
    ) {
        let _ = self.details.set(Details {
            title,
            dimensions,
            thumbnail,
        });
    }
    fn retry_token(&self) -> Option<Uuid> {
        (!self.copying.get()
            && self.writing.borrow().is_none()
            && !self.abandoned.get()
            && self.ready.get().is_none())
        .then(|| self.token.get())
    }
    fn repair(self: Rc<Self>, token: Uuid, discard: bool) -> Result<(), Error> {
        let owner = self.owner.upgrade().ok_or(Error::Retired)?;
        owner.tasks.check_open()?;
        if self.retry_token() != Some(token) {
            return Err(Error::Stale);
        }
        if discard {
            let store = owner.store().ok_or(Error::Retired)?;
            store.abandon_publication(self.key)?;
            self.abandoned.set(true);
            owner.tasks.captures.0.borrow_mut().remove(&self.key);
            owner.tasks.refresh();
        } else {
            if !owner.tasks.history_access().valid() {
                return Err(Error::Denied);
            }
            self.token.set(Uuid::new_v4());
            let expected = self.token.get();
            if !jobs::task(async move {
                if self.token.get() == expected {
                    self.ensure()
                        .await
                        .map_err(|code| format!("Screenshot ({code})"))?;
                }
                Ok(())
            }) {
                return Err(Error::Retired);
            }
        }
        Ok(())
    }
    pub(crate) async fn ensure(&self) -> Result<FirstReceipt, i32> {
        const STALE: i32 = andthen_storage::VOLUME_STALE;
        let owner = self.owner.upgrade().ok_or(STALE)?;
        owner.tasks.check_open().map_err(|_| STALE)?;
        if self.abandoned.get() {
            return Err(STALE);
        }
        if let Some(receipt) = self.ready.get() {
            return Ok(receipt.clone());
        }
        let wait = self.writing.borrow().clone();
        if let Some(wait) = wait {
            let _ = wait.recv().await;
            return self.ready.get().cloned().ok_or(STALE);
        }
        let (tx, rx) = async_channel::bounded(1);
        self.writing.replace(Some(rx));
        let _guard = Attempt(self, tx);
        let store = owner.store().ok_or(STALE)?;
        let auth = self
            .initial
            .take()
            .unwrap_or_else(|| owner.tasks.history_access());
        let pixels = self.pixels.clone();
        let take = self.take;
        let prepared_thumbnail = self.thumbnail.clone();
        let details = self.details.get().cloned();
        let source = self.source.clone();
        let id = self.id;
        let key = self.key;
        let reader = owner.tasks.reader().map_err(|_| STALE)?;
        let receipt = jobs::runtime()
            .ok_or(STALE)?
            .spawn_blocking(move || {
                let reference = ContentRef::new(id, 1).map_err(|_| STALE)?;
                let ident = id.to_string().to_uppercase();
                let (baseline, changed) = match store.output_state(key, 0)? {
                    OutputState::Pending => {
                        if !auth.valid() {
                            return Err(STALE);
                        }
                        let details = match details {
                            Some(d) => d,
                            None => {
                                let frame = crate::local::decode(&pixels).map_err(|_| STALE)?;
                                Details {
                                    title: String::new(),
                                    dimensions: format!(
                                        "{} × {} px",
                                        frame.width(),
                                        frame.height()
                                    ),
                                    thumbnail: |_| None,
                                }
                            }
                        };
                        let thumbnail = prepared_thumbnail
                            .or_else(|| (details.thumbnail)(&pixels).map(Arc::from));
                        let mut render = Render::import(
                            ident.clone(),
                            details.title,
                            details.dimensions,
                            &pixels,
                            thumbnail.as_deref().unwrap_or_default(),
                        );
                        render.origin = if take.is_some() {
                            Origin::Snapshot
                        } else {
                            Origin::Screenshot
                        };
                        render.details.source = source;
                        render.thumbnail = thumbnail.as_deref();
                        let item =
                            render.publish_authorized(&store, Some(key), take, || auth.valid())?;
                        (item.baseline, item.changed)
                    }
                    OutputState::Available(r) if r == reference => {
                        let digest = andthen_storage::media::Layers::new(&pixels, &pixels)?
                            .image()
                            .to_string();
                        (
                            Baseline {
                                version: 1,
                                source,
                                image: Some(digest.clone()),
                                original: Some(digest),
                            },
                            false,
                        )
                    }
                    _ => return Err(STALE),
                };
                baseline.verify(&store, &ident, None)?;
                if store.output_state(key, 0)? != OutputState::Available(reference) {
                    return Err(STALE);
                }
                let selection = reader.select(reference, None, None).map_err(|_| STALE)?;
                Ok(FirstReceipt {
                    baseline,
                    selection,
                    changed,
                })
            })
            .await
            .map_err(|_| STALE)??;
        if receipt.changed
            && let Some(library) = crate::workspace::DesktopWorkspace::library()
        {
            library.notify_commit()
        }
        let _ = self.ready.set(receipt.clone());
        owner.tasks.captures.0.borrow_mut().remove(&key);
        Ok(receipt)
    }
}
