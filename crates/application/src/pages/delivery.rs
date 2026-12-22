//! Capture the native work for one explicit gesture. A worker can lease a
//! single card and Live, never the main-thread navigation session. Only the
//! requested pasteboard bytes and image pixels reach the host. AI material
//! is never exported to a native callback.
pub mod media;
mod text;
use super::{Card, Library, Title};
use crate::{
    ai::{presenter, session::LibraryInput},
    commands::source::{Check, Copy as Event, Intent},
    editor::menu::Selection,
    follow_up::Source,
    workspace::DesktopWorkspace,
};
use andthen_core::browse::navigation::{CopyRef, DateBits};
use andthen_storage::live::Live;
use serde::Deserialize;
use std::sync::Arc;
pub use text::{Prepared, TextEffect, TextJob};
use uuid::Uuid;

const STALE: i32 = -1901;
const INVALID: i32 = -2;
const MISSING: i32 = -201;
const FILES: i32 = -1903;

/// A history card can describe several ordered positions. Reuse the
/// timeline replay path so the display caption never becomes material.
pub struct HistoryCopy {
    job: Job,
    request: crate::input::paste::native::Request,
}
impl HistoryCopy {
    pub fn plan(
        id: Uuid,
        effect: &crate::BrowserEffect,
        intent: Option<crate::input::output::CopyIntent>,
    ) -> Option<Self> {
        if !matches!(
            effect,
            crate::BrowserEffect::Copy | crate::BrowserEffect::CopyPlain
        ) {
            return None;
        }
        let library = DesktopWorkspace::library()?;
        let card = library.frame()?.lookup(id)?.clone();
        if card.kind != "clipboard" {
            return None;
        }
        let job = Job::prepare(&library, DesktopWorkspace::store()?, id, Want::Copy)?;
        let event = job.event.as_ref()?;
        let entry = andthen_core::input::clipboard::control::Entry {
            id: card.key,
            version: card.version,
            event: event.id.into_bytes(),
            has_event: true,
            original: event.format.as_deref() == Some("原格式"),
            plain: matches!(effect, crate::BrowserEffect::CopyPlain),
        };
        let request = crate::input::paste::native::Request::replay(entry, intent);
        Some(Self { job, request })
    }
    pub async fn execute(self, current: impl Fn() -> bool) -> Result<(), i32> {
        crate::input::paste::native::copy_entry(self.request, || {
            current()
                && DesktopWorkspace::library()
                    .is_some_and(|library| self.job.is_current(&library, false))
        })
        .await
    }
}

/// Freeze the source synchronously at the gesture. The backend verifies the
/// exact copy/markup and note baseline against the store off the UI thread.
/// The main-thread presenter only receives a workspace-local staging ticket.
pub fn ask(id: Uuid, selection: Option<Selection>, english: bool) -> bool {
    let (Some(library), Some(store)) = (DesktopWorkspace::library(), DesktopWorkspace::store())
    else {
        return false;
    };
    let Some(job) = Job::prepare(&library, store, id, Want::Ai) else {
        return crate::workspace::jobs::task(async move { Err(issue(STALE, english)) });
    };
    crate::workspace::jobs::task(job.ask(selection, english))
}

/// Capture the same card/event identity for a pin as for copy or AI. The
/// native image adapter is attached only once, to an already mounted window.
pub fn pin(id: Uuid, sample: bool, preview: bool) {
    use crate::pins::registry::managed;
    let (Some(library), Some(store)) = (DesktopWorkspace::library(), DesktopWorkspace::store())
    else {
        return;
    };
    let english = managed::english();
    let Some(job) = Job::prepare(
        &library,
        store,
        id,
        if sample { Want::Sample } else { Want::Pin },
    ) else {
        return;
    };
    crate::workspace::jobs::task(async move {
        let stale = || issue(STALE, english);
        let app = DesktopWorkspace::application().ok_or_else(stale)?;
        let reader = app.tasks.reader().map_err(|e| e.message(english))?;
        let runtime = crate::workspace::jobs::runtime().ok_or_else(stale)?;
        let (job, selection) = runtime
            .spawn_blocking(move || {
                let selection = job.selection(&reader);
                (job, selection)
            })
            .await
            .map_err(|_| stale())?;
        let selection = selection.map_err(|code| issue(code, english))?;
        if !job.is_current(&app.library, preview)
            || !app
                .store()
                .is_some_and(|live| Arc::ptr_eq(&live, &job.store))
        {
            return Err(stale());
        }
        // Only the explicitly selected library gesture authorizes a local
        // editable backing layer, a linked task note or a sampler.
        let details = (job.draft_revision.is_none()
            && (job.card.picture || job.note_version.is_some()))
        .then_some(LibraryPin {
            job,
            sample,
            preview,
        });
        let receipt = app
            .tasks
            .pin_library(selection, details)
            .map_err(|e| e.message(english))?;
        receipt.mounted().await.map_err(|e| e.message(english))
    });
}

pub(crate) struct LibraryPin {
    job: Job,
    sample: bool,
    preview: bool,
}

pub(crate) struct Editable {
    owner: LibraryPin,
    body: PinInput,
}

impl LibraryPin {
    pub(crate) fn authorized(self, input: &crate::content::Selection) -> Result<Editable, i32> {
        let selected = input.single().ok_or(STALE)?;
        let body = self.job.pin_body()?;
        match &body {
            PinInput::Text(text) if selected.text() == Some(text.as_ref()) => {}
            PinInput::Pixels(composite, _, _)
                if selected
                    .asset()
                    .is_some_and(|a| a.digest == andthen_storage::pins::digest(composite)) => {}
            _ => return Err(STALE),
        }
        Ok(Editable { owner: self, body })
    }
}
impl Editable {
    pub(crate) fn mount(self, done: Box<dyn FnOnce(bool)>) -> bool {
        use crate::pins::registry::managed;
        let LibraryPin {
            job,
            preview,
            sample,
        } = self.owner;
        let Some(library) = DesktopWorkspace::library() else {
            return false;
        };
        if !job.is_current(&library, preview) {
            return false;
        }
        let id = Uuid::from_bytes(job.card.key);
        match self.body {
            PinInput::Text(text) => managed::create(text, Some(id), None, job.note_version, done),
            PinInput::Pixels(composite, base, markup) => {
                managed::from_library(id, composite, base, markup, sample, done)
            }
        }
    }
}

