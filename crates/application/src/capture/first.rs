//! A live window's original publication outlives its thumbnail, the first
//! I/O attempt and the recovery editor. Only this owner can retry its key.
use crate::{
    content::Acquisition, content::ContentRef, content::Origin, content::Selection,
    delivery::clipboard::CaptureCopy, workspace::Application, workspace::tasks::Error,
    workspace::tasks::WriteSnapshot,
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
        input: Acquisition,
        take: SnapshotSource,
        still: crate::recording::snapshot::Still,
        english: bool,
    ) -> Result<Rc<FirstFrame>, Error> {
        input.authorize_snapshot()?;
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
        let content = owner.tasks.content.clone();
        let key = self.key;
        let pixels = self.pixels.clone();
        let source = jobs::runtime()
            .ok_or(Error::Retired)?
            .spawn_blocking(move || {
                crate::content::media::checked_seal(&pixels, None)?;
                content.pending_image(key, pixels, Origin::Screenshot)
            })
            .await
            .map_err(|_| Error::Retired)??;
        owner
            .tasks
            .capture_batch(source, Uuid::new_v4(), false)?
            .prepare_capture(
                owner.tasks.history_access(),
                self.pixels.clone(),
                crate::local::preview_bytes,
            )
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
        let (settled, receipt) = jobs::runtime()
            .ok_or(STALE)?
            .spawn_blocking(move || {
                let receipt = (|| {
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
                                render
                                    .publish_authorized(&store, Some(key), take, || auth.valid())?;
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
                })();
                // The first save is final even when the receipt can no longer
                // authorize an edit. Only an unresolved fact stays pending.
                let settled = receipt.is_ok()
                    || matches!(
                        store.commit_fact(key),
                        Ok(andthen_storage::content::CommitFact::Committed
                            | andthen_storage::content::CommitFact::Retired)
                    );
                (settled, receipt)
            })
            .await
            .map_err(|_| STALE)?;
        if settled {
            owner.tasks.captures.0.borrow_mut().remove(&key);
        }
        let receipt = receipt?;
        if receipt.changed
            && let Some(library) = crate::workspace::DesktopWorkspace::library()
        {
            library.notify_commit()
        }
        let _ = self.ready.set(receipt.clone());
        Ok(receipt)
    }
}

pub(crate) static REPAIR: crate::workspace::tasks::runtime::Actions =
    crate::workspace::tasks::runtime::Actions {
        label: (
            "截图尚未保存。重试不会重复复制。",
            "Retry saving the capture without copying it again.",
        ),
        retry: Some(|owner, item, _| {
            owner
                .captures
                .repair(item.key, item.token, false)
                .map(|()| None)
        }),
        abandon: Some(|owner, item| owner.captures.repair(item.key, item.token, true)),
        folder: false,
    };
impl Captures {
    pub(crate) fn append_pending(
        &self,
        owner: &crate::workspace::tasks::Tasks,
        out: &mut Vec<crate::workspace::tasks::Pending>,
    ) {
        out.extend(
            self.pending().into_iter().map(|(key, token)| {
                crate::workspace::tasks::Pending::new(owner, key, token, &REPAIR)
            }),
        );
    }
}

#[cfg(test)]
#[test]
fn lost_first_receipt_settles_even_after_newer_revision_or_removal() {
    use crate::workspace::DesktopWorkspace;
    let image = |value: u8| {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(16, 12, image::Rgba([value, 32, 142, 255]))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    };
    let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
    {
        let live = andthen_storage::live::Live::open(&root, false, 1 << 28).unwrap();
        let _desktop = DesktopWorkspace::isolated(live.clone());
        let app = DesktopWorkspace::application().unwrap();
        let _queue = jobs::bind();
        for remove in [true, false] {
            let pixels = image(10);
            let task = app.accept_capture(pixels.clone().into(), None).unwrap();
            assert!(app.tasks.captures.blocks_close());
            let id = task.id.to_string().to_uppercase();
            let render = Render::import(
                id.clone(),
                "Original".into(),
                "16 × 12 px".into(),
                &pixels,
                b"preview",
            );
            let receipt = render
                .publish_authorized(&live, Some(task.key), None, || true)
                .unwrap();
            if remove {
                live.publish_record(false, |repo| repo.remove(std::slice::from_ref(&id)))
                    .unwrap();
            } else {
                let changed = image(35);
                let mut edit = Render::import(
                    id.clone(),
                    "Edit".into(),
                    "16 × 12 px".into(),
                    &changed,
                    b"preview",
                );
                edit.details.baseline = Some(receipt.baseline);
                edit.publish(&live).unwrap();
            }
            let generation = live.revision();
            for _ in 0..2 {
                assert!(jobs::runtime().unwrap().block_on(task.ensure()).is_err());
                assert!(!app.tasks.captures.blocks_close());
                assert_eq!(live.revision(), generation);
                assert_eq!(
                    live.read(|db, _| db.current(task.id)).unwrap(),
                    (!remove).then(|| ContentRef::new(task.id, 2).unwrap())
                );
            }
        }
        jobs::shutdown();
    }
    std::fs::remove_dir_all(root).unwrap();
}
