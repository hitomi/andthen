//! A screenshot becomes a picture once. Storage and clipboard use the same
//! bytes. Only a request to edit existing content needs an operation admission.
use super::Operation;
use crate::delivery::Outcome as CopyOutcome;
use crate::workspace::jobs;
use crate::{
    ai::runner::document,
    images::publication::{Baseline, Details, Publication, Render},
    images::vision,
    markup::portable::Picture,
    workspace::DesktopWorkspace,
};
use crate::{content::Selection, content::media::Request, operations::Builtin};
use andthen_core::graphics::output::Action;
use andthen_storage::content::Derivation;
use andthen_storage::live::Live;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};
use uuid::Uuid;

/// Keep the menu revision and explicit overrides with this submission.
/// A plain AI command opens a free question without a selected template.
#[derive(Clone)]
pub enum Destination {
    DoubleClick,
    Process(fn(Selection, Transfer)),
    Confirm,
    Alternate,
    Command(Action),
    Template(crate::editor::menu::Selection),
}

impl From<Action> for Destination {
    fn from(command: Action) -> Self {
        Self::Command(command)
    }
}

#[cfg(test)]
mod revisions;

const STALE: i32 = -14;
const INVALID: i32 = -2;

type Presentation = Box<dyn Fn(Operation)>;

/// The GPUI editor reads this receipt on the same edit that owns recovery.
/// A renderer never sees database errors or chooses the next action.
pub(super) enum Notice {
    Clipboard,
    ResultWindow,
    Both,
    Unknown,
    UnknownWithPinFailure,
    Pin,
    ExportOnly,
    Exported,
    Storage(i32),
    Unsaved(CopyOutcome),
    Render,
}

impl Notice {
    pub(super) fn message(&self, en: bool) -> String {
        let label = |zh: &'static str, eng: &'static str| if en { eng } else { zh };
        match self {
            Self::Both => label(
                "已保存，复制和贴图均失败。",
                "Saved, but copying and pinning failed.",
            ),
            Self::UnknownWithPinFailure => label(
                "已保存，贴图失败。请核对剪贴板。",
                "Saved. Pinning failed. Check the clipboard.",
            ),
            Self::Unknown => label(
                "已保存，剪贴板状态未知，请核对后再复制。",
                "Saved. Check the clipboard before copying again.",
            ),
            Self::ResultWindow => label(
                "无法打开结果窗口，选区已保留。",
                "Couldn’t open the results window. Your selection is preserved.",
            ),
            Self::Clipboard => label("已保存，复制失败。", "Saved, but copying failed."),
            Self::Pin => label(
                "已保存，贴图窗口未能打开。",
                "Saved, but the pin couldn’t open.",
            ),
            Self::ExportOnly => label(
                "仅导出 PNG，未保存可编辑记录。",
                "PNG exported without saving an editable copy.",
            ),
            Self::Exported => label(
                "PNG 已导出，可编辑记录保存失败。请重试收入资料库。",
                "PNG exported. Retry saving the editable copy to the library.",
            ),
            Self::Unsaved(CopyOutcome::Confirmed) => label(
                "已复制，未能保存到资料库。重试只会补存图片。",
                "Copied. Retry to save the image to the library without copying again.",
            ),
            Self::Unsaved(CopyOutcome::Unknown | CopyOutcome::Sent) => label(
                "未能保存到资料库，请核对剪贴板。重试不会再次复制。",
                "Could not save. Check the clipboard. Retrying won’t copy again.",
            ),
            Self::Unsaved(CopyOutcome::Failed) => label(
                "复制和保存均失败，选区已保留。",
                "Could not copy or save. Your selection is preserved.",
            ),
            Self::Storage(STALE) => label(
                "原截图已删除或更改。当前画面已保留，可单独导出 PNG。",
                "The original changed or was deleted. You can still export this image as PNG.",
            ),
            Self::Storage(WRITE_ERROR) => label(
                "PNG 写入失败，选区已保留。请检查目标位置。",
                "Could not write the PNG. Check the destination. Your selection is preserved.",
            ),
            Self::Storage(-8) => label(
                "资料库只读或无权访问，选区已保留。",
                "No write access to the library. Your selection is preserved.",
            ),
            Self::Storage(code) => {
                return format!(
                    "{} ({code})",
                    label(
                        "未完成保存，选区已保留。",
                        "Could not save. Your selection is preserved."
                    )
                );
            }
            Self::Render => label(
                "无法渲染图片，选区已保留。",
                "Unable to render the image. Your selection is preserved.",
            ),
        }
        .to_owned()
    }
}