enum PinInput {
    Text(Arc<str>),
    Pixels(Arc<[u8]>, Option<Arc<[u8]>>, Option<Arc<[u8]>>),
}

fn issue(code: i32, en: bool) -> String {
    match (code, en) {
        (FILES, true) => "Select text to process.",
        (FILES, false) => "请选择需要处理的文字。",
        (STALE, true) => "The record was removed or changed.",
        (STALE, false) => "记录已删除或版本发生变化。",
        (MISSING, true) => "Reconnect the volume or check access to the original.",
        (MISSING, false) => "无法读取原件。请接回对应卷或检查文件权限。",
        (_, true) => "Couldn’t open the conversation. Try again.",
        (_, false) => "无法打开对话，请重试。",
    }
    .to_owned()
}

/// GPUI menu callbacks retain only a weak reference to the rendered card
/// and the original menu lease. A stale index may never select a newer row.
#[derive(Clone)]
pub struct ActiveSource {
    hit: Option<andthen_storage::content::Hit>,
    card: std::sync::Weak<Card>,
    event: Option<Uuid>,
    draft: Option<u64>,
    version: i64,
}

impl ActiveSource {
    pub fn toolbar(library: &Library) -> Option<(String, crate::editor::menu::Projection)> {
        let card = library.active_card()?;
        if !Self::supports_text(&card) {
            return None;
        }
        Some((card.id.clone(), crate::editor::menu::Projection::text(None)))
    }
    pub fn bound(id: &str) -> Option<Self> {
        let source = Self::freeze()?;
        (source.card.upgrade()?.id == id).then_some(source)
    }

    pub fn freeze() -> Option<Self> {
        let library = DesktopWorkspace::library()?;
        let card = library.active_card()?;
        Some(Self::capture(&library, &card))
    }
    fn supports_text(card: &Card) -> bool {
        !card.picture
            && !card.files
            && !card.video
            && !matches!(card.kind.as_str(), "recording" | "conversation" | "draft")
    }

    /// Capture at projection time. Opening an action must never rebind a
    /// delayed click to a different copy event or a freshly edited note.
    pub fn selected(library: &Library) -> Option<Self> {
        let card = library.active_card()?;
        (!matches!(card.kind.as_str(), "conversation" | "draft"))
            .then(|| Self::capture(library, &card))
    }
    pub fn matches(library: &Library) -> Vec<Self> {
        let Some(card) = library.active_card() else {
            return vec![];
        };
        let Some(frame) = library.frame() else {
            return vec![];
        };
        frame
            .hits(&card.key)
            .iter()
            .filter(|hit| hit.reference().is_some())
            .map(|hit| {
                let mut source = Self::capture(library, &card);
                source.hit = Some(hit.clone());
                source
            })
            .collect()
    }
    pub fn hit(&self) -> Option<&andthen_storage::content::Hit> {
        self.hit.as_ref()
    }
    pub fn selected_text(library: &Library) -> Option<Self> {
        let card = library.active_card()?;
        Self::supports_text(&card).then(|| Self::capture(library, &card))
    }

    fn capture(library: &Library, card: &Arc<Card>) -> Self {
        Self {
            hit: None,
            card: Arc::downgrade(card),
            event: library.copy_id(card),
            version: library.note_version(card).unwrap_or(card.version),
            draft: library
                .drafts()
                .note(Uuid::from_bytes(card.key))
                .map(|n| n.revision),
        }
    }
    fn current(&self) -> Option<Uuid> {
        let library = DesktopWorkspace::library()?;
        let card = self.card.upgrade()?;
        let id = Uuid::from_bytes(card.key);
        (Arc::ptr_eq(&library.active_card()?, &card)
            && self.hit.as_ref().is_none_or(|hit| {
                library
                    .frame()
                    .is_some_and(|f| f.hits(&card.key).contains(hit))
            })
            && library.copy_id(&card) == self.event
            && library.note_version(&card).unwrap_or(card.version) == self.version
            && library.drafts().note(id).map(|n| n.revision) == self.draft)
            .then_some(id)
    }
    pub fn is_current(&self) -> bool {
        self.current().is_some()
    }

