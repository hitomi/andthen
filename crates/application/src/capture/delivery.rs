//! One submission owns the selected revision, authorization, target and
//! result. Only the PNG file panel and editor focus are offered back to the
//! native host. The immutable encoded layers and write tickets stay here.
use super::{Event, Host, Operation, Response, Shot};
use crate::{
    ai::runner::document,
    images::publication::{Baseline, Details, Publication, Render},
    images::vision,
    pins::registry::managed::{PreparedPin, RasterInfo},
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
    Command(u8),
    Template(crate::editor::menu::Selection),
}

impl From<u8> for Destination {
    fn from(command: u8) -> Self {
        Self::Command(command)
    }
}

/// A single immutable editor revision. The application supplies identity
/// and source attribution independently of the canvas that rendered it.
pub struct Rendered<'a> {
    pub base: &'a [u8],
    pub composite: &'a [u8],
    pub markup: Option<&'a [u8]>,
}

impl<'a> Rendered<'a> {
    /// A failed or incomplete publication cannot be downgraded to a
    /// flattened image. Only a successfully sealed original may be bare.
    pub fn sealed(
        base: &'a [u8],
        composite: &'a [u8],
        frame: &'a crate::markup::Frozen,
    ) -> Option<Self> {
        let marks = frame.sealed_markup()?;
        if base.is_empty() || composite.is_empty() {
            return None;
        }
        Some(Self {
            base,
            composite,
            markup: (!marks.is_empty()).then_some(marks),
        })
    }
}
#[cfg(test)]
mod revisions;