struct Revision {
    identity: Baseline,
    markup: Option<Vec<u8>>,
}
pub(super) struct Timeline {
    first: Option<Rc<crate::capture::first::FirstFrame>>,
    id: Uuid,
    origin: andthen_core::content::Origin,
    // A library copy has attribution even when it has no edit baseline.
    owner: Option<Option<String>>,
    revision: RefCell<Option<Arc<Revision>>>,
    input: RefCell<Option<Selection>>,
    copy_intent: Cell<Option<(i64, Uuid)>>,
    pin_position: Cell<Option<andthen_core::Rect>>,
    initial: RefCell<Option<Initial>>,
    pending: RefCell<Option<(Request, Option<Derivation>)>>,
}
impl Default for Timeline {
    fn default() -> Self {
        Self {
            first: None,
            id: Uuid::new_v4(),
            origin: andthen_core::content::Origin::Screenshot,
            owner: None,
            revision: Default::default(),
            input: RefCell::default(),
            copy_intent: Cell::default(),
            pin_position: Cell::default(),
            initial: RefCell::default(),
            pending: RefCell::default(),
        }
    }
}
pub(super) fn edit_timeline(output: &crate::pages::delivery::media::Output) -> Timeline {
    let revision = output.edit_existing.then(|| {
        Arc::new(Revision {
            identity: Baseline {
                version: output.version,
                source: output.app.clone(),
                image: output.image.clone(),
                original: output.original.clone(),
            },
            markup: output.markup.clone(),
        })
    });
    Timeline {
        first: None,
        id: output.id,
        // A new image made from library material is a derivative. When
        // replacing the original, publication keeps the stored origin.
        origin: andthen_core::content::Origin::Operation,
        owner: Some(output.app.clone()),
        revision: RefCell::new(revision),
        input: RefCell::new(output.selected_image.clone()),
        copy_intent: Cell::default(),
        pin_position: Cell::default(),
        initial: RefCell::default(),
        pending: RefCell::default(),
    }
}
pub(crate) fn admitted_edit(request: Request) -> super::edit::Edit {
    let link = request.derivation();
    let timeline = Timeline::derived(request.selection().clone());
    timeline.pending.replace(Some((request, link)));
    super::edit::Edit::from_timeline(timeline)
}
impl Timeline {
    pub(super) fn derived(input: Selection) -> Self {
        Self {
            origin: crate::content::Origin::Operation,
            owner: Some(None),
            input: RefCell::new(Some(input)),
            ..Default::default()
        }
    }

    async fn prepare_edit(&self) -> Result<Option<Derivation>, i32> {
        if let Some(first) = &self.first
            && self.revision.borrow().is_none()
        {
            let receipt = first.ensure().await?;
            if self.revision.borrow().is_none() {
                self.revision.replace(Some(Arc::new(Revision {
                    identity: receipt.baseline,
                    markup: None,
                })));
                self.input.replace(Some(receipt.selection));
            }
        }
        if let Some((_, link)) = &*self.pending.borrow() {
            return Ok(link.clone());
        }
        let input = self.input.borrow().clone().ok_or(STALE)?;
        let app = DesktopWorkspace::application().ok_or(STALE)?;
        let job =
            Request::start(app.tasks.clone(), Builtin::EditImage, &input).map_err(|_| STALE)?;
        let link = job.derivation();
        self.pending.replace(Some((job, link.clone())));
        Ok(link)
    }

    fn accept(
        &self,
        publication: Publication,
        recognize: impl FnOnce(Uuid, i64, &str, Option<&[u8]>),
    ) {
        let output = if let Some((job, _)) = self.pending.take() {
            job.published(&publication).ok()
        } else {
            DesktopWorkspace::application()
                .and_then(|app| app.tasks.published_render(&publication).ok())
        };
        self.initial.take();
        self.input.replace(output);
        let mut record = publication.record;
        let revision = Arc::new(Revision {
            identity: publication.baseline,
            markup: record.attachments[1].take(),
        });
        self.revision.replace(Some(revision.clone()));
        if publication.changed {
            recognize(
                self.id,
                record.version,
                &record.digest,
                revision.markup.as_deref(),
            );
        }
    }
}
#[derive(Clone)]
struct Author {
    publication: Option<Uuid>,
    permission: crate::workspace::tasks::WriteSnapshot,
    id: Uuid,
    origin: andthen_core::content::Origin,
    source: Option<String>,
    baseline: Option<Arc<Revision>>,
    live: Arc<Live>,
}
impl Author {
    fn resolve(
        timeline: &Timeline,
        action: Action,
        live: Arc<Live>,
        frontmost: Option<String>,
    ) -> Result<Self, i32> {
        let baseline = timeline.revision.borrow().clone();
        if action.retry() && baseline.is_none() {
            return Err(STALE);
        }
        let source = if let Some(owner) = &timeline.owner {
            owner.clone()
        } else if let Some(old) = &baseline {
            old.identity.source.clone()
        } else {
            frontmost
        };
        Ok(Self {
            publication: None,
            permission: DesktopWorkspace::application()
                .ok_or(STALE)?
                .tasks
                .history_access(),
            id: timeline.id,
            origin: timeline.origin,
            source,
            baseline,
            live,
        })
    }
    fn verify(&self) -> Result<(), i32> {
        if let Some(base) = &self.baseline {
            base.identity.verify(
                &self.live,
                &self.id.to_string().to_uppercase(),
                base.markup.as_deref(),
            )?;
        }
        Ok(())
    }
}