    /// No write or forced save when the user only opens a menu. Resolve a
    /// persisted version on the reader thread. A draft stays session-local.
    pub fn selection_job(
        &self,
        range: Option<std::ops::Range<usize>>,
        displayed: Option<(i64, Arc<str>)>,
    ) -> Result<
        impl FnOnce() -> Result<crate::content::Selection, crate::workspace::tasks::Error>
        + Send
        + use<>,
        crate::workspace::tasks::Error,
    > {
        use crate::{content::ContentRef, content::Origin, workspace::tasks::Error};
        let id = self.current().ok_or(Error::Stale)?;
        let app = DesktopWorkspace::application().ok_or(Error::Retired)?;
        let reader = app.tasks.reader()?;
        let history = self
            .card
            .upgrade()
            .is_some_and(|card| card.kind == "clipboard");
        let event = self.event;
        let version = self.version;
        let hit = self.hit.clone();
        if hit.is_some() && (displayed.is_some() || range.is_some()) {
            return Err(Error::Stale);
        }
        let draft = app.library.drafts().note(id);
        if draft.as_ref().map(|n| n.revision) != self.draft {
            return Err(Error::Stale);
        }
        Ok(move || {
            // Historical offsets belong to their own immutable representation.
            // The current editor and its draft cannot supply offsets for this hit.
            let selection = if let Some(hit) = hit {
                reader.select_member(
                    hit.reference().ok_or(Error::Invalid)?,
                    hit.event(),
                    hit.member,
                    None,
                )?
            } else if let Some(draft) = draft {
                reader.temporary(draft.text, Origin::Authored)?
            } else {
                let reference =
                    ContentRef::new(id, version.try_into().map_err(|_| Error::Invalid)?)?;
                if history {
                    reader.history(reference, event)?
                } else {
                    reader.select(reference, event, None)?
                }
            };
            // The row can refresh while an editor still displays an earlier
            // detail. Never apply old byte offsets to a replacement body.
            if range.is_none() && displayed.is_none() {
                return Ok(selection);
            }
            // A group caption describes the observation. It is never a
            // member, so a byte range on it cannot identify any operand.
            // history() already verified the owner revision and occurrence.
            let Some(item) = selection.single() else {
                if !history || range.is_some() {
                    return Err(Error::Invalid);
                }
                if displayed.is_some_and(|(baseline, _)| baseline != version) {
                    return Err(Error::Stale);
                }
                return Ok(selection);
            };
            if let Some((baseline, text)) = displayed
                && (baseline != version
                    || item.kind() == crate::content::Kind::Text
                        && item.text() != Some(text.as_ref()))
            {
                return Err(Error::Stale);
            }
            match range {
                Some(span) => Ok(item.clone().fragment(span)?.into()),
                None => Ok(selection),
            }
        })
    }
    /// Inspector offsets belong to the displayed OCR field, never to the
    /// image or the card summary. Read the exact event like the OCR popup.
    pub fn ocr_job(
        &self,
        displayed: Arc<str>,
        range: Option<std::ops::Range<usize>>,
    ) -> Result<
        impl FnOnce() -> Result<crate::content::Selection, crate::workspace::tasks::Error>
        + Send
        + use<>,
        crate::workspace::tasks::Error,
    > {
        use crate::{content::Representation, workspace::tasks::Error};
        let card = self.card.upgrade().ok_or(Error::Stale)?;
        if self.hit.is_some() || !card.picture || displayed.is_empty() {
            return Err(Error::Invalid);
        }
        let grant = DesktopWorkspace::application()
            .ok_or(Error::Retired)?
            .tasks
            .recognition_grant();
        let load = self.selection_job(None, None)?;
        Ok(move || {
            if !grant.valid() {
                return Err(Error::Denied);
            }
            let input = load()?;
            let item = input.single().ok_or(Error::Invalid)?;
            let asset = item.asset().ok_or(Error::Stale)?;
            if !grant.valid()
                || item.ocr() != Some(&*displayed)
                || !item.matches_ocr(&asset.digest, card.payload.markup.as_deref())
            {
                return Err(Error::Stale);
            }
            let text = item.clone().restrict(Representation::OcrText)?;
            Ok(match range {
                Some(span) => text.fragment(span)?,
                None => text,
            }
            .into())
        })
    }
}

pub async fn ask_ocr(
    input: crate::content::Selection,
    current: impl FnOnce() -> bool + 'static,
    en: bool,
) -> Result<(), String> {
    let stale = || issue(STALE, en);
    let app = DesktopWorkspace::application().ok_or_else(stale)?;
    let input = app.tasks.bind(input).map_err(|_| stale())?;
    if !input.single().is_some_and(|item| {
        item.representation() == crate::content::Representation::OcrText
            && item.recognition_allowed()
    }) {
        return Err(stale());
    }
    let draft =
        LibraryInput::selected(input.clone(), crate::ai::session::Origin::Ocr).ok_or_else(stale)?;
    present(&app, draft, None, None, en, move |owner| {
        current() && owner.tasks.owns(&input)
    })
    .await
}

async fn present(
    app: &crate::workspace::Application,
    input: LibraryInput,
    template: Option<Uuid>,
    arguments: Option<std::collections::HashMap<String, String>>,
    en: bool,
    current: impl FnOnce(&crate::workspace::Application) -> bool + 'static,
) -> Result<(), String> {
    let ticket = app.conversations.stage(input);
    let (ready, mounted) = async_channel::bounded(1);
    if !presenter::open_checked(
        ticket,
        template,
        arguments,
        template.is_none(),
        move |owner| current(owner) && ready.try_send(()).is_ok(),
    ) {
        return Err(issue(INVALID, en));
    }
    mounted.recv().await.map_err(|_| issue(STALE, en))
}

#[derive(Deserialize)]
struct Material {
    #[serde(default)]
    text: String,
    #[serde(default, rename = "filePaths")]
    paths: Vec<String>,
    #[serde(default)]
    title: String,
    source: Option<String>,
    ocr: Option<String>,
    #[serde(rename = "imageID")]
    image: Option<String>,
    #[serde(rename = "originalID")]
    original: Option<String>,
    #[serde(default)]
    attachments: Vec<String>,
}

impl Library {
    pub(crate) fn copy_id(&self, card: &Card) -> Option<Uuid> {
        self.state
            .borrow()
            .copy_for(Uuid::from_bytes_ref(&card.key))
            .map(|copy| copy.event)
            .or_else(|| card.timeline_key().1.parse().ok())
    }

    pub(crate) fn selected_copy(&self, id: &Uuid) -> Option<CopyRef> {
        let nav = self.state.borrow();
        let copy = nav.copy_for(id)?;
        Some(CopyRef {
            id: *id,
            event: copy.event,
            date: DateBits(copy.date.0),
            app: copy.app.clone(),
            url: copy.url.clone(),
            format: copy.format.clone(),
        })
    }