const STALE: i32 = -14;
const INVALID: i32 = -2;
const CANCELLED: i32 = -128;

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
    copy_intent: Cell<Option<Uuid>>,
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

    async fn prepare(&self, frame: &Frame) -> Result<Option<Derivation>, i32> {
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
        let app = DesktopWorkspace::application().ok_or(STALE)?;
        let input = self.input.borrow().clone();
        let input = if let Some(input) = input {
            input
        } else {
            let reader = app.tasks.reader().map_err(|_| STALE)?;
            let pixels = frame.photo.composite().clone();
            let marks = frame.photo.markup().cloned();
            let origin = self.origin;
            crate::workspace::jobs::runtime()
                .ok_or(INVALID)?
                .spawn_blocking(move || reader.temporary_image(pixels, marks, origin))
                .await
                .map_err(|_| INVALID)?
                .map_err(|_| STALE)?
        };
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
        if action.output().verify_receipt && baseline.is_none() {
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

type Measure = fn(&[u8], &[u8], Option<&[u8]>) -> Option<RasterInfo>;
/// A selected path and any OS security scope are confined to the one-shot
/// writer. Only the final PNG, never the original, reaches that writer.
pub type PngWriter = Box<dyn FnOnce(&[u8]) -> bool + Send>;
pub type PngChooser = std::pin::Pin<Box<dyn Future<Output = Option<PngWriter>>>>;
const WRITE_ERROR: i32 = -10_001;
use crate::input::output::CopyIntent;
const WRITE_UNKNOWN: i32 = -10_002;
const PRESENT_ERROR: i32 = -10_003;
type CopyImage = fn(
    &crate::workspace::Application,
    CopyIntent,
    &[crate::input::monitor::NativeSnapshot],
) -> crate::input::output::Write;

/// Each capability is invoked on the foreground except for the synchronous
/// image codec. No window, pointer to a host document or keychain access
/// crosses to the publication worker.
#[derive(Clone, Copy)]
pub struct Services {
    pub choose: fn() -> PngChooser,
    pub saved: fn(),
    pub measure: Measure,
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
    photo: PreparedPin,
    generation: u64,
}

struct Frame {
    photo: PreparedPin,
    title: String,
    ports: Services,
}
impl Frame {
    fn publish(&self, author: &Author, derivation: Option<Derivation>) -> Result<Publication, i32> {
        let composite = self.photo.composite();
        let original = self.photo.original();
        let markup = self.photo.markup().map(AsRef::as_ref);
        let info = (self.ports.measure)(composite, original, markup).ok_or(INVALID)?;
        author.publish(
            self.title.clone(),
            info,
            composite,
            original,
            markup,
            derivation,
        )
    }
}
impl Author {
    fn publish(
        &self,
        title: String,
        info: RasterInfo,
        composite: &[u8],
        original: &[u8],
        markup: Option<&[u8]>,
        derivation: Option<Derivation>,
    ) -> Result<Publication, i32> {
        let size = info.size;
        if !andthen_core::canvas::andthen_image_size_valid(size.x, size.y) {
            return Err(INVALID);
        }
        let published = Render {
            origin: self.origin,
            details: Details {
                id: self.id.to_string().to_uppercase(),
                title,
                source: self.source.clone(),
                dimensions: format!("{} × {} px", size.x, size.y),
                labels: info.labels,
                baseline: self.baseline.as_ref().map(|v| v.identity.clone()),
                derivation,
            },
            image: composite,
            original,
            markup,
            previous: self.baseline.as_ref().and_then(|v| v.markup.as_deref()),
            thumbnail: (!info.thumbnail.is_empty()).then_some(info.thumbnail.as_slice()),
        }
        .publish_authorized(&self.live, self.publication, None, || {
            self.permission.valid()
        })?;
        if let Some(key) = self.publication {
            use andthen_storage::content::OutputState;
            let target = crate::content::ContentRef::new(self.id, 1).map_err(|_| STALE)?;
            published
                .baseline
                .verify(&self.live, &published.record.id, markup)?;
            if self.live.output_state(key, 0)? != OutputState::Available(target) {
                return Err(STALE);
            }
        }
        Ok(published)
    }
}

type Done = Box<dyn FnOnce(Result<String, String>)>;
struct Job {
    prepared: Cell<Option<crate::delivery::clipboard::CaptureCopy>>,
    receipt: Cell<Option<crate::delivery::Report>>,
    retry_copy: bool,
    copy: Option<CopyIntent>,
    timeline: Rc<Timeline>,
    shot: Shot,
    author: Arc<Author>,
    destination: Cell<Option<PngWriter>>,
    template: Cell<Option<crate::editor::menu::Selection>>,
    editor: Cell<Option<editor::Commit>>,
    english: bool,
    frame: Arc<Frame>,
    submissions: RefCell<Vec<Done>>,
    error: RefCell<String>,
    abandoned: Cell<bool>,
    prompt_owned: Cell<bool>,
    status: Cell<i32>,
}
/// The AI session owns this one lease. An abandoned editor does not save;
/// a save already issued must settle before the capture releases focus.
pub(crate) struct Prompt(Rc<Job>);
impl Prompt {
    pub(crate) fn accept(&self) -> impl FnOnce() -> bool + use<> {
        let job = Rc::downgrade(&self.0);
        move || {
            job.upgrade().is_some_and(|job| {
                job.current() && job.author.permission.valid() && !job.prompt_owned.replace(true)
            })
        }
    }
    pub(crate) fn submit(&self, done: Done) {
        if !self.0.prompt_owned.get() {
            done(Err((if self.0.english {
                "The capture is no longer active."
            } else {
                "当前截图已失效。"
            })
            .into()));
            return;
        }
        self.0.submissions.borrow_mut().push(done);
        self.0.drive(Event::Submit, 0);
    }
}
impl Drop for Prompt {
    fn drop(&mut self) {
        if self.0.submissions.borrow().is_empty() {
            self.0.drive(Event::Abandon, 0);
        } else {
            self.0.abandoned.set(true);
        }
    }
}

struct Drive<'a> {
    job: &'a Rc<Job>,
}
impl Job {
    fn drive(self: &Rc<Self>, event: Event, ticket: u64) {
        self.shot
            .drive(&Drive { job: self }, event, ticket, false, false)
    }
    fn current(&self) -> bool {
        let editor = self.editor.take();
        // An accepted prompt owns its frozen material independently of the
        // editor. Copy and pin still belong to the active source revision.
        let current =
            self.prompt_owned.get() || editor.as_ref().is_some_and(editor::Commit::active);
        self.editor.set(editor);
        current
            && DesktopWorkspace::store().is_some_and(|live| Arc::ptr_eq(&live, &self.author.live))
    }
    // Settle a previous first save with its own immutable bytes and key
    // before allowing a changed draft to use that result as an edit baseline.
    async fn prepare_save(&self, frame: &Frame) -> Result<Option<Derivation>, i32> {
        let previous = self.timeline.initial.borrow().clone();
        if let Some(previous) =
            previous.filter(|initial| Some(initial.publication) != self.author.publication)
        {
            let mut owner = (*self.author).clone();
            owner.publication = Some(previous.publication);
            owner.source = previous.source;
            let first = Frame {
                photo: previous.photo,
                title: previous.title,
                ports: frame.ports,
            };
            let publication = crate::workspace::jobs::runtime()
                .ok_or(INVALID)?
                .spawn_blocking(move || first.publish(&owner, None))
                .await
                .map_err(|_| INVALID)??;
            if !self.current() {
                return Err(STALE);
            }
            if publication.changed
                && let Some(library) = DesktopWorkspace::library()
            {
                library.notify_commit();
            }
            self.timeline.accept(publication, frame.ports.recognize);
        }
        self.timeline.prepare(frame).await
    }
    fn file(self: &Rc<Self>, ticket: u64, choose: bool) -> Response {
        let Some(library) = DesktopWorkspace::library() else {
            return Response::Reject;
        };
        let lease = library.begin_transfer();
        let this = self.clone();
        let accepted = crate::workspace::jobs::task(async move {
            let _lease = lease;
            let code = if !this.current() {
                STALE
            } else if choose {
                if let Some(target) = (this.frame.ports.choose)().await {
                    this.destination.set(Some(target));
                    0
                } else {
                    CANCELLED
                }
            } else if let (Some(write), Some(runtime)) =
                (this.destination.take(), crate::workspace::jobs::runtime())
            {
                let png = this.frame.photo.composite().clone();
                if runtime
                    .spawn_blocking(move || write(&png))
                    .await
                    .unwrap_or(false)
                {
                    0
                } else {
                    WRITE_ERROR
                }
            } else {
                WRITE_ERROR
            };
            this.resume(ticket, code);
            Ok(())
        });
        if accepted {
            Response::Pending
        } else {
            Response::Reject
        }
    }
    fn queue(self: &Rc<Self>, ticket: u64, save: bool) -> Response {
        let Some(library) = DesktopWorkspace::library() else {
            return Response::Reject;
        };
        let lease = library.begin_transfer();
        let this = self.clone();
        let Some(runtime) = crate::workspace::jobs::runtime() else {
            return Response::Reject;
        };
        let submitted = crate::workspace::jobs::task(async move {
            let _lease = lease;
            let mut owner = this.author.clone();
            let frame = this.frame.clone();
            let link = if save && this.current() {
                this.prepare_save(&frame).await
            } else {
                Ok(None)
            };
            if owner.baseline.is_none() {
                Arc::make_mut(&mut owner).baseline = this.timeline.revision.borrow().clone();
            }
            let result = if this.current() {
                runtime
                    .spawn_blocking(move || {
                        if save {
                            frame.publish(&owner, link?).map(Some)
                        } else {
                            owner.verify().map(|()| None)
                        }
                    })
                    .await
                    .unwrap_or(Err(INVALID))
            } else {
                Err(STALE)
            };
            let result = if this.current() { result } else { Err(STALE) };
            let code = match result {
                Ok(Some(publication)) => {
                    if publication.changed {
                        library.notify_commit()
                    }
                    this.timeline
                        .accept(publication, this.frame.ports.recognize);
                    0
                }
                Ok(None) => 0,
                Err(code) => {
                    let message = match (code, this.english) {
                        (STALE, true) => "This image has changed or been removed.",
                        (STALE, false) => "图片已变更或被删除。",
                        (_, true) => "Could not save this capture.",
                        (_, false) => "无法保存截图。",
                    };
                    this.error.replace(format!("{message} ({code})"));
                    code
                }
            };
            if code == 0 && this.current() && this.copy.is_some() && (save || this.retry_copy) {
                let source = this.timeline.input.borrow().clone();
                let intent = if this.retry_copy {
                    this.timeline.copy_intent.get()
                } else {
                    let id = Uuid::new_v4();
                    this.timeline.copy_intent.set(Some(id));
                    Some(id)
                };
                if let (Some(source), Some(app), Some(intent)) =
                    (source, DesktopWorkspace::application(), intent)
                {
                    this.prepared.set(
                        app.tasks
                            .capture_copy(source, intent, this.retry_copy)
                            .await
                            .ok(),
                    );
                }
            }
            this.resume(ticket, code);
            if let Some(report) = this.receipt.take() {
                let _ = runtime.spawn_blocking(move || report.settle()).await;
            }
            Ok(())
        });
        if submitted {
            Response::Pending
        } else {
            Response::Reject
        }
    }
    fn resume(self: &Rc<Self>, ticket: u64, code: i32) {
        self.status.set(code);
        self.drive(
            if code == 0 {
                Event::Ready
            } else {
                Event::Failed
            },
            ticket,
        );
        if self.abandoned.get() {
            self.drive(Event::Abandon, 0);
        }
    }
    fn wake(&self, ok: bool) {
        let tasks = self.submissions.take();
        for reply in tasks {
            reply(if ok {
                Ok(String::new())
            } else {
                Err(self.error.borrow().clone())
            });
        }
    }
}

impl Host for Drive<'_> {
    fn call(&self, op: Operation, ticket: u64) -> Response {
        use Operation::*;
        let job = self.job;
        match op {
            Ai => {
                let frame = &job.frame;
                return if document::capture(
                    frame.photo.composite().clone(),
                    frame.photo.markup().cloned(),
                    frame.ports.read,
                    job.author.source.clone(),
                    job.english,
                    Prompt(job.clone()),
                    job.template.take(),
                ) {
                    Response::Ok
                } else {
                    Response::Reject
                };
            }
            Copy => {
                use crate::delivery::Outcome;
                if job.current()
                    && let Some(intent) = job.copy
                    && let Some(prepared) = job.prepared.take()
                    && let Ok((outcome, report)) =
                        prepared.send(|app, items| (job.frame.ports.copy)(app, intent, items))
                {
                    job.receipt.set(Some(report));
                    if outcome == Outcome::Unknown {
                        job.status.set(WRITE_UNKNOWN)
                    }
                    if outcome == Outcome::Confirmed {
                        return Response::Ok;
                    }
                }
                return Response::Reject;
            }
            Pin => {
                let pending = job.clone();
                return if job.current()
                    && job.author.permission.valid()
                    && job
                        .timeline
                        .input
                        .borrow()
                        .as_ref()
                        .is_some_and(Selection::valid)
                    && job.frame.photo.clone().present(move |mounted| {
                        if pending.current() {
                            pending
                                .drive(if mounted { Event::Ready } else { Event::Failed }, ticket);
                        } else {
                            pending.resume(ticket, CANCELLED);
                        }
                    }) {
                    Response::Pending
                } else {
                    Response::Reject
                };
            }
            SendError => {
                job.wake(false);
                return Response::Ok;
            }
            Sent => {
                job.wake(true);
                return Response::Ok;
            }
            Success | Cancelled => job.wake(op == Success),
            Notice => {
                (job.frame.ports.saved)();
                return Response::Ok;
            }
            Choose | Png => return job.file(ticket, op == Choose),
            Save | Verify | CheckSource => {
                if !job.current() {
                    job.status.set(STALE);
                    job.error.replace(
                        if job.english {
                            "The library has changed."
                        } else {
                            "资料库已切换。"
                        }
                        .into(),
                    );
                    return Response::Reject;
                }
                if matches!(op, Verify | CheckSource) && job.author.baseline.is_none() {
                    return Response::Ok;
                }
                return job.queue(ticket, op == Save);
            }
            _ => {}
        }
        if matches!(
            op,
            Success | Cancelled | Error | CopyError | PinError | BothError | ExportedError
        ) && let Some(commit) = job.editor.take()
        {
            commit.finish(
                if job.status.get() == CANCELLED {
                    Cancelled
                } else {
                    op
                },
                job.status.get(),
            );
            return Response::Ok;
        }
        Response::Reject
    }
}

mod editor;
pub use editor::{Commit, Transfer, rendered};
pub mod window;

fn launch(action: Action, author: Author, frame: Frame, mut commit: editor::Commit) {
    let job = Rc::new(Job {
        prepared: Cell::new(None),
        receipt: Cell::new(None),
        retry_copy: matches!(action, Action::RetryCopy | Action::RetryBoth),
        copy: commit.copy,
        timeline: commit.edit.publication.clone(),
        destination: Cell::new(None),
        template: Cell::new(commit.template.take()),
        english: commit.english,
        editor: Cell::new(Some(commit)),
        shot: Shot::new(action, false),
        author: Arc::new(author),
        frame: Arc::new(frame),
        submissions: Default::default(),
        error: Default::default(),
        status: Cell::new(0),
        abandoned: Cell::new(false),
        prompt_owned: Cell::new(false),
    });
    job.drive(Event::Run, 0);
}