/// A selected path and any OS security scope are confined to the one-shot
/// writer. Only the final PNG, never the original, reaches that writer.
pub type PngWriter = Box<dyn FnOnce(&[u8]) -> bool + Send>;
pub type PngChooser = std::pin::Pin<Box<dyn Future<Output = Option<PngWriter>>>>;
const WRITE_ERROR: i32 = -10_001;
use crate::input::output::CopyIntent;
type CopyImage = fn(
    &crate::workspace::Application,
    CopyIntent,
    crate::input::output::ClipboardWrite<'_>,
) -> crate::input::output::Write;

/// Each capability is invoked on the foreground except for the synchronous
/// image codec. No window, pointer to a host document or keychain access
/// crosses to the publication worker.
#[derive(Clone, Copy)]
pub struct Services {
    pub intent: fn() -> CopyIntent,
    pub stamp: crate::markup::portable::StampFn,
    pub choose: fn() -> PngChooser,
    pub saved: fn(),
    pub copy: CopyImage,
    pub read: vision::Reader,
    pub recognize: fn(Uuid, i64, &str, Option<&[u8]>),
}

// A first write can lose its reply after storage has committed. Keep its
// exact key, material and workspace until publication is reconciled.
#[derive(Clone)]
struct Initial {
    title: String,
    source: Option<String>,
    revision: i64,
    publication: Uuid,
    photo: Arc<Picture>,
    generation: u64,
}

impl Author {
    fn publish(
        &self,
        title: String,
        photo: &Picture,
        derivation: Option<Derivation>,
    ) -> Result<Publication, i32> {
        let markup = photo.markup.as_deref();
        // The writer verifies the baseline and any replay under the same lock
        // and returns the exact revision that was committed.
        Render {
            origin: self.origin,
            details: Details {
                id: self.id.to_string().to_uppercase(),
                title,
                source: self.source.clone(),
                dimensions: format!("{} × {} px", photo.width, photo.height),
                labels: photo.labels().ok_or(INVALID)?,
                baseline: self.baseline.as_ref().map(|v| v.identity.clone()),
                derivation,
            },
            image: &photo.png,
            original: photo.original.as_deref().unwrap_or(&photo.png),
            markup,
            previous: self.baseline.as_ref().and_then(|v| v.markup.as_deref()),
            thumbnail: (!photo.thumbnail.is_empty()).then_some(photo.thumbnail.as_ref()),
        }
        .publish_authorized(&self.live, self.publication, None, || {
            self.permission.valid()
        })
    }
}

mod editor;
pub(crate) use editor::Commit;
pub use editor::Transfer;
pub mod window;

struct Capture {
    commit: Commit,
    author: Author,
    photo: Arc<Picture>,
    title: String,
    ports: Services,
}

impl Capture {
    fn current(&self) -> bool {
        // The accepted write outlives its source window. A later submit or
        // workspace change still invalidates this one.
        self.commit.owns_submission()
            && DesktopWorkspace::store().is_some_and(|live| Arc::ptr_eq(&live, &self.author.live))
    }