    pub(crate) fn open_source(&self, card: &Card) -> Option<CopyRef> {
        let id = Uuid::from_bytes(card.key);
        if let Some(copy) = self.selected_copy(&id) {
            return Some(copy);
        }
        if !self.event_filter() {
            return None;
        }
        #[derive(Deserialize)]
        struct Date {
            date: f64,
        }
        let date: Date = serde_json::from_slice(card.payload.copy.as_deref()?).ok()?;
        let e = self.event(card)??;
        Some(CopyRef {
            id,
            event: e.id,
            date: DateBits(date.date.to_bits()),
            app: e.app,
            url: e.url,
            format: e.format,
        })
    }

    fn event(&self, card: &Card) -> Option<Option<Event>> {
        if card.kind != "clipboard" {
            return Some(None);
        }
        if let Some(e) = self
            .state
            .borrow()
            .copy_for(Uuid::from_bytes_ref(&card.key))
        {
            return Some(Some(Event {
                id: e.event,
                app: e.app.clone(),
                url: e.url.clone(),
                format: e.format.clone(),
            }));
        }
        card.payload
            .copy
            .as_deref()
            .map(serde_json::from_slice)
            .transpose()
            .ok()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Want {
    Copy,
    Plain,
    Pin,
    Edit,
    Sample,
    Export,
    Paths,
    Qr,
    Ai,
    Text,
    Preview,
}

impl Want {
    // Use the same rule when capturing a gesture and before dispatch. Two
    // copies of the same path list can refer to different file identities.
    fn uses_copy_event(self) -> bool {
        self != Self::Preview
    }
}

pub(super) struct Job {
    store: Arc<Live>,
    card: Arc<Card>,
    event: Option<Event>,
    note: Option<Arc<str>>,
    note_version: Option<i64>,
    draft_revision: Option<u64>,
    want: Want,
}

impl Job {
    pub(super) fn preview(store: Arc<Live>, card: Arc<Card>) -> Self {
        Self {
            store,
            card,
            event: None,
            note: None,
            note_version: None,
            draft_revision: None,
            want: Want::Preview,
        }
    }

    fn prepare(library: &Library, store: Arc<Live>, id: Uuid, want: Want) -> Option<Self> {
        let frame = library.frame()?;
        let card = frame.lookup(id)?.clone();
        if card.kind == "recording" || card.kind == "conversation" {
            return None;
        }
        let draft = library.drafts().note(id);
        match want {
            Want::Edit | Want::Sample | Want::Export if !card.picture => return None,
            Want::Paths if !card.files => return None,
            Want::Text if card.picture || card.files => return None,
            _ => {}
        }
        let event = if want.uses_copy_event() {
            library.event(&card)?
        } else {
            None
        };
        // A draft is independently usable even when its persisted baseline conflicts.
        let note_version = library.note_version(&card);
        let draft_revision = draft.as_ref().map(|n| n.revision);
        let note = draft.map(|d| d.text).or_else(|| library.saved_text(&card));
        Some(Self {
            store,
            card,
            event,
            note,
            note_version,
            draft_revision,
            want,
        })
    }

    fn selection(&self, reader: &crate::content::Reader) -> Result<crate::content::Selection, i32> {
        if self.draft_revision.is_some() {
            return self.draft_input(reader);
        }
        let version = self.note_version.unwrap_or(self.card.version);
        let reference = crate::content::ContentRef::new(
            Uuid::from_bytes(self.card.key),
            version.try_into().map_err(|_| STALE)?,
        )
        .map_err(|_| STALE)?;
        let event = self.event.as_ref().map(|e| e.id);
        if self.card.kind == "clipboard" {
            reader.history(reference, event)
        } else {
            reader.select(reference, event, None)
        }
        .map_err(|_| STALE)
    }

    fn draft_input(
        &self,
        reader: &crate::content::Reader,
    ) -> Result<crate::content::Selection, i32> {
        self.draft_revision.ok_or(STALE)?;
        reader
            .temporary(
                self.note.clone().ok_or(STALE)?,
                crate::content::Origin::Authored,
            )
            .map_err(|_| STALE)
    }

    fn load(&self) -> Result<Material, i32> {
        serde_json::from_slice(&self.card.payload.body).map_err(|_| INVALID)
    }

    fn check(&self, item: &Material, rich: bool) -> Result<Option<Vec<u8>>, i32> {
        if self.draft_revision.is_some() {
            return if self.note.is_some()
                && self.card.kind == "note"
                && self.event.is_none()
                && !rich
            {
                Ok(None)
            } else {
                Err(INVALID)
            };
        }
        if self.event.as_ref().and_then(|e| e.format.as_deref()) == Some("多项") {
            return Err(INVALID);
        }
        let source = Source {
            record: Uuid::from_bytes(self.card.key),
            digest: item.image.as_deref(),
            markup: self.card.payload.markup.as_deref(),
            ocr: (self.want == Want::Ai)
                .then_some(item.ocr.as_deref())
                .flatten(),
        };
        let intent = Intent {
            version: self.note_version.unwrap_or(self.card.version) as isize,
            original: item.original.clone(),
            attachments: item.attachments.clone(),
            event: self.event.clone(),
            rich,
        };
        let text = (self.card.kind == "note").then_some(self.note.as_deref().unwrap_or(&item.text));
        self.store
            .read(|db, _| source.validate(&db, Check::Delivery(&intent, text)))
    }

    /// A matching image digest does not imply a matching protection layer.
    /// The entry only carries the preview of its latest copy.
    fn image_markup(&self, digest: &str) -> Result<Option<Vec<u8>>, i32> {
        if self.card.kind != "clipboard" {
            return Ok(self.card.payload.markup.clone());
        }
        let event = self.event.as_ref().ok_or(STALE)?.id;
        self.store.read(|db, _| {
            if db.clipboard_owner(&event.to_string().to_ascii_uppercase())? != Some(self.card.key) {
                return Err(STALE);
            }
            let members = db.history_event(event)?;
            let [member] = members.as_slice() else {
                return Err(STALE);
            };
            let image = db.read_revision(*member)?.ok_or(STALE)?;
            if image.rendered.as_deref() != Some(digest) {
                return Err(STALE);
            }
            Ok(image.markup)
        })
    }

    fn bytes(&self, digest: &str) -> Result<Vec<u8>, i32> {
        self.store
            .read(|db, reserved| db.original_for_paste(self.store.root(), digest, reserved))?
            .ok_or(MISSING)
    }

    pub(super) fn preview_bytes(&self, original: bool) -> Result<Option<Vec<u8>>, i32> {
        let item = self.load()?;
        self.check(&item, false)?;
        if !original {
            return Ok(None);
        }
        self.available(&item)?;
        self.bytes(item.image.as_deref().ok_or(STALE)?).map(Some)
    }

    fn available(&self, item: &Material) -> Result<(), i32> {
        let digests: Vec<_> = item
            .attachments
            .iter()
            .chain(&item.original)
            .chain(&item.image)
            .map(String::as_str)
            .collect();
        if crate::images::access::volumes(&self.store, &digests, true)?.is_some() {
            return Err(MISSING);
        }
        Ok(())
    }

    pub(super) fn verify_preview(&self, original: bool) -> Result<(), i32> {
        let item = self.load()?;
        self.check(&item, false)?;
        if original {
            self.available(&item)?;
        }
        Ok(())
    }

    async fn ask(self, selection: Option<Selection>, en: bool) -> Result<(), String> {
        let runtime = crate::workspace::jobs::runtime().ok_or_else(|| issue(INVALID, en))?;
        let reader = DesktopWorkspace::application()
            .ok_or_else(|| issue(STALE, en))?
            .tasks
            .reader()
            .map_err(|err| err.message(en))?;
        let (job, input) = runtime
            .spawn_blocking(move || {
                let input = self.chat(&reader, en);
                (self, input)
            })
            .await
            .map_err(|_| issue(INVALID, en))?;
        let input = input.map_err(|code| issue(code, en))?;
        let stale = || issue(STALE, en);
        let app = DesktopWorkspace::application().ok_or_else(stale)?;
        if !app
            .store()
            .is_some_and(|live| Arc::ptr_eq(&job.store, &live))
            || !job.is_current(&app.library, selection.is_some())
        {
            return Err(stale());
        }
        let (template, arguments) = if let Some(selected) = selection {
            let changed = || {
                if en {
                    "The action changed. Select it again."
                } else {
                    "后续操作已更改，请重新选择。"
                }
                .to_owned()
            };
            let args = app
                .editor()
                .invocation(false, &selected)
                .ok_or_else(changed)?
                .plan(false, en)
                .map_err(|error| match error {
                    crate::follow_up::Failure::Invalid(message) => message,
                    _ => changed(),
                })?;
            (Some(selected.id), args)
        } else {
            (None, None)
        };
        present(&app, input, template, arguments, en, move |owner| {
            job.is_current(&owner.library, template.is_some())
        })
        .await
    }

    fn is_current(&self, library: &Library, require_active: bool) -> bool {
        let id = Uuid::from_bytes(self.card.key);
        if let Some(revision) = self.draft_revision {
            return library.drafts().note(id).is_some_and(|draft| {
                draft.revision == revision && Some(draft.text.as_ref()) == self.note.as_deref()
            }) && (!require_active
                || library
                    .active_card()
                    .is_some_and(|c| c.key == self.card.key));
        }
        let Some(frame) = library.frame() else {
            return false;
        };
        let Some(card) = frame.lookup(id) else {
            return false;
        };
        card.version == self.card.version
            && (!self.want.uses_copy_event() || library.event(card).as_ref() == Some(&self.event))
            && (!card.picture || self.card.same_picture(card))
            && (card.kind != "note"
                || (library.drafts().note(id).is_none()
                    && library.note_version(card) == self.note_version
                    && library.saved_text(card) == self.note))
            && (!require_active
                || library
                    .active_card()
                    .is_some_and(|item| item.key == card.key))
    }

    fn chat(&self, reader: &crate::content::Reader, en: bool) -> Result<LibraryInput, i32> {
        use crate::ai::session::Origin;
        if self.draft_revision.is_some() {
            return LibraryInput::selected(self.selection(reader)?, Origin::Library).ok_or(STALE);
        }
        let item = self.load()?;
        self.check(&item, false)?;
        if !item.paths.is_empty() {
            return Err(FILES);
        }
        let selected = self.selection(reader)?;
        let member = selected.single().ok_or(STALE)?;
        if let Some(digest) = item.image.as_ref() {
            if member.asset().map(|a| &a.digest) != Some(digest) {
                return Err(STALE);
            }
        } else if member.text() != Some(self.note.as_deref().unwrap_or(&item.text)) {
            return Err(STALE);
        }
        // The card validates the gesture and supplies the display title. Only
        // the exact member supplies content, origin fields and protection.
        let mut input = LibraryInput::selected(selected, Origin::Library).ok_or(STALE)?;
        if let [row] = input.rows.as_mut_slice() {
            row.title = match &self.card.title {
                Title::Text(title) => title.clone(),
                _ if item.title.is_empty() => if en { "Image" } else { "图片" }.to_owned(),
                _ => item.title,
            };
            input.source = row.link.clone();
        }
        Ok(input)
    }

    fn pin_body(&self) -> Result<PinInput, i32> {
        let item = self.load()?;
        self.check(&item, false)?;
        if let Some(digest) = item.image.as_deref() {
            self.available(&item)?;
            let composite = self.bytes(digest)?.into();
            let base = item
                .original
                .as_deref()
                .filter(|original| *original != digest)
                .map(|original| self.bytes(original).map(Arc::from))
                .transpose()?;
            self.check(&item, false)?;
            return Ok(PinInput::Pixels(
                composite,
                base,
                self.image_markup(digest)?.map(Arc::from),
            ));
        }
        if self.card.picture || self.want == Want::Sample {
            return Err(STALE);
        }
        Ok(PinInput::Text(
            self.note.clone().unwrap_or_else(|| item.text.into()),
        ))
    }
}

#[cfg(test)]
mod tests {
    mod import_chat;
    use super::*;
    use crate::{
        images::publication::Render,
        input::archive::{Content, Details},
        library::new_record_id,
        pages::catalog::Payload,
    };

    fn card(store: &Live, id: &str) -> Arc<Card> {
        store
            .read(|db, _| {
                let mut result = None;
                db.browse(&[id.to_string()], false, |_, row| {
                    let material: Material = serde_json::from_slice(row.body).unwrap();
                    let data: serde_json::Value = serde_json::from_slice(row.body).unwrap();
                    result = Some(Arc::new(Card {
                        key: Uuid::parse_str(id).unwrap().into_bytes(),
                        id: id.into(),
                        kind: data["kind"].as_str().unwrap().into(),
                        title: Title::Image,
                        subtitle: String::new(),
                        favorite: false,
                        version: data["version"].as_i64().unwrap(),
                        picture: material.image.is_some(),
                        files: false,
                        offline: false,
                        video: false,
                        day: String::new(),
                        time: String::new(),
                        thumbnail: None,
                        payload: {
                            let mut data = Payload::default();
                            data.body = row.body.to_vec();
                            data.markup = row.markup.map(<[u8]>::to_vec);
                            data
                        },
                    }));
                    Ok(())
                })?;
                Ok(result.unwrap())
            })
            .unwrap()
    }

    fn show_clipboard(store: &Arc<Live>, id: Uuid) -> (DesktopWorkspace, std::rc::Rc<Library>) {
        use andthen_core::browse::navigation::{Mode, Section};
        let desktop = DesktopWorkspace::isolated(store.clone());
        let library = DesktopWorkspace::library().unwrap();
        library.local_dates(|_| Default::default(), |_, _| 20261221.);
        library.visit(Section::Clipboard, Some(id));
        let page = library
            .request_page(store.clone(), Mode::Refresh, false)
            .unwrap()
            .unwrap();
        assert!(
            library
                .accept_page(page.recv_blocking().unwrap())
                .unwrap()
                .accepted
        );
        (desktop, library)
    }

    #[test]
    fn processing_uses_only_the_exact_visible_utf8_fragment() {
        use crate::workspace::tasks::Error;
        let root = std::env::temp_dir().join(new_record_id());
        {
            let store = Live::open(&root, false, 1 << 20).unwrap();
            let text = "first\n第二项\nlast";
            let id = Content {
                text,
                ..Default::default()
            }
            .publish(&store)
            .unwrap();
            let (_desktop, library) = show_clipboard(&store, id.parse().unwrap());
            let source = ActiveSource::selected_text(&library).unwrap();
            let resolve = |range, version, shown: &str| {
                source
                    .selection_job(Some(range), Some((version, shown.into())))
                    .unwrap()()
            };
            let version = source.version;
            let selected = resolve(6..15, version, text).unwrap();
            assert_eq!(selected.single().unwrap().text(), Some("第二项"));
            assert!(matches!(
                resolve(6..15, version + 1, text),
                Err(Error::Stale)
            ));
            assert!(matches!(
                resolve(6..15, version, "first\n第三项\nlast"),
                Err(Error::Stale)
            ));
            assert!(resolve(7..15, version, text).is_err());
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn copy_paths_resolves_the_chosen_event_and_rejects_a_late_event_switch() {
        let root = std::env::temp_dir().join(new_record_id());
        {
            let store = Live::open(&root, false, 1 << 20).unwrap();
            let path = root.join("example.txt");
            let content = Content {
                details: Details {
                    files: vec![path.to_str().unwrap().into()],
                    ..Default::default()
                },
                ..Default::default()
            };
            let first = new_record_id();
            let second = new_record_id();
            std::fs::write(&path, "first").unwrap();
            let id = content.save(&store, first.clone(), 1_000_000_000.).unwrap();
            std::fs::rename(&path, root.join("old.txt")).unwrap();
            std::fs::write(&path, "second").unwrap();
            assert_eq!(content.save(&store, second, 1_000_000_001.).unwrap(), id);

            let id = Uuid::parse_str(&id).unwrap();
            let (_desktop, library) = show_clipboard(&store, id);
            let load = || {
                TextJob::plan(id, &crate::BrowserEffect::CopyPaths, false)
                    .unwrap()
                    .unwrap()
                    .load()
                    .unwrap()
            };
            drop(load());
            library.choose_event(
                id,
                Some(CopyRef {
                    id,
                    event: first.parse().unwrap(),
                    date: DateBits((1_000_000_000_f64 - 978_307_200.).to_bits()),
                    app: None,
                    url: None,
                    format: Some("文件".into()),
                }),
            );
            drop(load());
            let job = Job::prepare(&library, store, id, Want::Paths).unwrap();
            assert_eq!(
                job.event.as_ref().unwrap().id,
                first.parse::<Uuid>().unwrap()
            );
            assert!(job.is_current(&library, false));
            library.choose_event(id, None);
            assert!(!job.is_current(&library, false));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn explicit_copy_uses_one_event_and_never_leaks_provenance_or_rich_bytes_to_plain_delivery() {
        let root = std::env::temp_dir().join(new_record_id());
        let store = Live::open(&root, false, 1 << 20).unwrap();
        let first = new_record_id();
        let second = new_record_id();
        let id = Content {
            text: "秋天",
            rich: Some(b"RTF"),
            details: Details {
                source: Some("mail".into()),
                url: Some("local".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .save(&store, first.clone(), 1_000_000_000.)
        .unwrap();
        assert_eq!(
            id,
            Content {
                text: "秋天",
                ..Default::default()
            }
            .save(&store, second.clone(), 1_000_000_001.)
            .unwrap()
        );
        let mut job = Job {
            store: store.clone(),
            card: card(&store, &id),
            note: None,
            note_version: None,
            draft_revision: None,
            event: Some(Event {
                id: first.parse().unwrap(),
                app: Some("mail".into()),
                url: Some("local".into()),
                format: Some("原格式".into()),
            }),
            want: Want::Plain,
        };
        job.output()
            .map(|o| {
                assert!(o.app.is_none() && o.rich.is_none());
                assert!(o.log_copy);
                assert_eq!(o.text.as_deref(), Some("秋天"));
            })
            .unwrap();
        job.want = Want::Pin;
        assert!(matches!(job.pin_body(),Ok(PinInput::Text(body)) if &*body=="秋天"));
        assert_eq!(
            job.output()
                .map(|_| panic!("text pins must not reach the platform")),
            Err(STALE)
        );
        job.want = Want::Ai;
        let draft = job
            .chat(
                &crate::workspace::Application::new(store.clone())
                    .tasks
                    .reader()
                    .unwrap(),
                false,
            )
            .unwrap();
        assert_eq!(draft.text.as_deref(), Some("秋天"));
        assert_eq!(draft.app.as_deref(), Some("mail"));
        assert_eq!(draft.url.as_deref(), Some("local"));

        job.want = Want::Copy;
        assert_eq!(
            job.output().unwrap().rich.as_deref(),
            Some(b"RTF".as_slice())
        );
        job.event.as_mut().unwrap().id = second.parse().unwrap();
        assert_eq!(
            job.output()
                .map(|_| panic!("mixed events must be rejected")),
            Err(STALE)
        );
        job.event = Some(Event {
            id: second.parse().unwrap(),
            app: None,
            url: None,
            format: Some("纯文本".into()),
        });
        job.want = Want::Ai;
        let draft = job
            .chat(
                &crate::workspace::Application::new(store.clone())
                    .tasks
                    .reader()
                    .unwrap(),
                false,
            )
            .unwrap();
        assert_eq!(draft.text.as_deref(), Some("秋天"));
        assert!(draft.app.is_none() && draft.url.is_none());

        drop(job);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn imported_card_and_operation_panel_use_the_same_acquisition_for_ai() {
        use crate::input::incoming::Imported;
        let root = std::env::temp_dir().join(new_record_id());
        {
            let store = Live::open(&root, false, 1 << 20).unwrap();
            let app = crate::workspace::Application::new(store.clone());
            let reader = app.tasks.reader().unwrap();
            let grant = app.authorize_import(Uuid::new_v4()).unwrap();
            for (material, source, url) in [
                (
                    Imported::Text("captured".into()),
                    Some("Writer"),
                    Some("first"),
                ),
                (
                    Imported::Image {
                        pixels: crate::qr::Artwork::encode("card", 256).unwrap().into_png(),
                        protection: None,
                    },
                    Some("Camera"),
                    Some("second"),
                ),
                (Imported::Text("captured".into()), Some("Writer"), None),
                (
                    Imported::Image {
                        pixels: crate::qr::Artwork::encode("card", 256).unwrap().into_png(),
                        protection: None,
                    },
                    None,
                    Some("second"),
                ),
            ] {
                let event = Uuid::new_v4();
                let received = app
                    .begin_persistent_import(&grant, event)
                    .unwrap()
                    .read_at(
                        source.map(str::to_owned),
                        url.map(str::to_owned),
                        42,
                        || Ok(material),
                    )
                    .unwrap();
                let selection = received.selection(&app).unwrap();
                let id = selection
                    .single()
                    .unwrap()
                    .reference()
                    .id()
                    .to_string()
                    .to_uppercase();
                let mut job = Job::preview(store.clone(), card(&store, &id));
                job.want = Want::Ai;
                let input = job.chat(&reader, false).unwrap();
                let panel =
                    LibraryInput::selected(selection, crate::ai::session::Origin::Library).unwrap();
                assert_eq!(input.app.as_deref(), source);
                assert_eq!(input.url.as_deref(), url);
                assert_eq!(input.app, panel.app);
                assert_eq!(input.url, panel.url);
                assert_eq!(input.text, panel.text);
                if let [row] = input.rows.as_slice() {
                    assert_eq!(row.fields.app, input.app);
                    assert_eq!(row.fields.url, input.url);
                    assert_eq!(row.fields.position, Some(0));
                    assert_eq!(row.id, panel.rows[0].id);
                } else {
                    assert_eq!(
                        input.selection.unwrap().single().unwrap().event(),
                        Some(event)
                    );
                }
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ocr_chat_uses_only_verified_text_and_rejects_an_updated_recognition() {
        use crate::{
            content::{Availability, Representation, Retention},
            input::output::{Receipt, Write},
            workspace::tasks::Error,
        };
        use andthen_core::browse::navigation::{Mode, Section};
        let root = std::env::temp_dir().join(new_record_id());
        let store = Live::open(&root, false, 1 << 20).unwrap();
        let id = new_record_id();
        Render::import(
            id.clone(),
            "参考.png".into(),
            "4×3".into(),
            b"image",
            b"thumbnail",
        )
        .publish(&store)
        .unwrap();
        let set_text = |text: &str| {
            store
                .write(|db| {
                    db.edit_inspector(&id, |body| {
                        let mut item: serde_json::Value = serde_json::from_slice(body).unwrap();
                        item["ocr"] = serde_json::json!(text);
                        Ok(serde_json::to_vec(&item).unwrap())
                    })
                })
                .unwrap()
        };
        const TEXT: &str = "前甲乙　后";
        set_text(TEXT);
        {
            let _desktop = DesktopWorkspace::isolated(store.clone());
            let app = DesktopWorkspace::application().unwrap();
            let library = &app.library;
            library.local_dates(|_| Default::default(), |_, _| 20261221.);
            library.visit(Section::Images, Some(id.parse().unwrap()));
            let page = library
                .request_page(store.clone(), Mode::Refresh, false)
                .unwrap()
                .unwrap();
            assert!(
                library
                    .accept_page(page.recv_blocking().unwrap())
                    .unwrap()
                    .accepted
            );
            let source = ActiveSource::freeze().unwrap();
            let prepare = |range| source.ocr_job(TEXT.into(), range).unwrap();
            let full = prepare(None)().unwrap();
            let original = full.single().unwrap();
            assert_eq!(original.text(), Some(TEXT));
            assert_eq!(original.reference().id(), id.parse::<Uuid>().unwrap());
            assert!(!original.supports(Representation::RenderedImage));
            let volume = root.join("Images-0001.sqlite");
            let away = root.join("detached.sqlite");
            std::fs::rename(&volume, &away).unwrap();
            let detached = source.selection_job(None, None).unwrap()().unwrap();
            assert_eq!(
                detached.single().unwrap().availability(),
                Availability::Offline
            );
            let selected = prepare(Some(3..9))().unwrap();
            let pair = selected.single().unwrap();
            assert_eq!(pair.text(), Some("甲乙"));
            assert_eq!(pair.ocr_revision(), original.ocr_revision());
            let last = pair.clone().fragment(3..6).unwrap();
            assert_eq!(last.range(), Some(6..9));
            assert_eq!(last.retention(), Retention::Session);
            assert_eq!(last.ocr(), Some("乙"));
            let leaf = prepare(Some(6..9))().unwrap();
            let mut writes = 0;
            let receipt =
                crate::workspace::jobs::runtime()
                    .unwrap()
                    .block_on(app.copy_selected_text(&leaf, |text| {
                        writes += 1;
                        assert_eq!(text, "乙");
                        Write::Published {
                            generation: 41,
                            application: None,
                        }
                    }));
            assert!(matches!(receipt, Receipt::Copied));
            assert_eq!(writes, 1);
            std::fs::rename(&away, &volume).unwrap();
            let input =
                LibraryInput::selected(last.into(), crate::ai::session::Origin::Ocr).unwrap();
            assert!(input.rows.is_empty() && input.origin == crate::ai::session::Origin::Ocr);
            assert_eq!(input.text.as_deref(), Some("乙"));
            assert_eq!(input.ocr.as_deref(), Some("乙"));
            assert!(input.app.is_none() && input.url.is_none());
            assert_eq!(
                input.selection.unwrap().single().unwrap().reference(),
                original.reference()
            );
            assert_eq!(
                prepare(Some(9..12))().unwrap().single().unwrap().ocr(),
                Some("　")
            );
            assert!(prepare(Some(7..9))().is_err());
            let expired = prepare(None);
            app.tasks.set_recognition_allowed(false).unwrap();
            app.tasks.set_recognition_allowed(true).unwrap();
            assert!(matches!(expired(), Err(Error::Denied)));
            let changed = prepare(Some(6..9));
            set_text("新文字");
            assert!(matches!(changed(), Err(Error::Stale)));
        }
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gallery_and_editor_read_a_live_original_and_reject_late_revision_changes() {
        let root = std::env::temp_dir().join(new_record_id());
        let store = Live::open(&root, false, 1 << 20).unwrap();
        let id = new_record_id();
        Render::import(
            id.clone(),
            "导入.png".into(),
            "4×3".into(),
            b"image",
            b"thumbnail",
        )
        .publish(&store)
        .unwrap();
        let mut job = Job::preview(store.clone(), card(&store, &id));
        assert_eq!(job.preview_bytes(true).unwrap().unwrap(), b"image");
        job.want = Want::Ai;
        let draft = job
            .chat(
                &crate::workspace::Application::new(store.clone())
                    .tasks
                    .reader()
                    .unwrap(),
                false,
            )
            .unwrap();
        assert_eq!(draft.rows.len(), 1);
        assert_eq!(draft.rows[0].link.record.as_ref(), Some(&id));
        assert_eq!(draft.rows[0].link.version, Some(job.card.version as isize));

        job.want = Want::Sample;
        assert!(matches!(job.pin_body(),Ok(PinInput::Pixels(p,None,None)) if p.as_ref()==b"image"));
        assert_eq!(
            job.output()
                .map(|_| panic!("image pin sent to native delivery")),
            Err(STALE)
        );
        job.want = Want::Edit;
        job.output()
            .map(|o| {
                assert!(o.edit_existing && o.text.is_none());
                assert_eq!(o.composite.len(), 5);
            })
            .unwrap();
        crate::images::publication::Render::import(
            id.clone(),
            "updated".into(),
            "4×3".into(),
            b"changed pixels",
            b"thumbnail",
        )
        .publish(&store)
        .unwrap();
        assert!(matches!(job.pin_body(), Err(STALE)));
        assert_eq!(job.verify_preview(true), Err(STALE));
        assert_eq!(job.preview_bytes(false), Err(STALE));
        assert_eq!(job.output().map(|_| panic!("superseded edit")), Err(STALE));
        drop(job);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
}