    async fn deliver(self: Rc<Self>) {
        if !self.current() {
            return;
        }
        let action = self.commit.action();
        if matches!(action, Action::Export | Action::ExportOnly) {
            let Some(write) = (self.ports.choose)().await else {
                return;
            };
            if action == Action::Export
                && let Err(code) = self.verify().await
            {
                return self.commit.fail(Notice::Storage(code), None);
            }
            if !self.current() {
                return;
            }
            let png = self.photo.png.clone();
            if background(move || write(&png).then_some(()).ok_or(WRITE_ERROR))
                .await
                .is_err()
            {
                return self.commit.fail(Notice::Storage(WRITE_ERROR), None);
            }
            if action == Action::ExportOnly {
                return self.commit.success();
            }
        }

        // A new capture's publication key can journal the clipboard write
        // before the image volume is available. Edits must first verify the
        // version they replace. Retry only a destination that failed.
        let timeline = &self.commit.edit.publication;
        let mut copied = None;
        if action.retry() {
            if let Err(code) = self.verify().await {
                return self.commit.fail(Notice::Storage(code), None);
            }
        } else {
            if action.copies()
                && self.author.publication.is_some()
                && timeline.initial.borrow().is_none()
            {
                copied = Some(self.copy().await);
            }
            if let Err(code) = self.save().await {
                let notice = match copied {
                    Some(outcome) => Notice::Unsaved(outcome),
                    None if action == Action::Export => Notice::Exported,
                    None => Notice::Storage(code),
                };
                return self.commit.fail(notice, None);
            }
            self.commit.remember();
            if !action.copies() && !action.pins() {
                (self.ports.saved)();
            }
        }
        if action.copies() && copied.is_none() {
            copied = Some(self.copy().await);
        }
        if !self.current() {
            return;
        }
        if action.pins() {
            if !action.retry() {
                timeline.pin_position.set(self.commit.desktop_selection);
            }
            let pending = self.clone();
            let valid = timeline
                .input
                .borrow()
                .as_ref()
                .is_some_and(Selection::valid);
            if self.author.permission.valid()
                && valid
                && crate::pins::registry::managed::present_capture(
                    &self.photo,
                    self.author.id,
                    timeline.pin_position.get(),
                    move |mounted| pending.finish(copied, mounted),
                )
            {
                return;
            }
        }
        self.finish(copied, !action.pins());
    }

    fn finish(&self, copy: Option<CopyOutcome>, pin_ok: bool) {
        if !self.current() {
            return;
        }
        let notice = match (copy, pin_ok) {
            (Some(CopyOutcome::Unknown | CopyOutcome::Sent), false) => {
                Notice::UnknownWithPinFailure
            }
            (Some(CopyOutcome::Unknown | CopyOutcome::Sent), true) => Notice::Unknown,
            (Some(CopyOutcome::Failed), false) => Notice::Both,
            (Some(CopyOutcome::Failed), true) => Notice::Clipboard,
            (_, false) => Notice::Pin,
            (_, true) => return self.commit.success(),
        };
        self.commit.fail(notice, Some(self.photo.clone()));
    }

    async fn copy(&self) -> CopyOutcome {
        let (Some(app), Some(intent), Some(runtime)) = (
            DesktopWorkspace::application(),
            self.commit.copy,
            jobs::runtime(),
        ) else {
            return CopyOutcome::Failed;
        };
        let timeline = &self.commit.edit.publication;
        let pixels = self.photo.png.clone();
        let source = if let Some(key) = self.author.publication
            && timeline.revision.borrow().is_none()
        {
            let content = app.tasks.content.clone();
            let origin = self.author.origin;
            let png = pixels.clone();
            runtime
                .spawn_blocking(move || content.pending_image(key, png, origin))
                .await
                .ok()
                .and_then(Result::ok)
        } else {
            timeline.input.borrow().clone()
        };
        let Some(source) = source else {
            return CopyOutcome::Failed;
        };
        let retry = timeline
            .copy_intent
            .get()
            .filter(|(revision, _)| *revision == self.commit.revision)
            .map(|(_, key)| key);
        let key = retry.unwrap_or_else(Uuid::new_v4);
        let Ok(batch) = app.tasks.capture_batch(source, key, retry.is_some()) else {
            return CopyOutcome::Failed;
        };
        // Reservation owns this key even if preparing the journal fails.
        timeline.copy_intent.set(Some((self.commit.revision, key)));
        let thumb = self.photo.thumbnail.clone();
        let dimensions = format!("{} × {}", self.photo.width, self.photo.height);
        let Ok(prepared) = batch
            .prepare_capture(self.author.permission.clone(), pixels, move |_| {
                Some((dimensions.clone(), thumb.to_vec()))
            })
            .await
        else {
            return CopyOutcome::Failed;
        };
        if !self.current() {
            return CopyOutcome::Failed;
        }
        let Ok((outcome, report)) =
            prepared.send(|app, items| (self.ports.copy)(app, intent, items))
        else {
            return CopyOutcome::Failed;
        };
        if outcome != CopyOutcome::Failed {
            timeline.copy_intent.set(None);
        }
        let _ = runtime.spawn_blocking(move || report.settle()).await;
        outcome
    }

    async fn verify(&self) -> Result<(), i32> {
        if !self.current() {
            return Err(STALE);
        }
        let author = self.author.clone();
        if author.baseline.is_some() {
            background(move || author.verify()).await?;
        }
        Ok(())
    }

    async fn save(&self) -> Result<(), i32> {
        if !self.current() {
            return Err(STALE);
        }
        let timeline = &self.commit.edit.publication;
        let mut author = self.author.clone();
        let link = if author.publication.is_some() {
            self.commit
                .freeze_first(&self.photo, &self.title, author.source.clone());
            None
        } else {
            // An edited draft must follow its first publication, even if the
            // previous save lost its reply. Use the first frame's own key.
            let previous = timeline.initial.borrow().clone();
            if let Some(previous) = previous {
                let mut first = author.clone();
                first.publication = Some(previous.publication);
                first.source = previous.source;
                let result =
                    background(move || first.publish(previous.title, &previous.photo, None))
                        .await?;
                self.accept(result)?;
            }
            let link = timeline.prepare_edit().await?;
            if !self.current() {
                return Err(STALE);
            }
            author.baseline = timeline.revision.borrow().clone();
            link
        };
        let photo = self.photo.clone();
        let title = self.title.clone();
        let result = background(move || author.publish(title, &photo, link)).await?;
        self.accept(result)
    }

    fn accept(&self, publication: Publication) -> Result<(), i32> {
        if !self.current() {
            return Err(STALE);
        }
        if publication.changed
            && let Some(library) = DesktopWorkspace::library()
        {
            library.notify_commit();
        }
        self.commit
            .edit
            .publication
            .accept(publication, self.ports.recognize);
        Ok(())
    }
}

async fn background<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, i32> + Send + 'static,
) -> Result<T, i32> {
    jobs::runtime()
        .ok_or(INVALID)?
        .spawn_blocking(work)
        .await
        .map_err(|_| INVALID)?
}

// An AI draft has no storage side effects until the user submits it.
// Concurrent sends wait for one publication. A failed save leaves the draft open.
type Done = Box<dyn FnOnce(Result<String, String>)>;
pub(crate) struct Prompt(Rc<Draft>);
struct Draft {
    capture: Rc<Capture>,
    english: bool,
    accepted: Cell<bool>,
    saved: Cell<bool>,
    waiting: RefCell<Vec<Done>>,
}

impl Prompt {
    fn open(capture: Rc<Capture>, template: Option<crate::editor::menu::Selection>, english: bool) {
        let prompt = Self(Rc::new(Draft {
            capture: capture.clone(),
            english,
            accepted: Cell::default(),
            saved: Cell::default(),
            waiting: RefCell::default(),
        }));
        document::capture(
            capture.photo.png.clone(),
            capture.photo.markup.clone(),
            capture.ports.read,
            capture.author.source.clone(),
            english,
            prompt,
            template,
        );
    }
    pub(crate) fn accept(&self) -> impl FnOnce() -> bool + use<> {
        let draft = Rc::downgrade(&self.0);
        move || {
            draft.upgrade().is_some_and(|draft| {
                draft.capture.commit.active()
                    && draft.capture.author.permission.valid()
                    && !draft.accepted.replace(true)
            })
        }
    }
    pub(crate) fn submit(&self, done: Done) {
        let draft = &self.0;
        if draft.saved.get() {
            return done(Ok(String::new()));
        }
        if !draft.accepted.get() || !draft.capture.current() {
            return done(Err(if draft.english {
                "The capture is no longer active."
            } else {
                "当前截图已失效。"
            }
            .into()));
        }
        draft.waiting.borrow_mut().push(done);
        if draft.waiting.borrow().len() > 1 {
            return;
        }
        let pending = draft.clone();
        let lease = DesktopWorkspace::library().map(|library| library.begin_transfer());
        if !jobs::task(async move {
            let _lease = lease;
            let result = pending.capture.save().await;
            pending.finish(result);
            Ok(())
        }) {
            draft.finish(Err(INVALID));
        }
    }
}
impl Draft {
    fn finish(&self, result: Result<(), i32>) {
        let response = match result {
            Ok(()) => {
                self.saved.set(true);
                self.capture.commit.remember();
                self.capture.commit.success();
                Ok(String::new())
            }
            Err(code) => {
                let message = match (code, self.english) {
                    (STALE, true) => "This image has changed or been removed.",
                    (STALE, false) => "图片已变更或被删除。",
                    (_, true) => "Could not save this capture.",
                    (_, false) => "无法保存截图。",
                };
                Err(format!("{message} ({code})"))
            }
        };
        for done in self.waiting.take() {
            done(response.clone());
        }
    }
}
