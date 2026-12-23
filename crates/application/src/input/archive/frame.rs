//! Application and GPUI share immutable display state. The platform receives
//! only the identity and native resources selected for delivery.
use super::*;
use andthen_core::input::clipboard::history::{Focus, History};
use std::{
    collections::HashMap,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Deserialize, PartialEq)]
pub struct Moment {
    pub id: String,
    pub action: String,
    pub format: Option<String>,
    pub app: Option<String>,
    pub url: Option<String>,
    pub date: f64,
}

#[derive(Default)]
pub struct ClipboardFrame {
    pub(in crate::input::archive) complete: bool,
    pub(crate) session: u64,
    pub(crate) id: [u8; 16],
    pub(crate) version: i64,
    pub(crate) markup: Option<Vec<u8>>,
    pub(crate) ocr: Option<String>,
    pub metadata: Option<Vec<u8>>,
    rich: Option<Vec<u8>>,

    observed: std::sync::OnceLock<crate::content::Selection>,
    suggestion: std::sync::OnceLock<andthen_core::intelligence::Suggestion>,
    pub used: f64,
    pub created: f64,
    pub ephemeral: bool,
    pub(in crate::input) transient: Option<crate::input::bubbles::Transient>,
    url: Option<String>,
    pub text: String,
    pub favorite: bool,
    pub pinned: bool,
    pub image: Option<String>,
    pub files: Vec<String>,
    pub source: Option<String>,
    pub dimensions: Option<String>,
    pub thumbnail: Option<Vec<u8>>,
    pub events: Vec<Moment>,
    pub event_total: usize,
    pub event_offset: usize,
    pub selected: Option<usize>,
}
static FRAMES: LazyLock<Mutex<HashMap<u64, Arc<ClipboardFrame>>>> = LazyLock::new(Default::default);

impl ClipboardFrame {
    pub(in crate::input) fn peek(
        session: u64,
        source: crate::input::bubbles::Transient,
        text: String,
        app: Option<String>,
        url: Option<String>,
        files: Vec<String>,
        thumbnail: Option<Vec<u8>>,
    ) -> u64 {
        Arc::new(Self {
            session,
            text,
            source: app,
            url,
            files,
            ephemeral: true,
            complete: true,
            transient: Some(source),
            image: thumbnail.as_ref().map(|_| String::new()),
            thumbnail,
            ..Default::default()
        })
        .retain()
    }
    pub(in crate::input) fn descriptor(&self) -> Result<Entry> {
        let event = self
            .choice()
            .map(|m| Uuid::parse_str(&m.id))
            .transpose()
            .map_err(|_| INVALID)?;
        Ok(Entry {
            id: self.id,
            version: self.version,
            event: event.unwrap_or_default().into_bytes(),
            has_event: event.is_some(),
            plain: false,
            original: self.original(),
        })
    }
    pub(in crate::input) fn original(&self) -> bool {
        self.rich.is_some() || self.choice().and_then(|v| v.format.as_deref()) == Some("原格式")
    }
    pub(in crate::input) fn bind_preview(self: &Arc<Self>, book: &mut History) -> u64 {
        let token = self.retain();
        self.focus_preview(book, token);
        token
    }

    // A library revision fixes the payload. Timeline, OCR, and display
    // metadata can change independently of that revision.
    pub(in crate::input) fn unchanged_preview(&self, token: u64) -> bool {
        Self::get(token).is_some_and(|old| {
            self.complete
                && old.complete
                && !self.ephemeral
                && !old.ephemeral
                && self.session == old.session
                && self.id == old.id
                && self.version == old.version
                && self.used == old.used
                && self.created == old.created
                && self.favorite == old.favorite
                && self.pinned == old.pinned
                && self.event_total == old.event_total
                && self.event_offset == old.event_offset
                && self.selected == old.selected
                && self.events == old.events
                && self.ocr == old.ocr
                && self.markup == old.markup
                && self.metadata == old.metadata
                && self.source == old.source
                && self.rich == old.rich
                && self.image == old.image
                && self.thumbnail == old.thumbnail
                && old.observed.get().is_none_or(|input| input.valid())
        })
    }

    pub(in crate::input) fn focus_preview(&self, book: &mut History, token: u64) {
        book.bind(Some(Focus {
            session: self.session,
            frame: token,
            id: self.id,
            version: self.version,
            used: self.used,
            favorite: self.favorite,
            pinned: self.pinned,
            events: self.event_total as i64,
        }));
    }
    pub(in crate::input) fn retire(token: u64) {
        let retired = FRAMES
            .lock()
            .ok()
            .and_then(|mut table| table.remove(&token));
        drop(retired);
    }
    pub(in crate::input) fn bubble(
        session: u64,
        source: crate::input::bubbles::Transient,
        text: String,
        app: Option<String>,
        url: Option<String>,
        files: Vec<String>,
        image: bool,
    ) -> Option<u64> {
        if text.is_empty() && !image && files.is_empty() {
            return None;
        }
        let frame = Arc::new(Self {
            session,
            source: app,
            url,
            text,
            files,
            ephemeral: true,
            complete: true,
            transient: Some(source),
            image: image.then(String::new),
            ..Default::default()
        });
        frame.live()?;
        Some(frame.retain())
    }
    pub(in crate::input) fn bubble_valid(&self) -> bool {
        self.transient
            .as_ref()
            .is_none_or(|t| t.current(&self.text))
    }
    pub(in crate::input) fn source_url(&self) -> Option<String> {
        self.url.clone()
    }
    pub(in crate::input) fn retain(self: &Arc<Self>) -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let token = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("frame generation overflow");
        FRAMES.lock().unwrap().insert(token, self.clone());
        token
    }
    pub fn get(token: u64) -> Option<Arc<Self>> {
        FRAMES.lock().ok()?.get(&token).cloned()
    }
    pub fn is_current(token: u64) -> bool {
        Self::get(token).is_some_and(|frame| {
            frame.complete
                && frame.live().is_some()
                && frame
                    .transient
                    .as_ref()
                    .is_none_or(|t| !t.peek || crate::input::bubbles::andthen_peek_selected(token))
                && frame.bubble_valid()
                && Self::get(token).is_some_and(|again| Arc::ptr_eq(&frame, &again))
        })
    }
    /// Freeze the exact observed frame on the event loop. Only owned data
    /// crosses to the worker. No read of the current system clipboard.
    pub fn selection_job(
        token: u64,
    ) -> std::result::Result<
        impl FnOnce() -> std::result::Result<crate::content::Selection, crate::workspace::tasks::Error>
        + Send,
        crate::workspace::tasks::Error,
    > {
        use crate::{workspace::DesktopWorkspace, workspace::tasks::Error};
        let frame = Self::get(token).ok_or(Error::Stale)?;
        if !Self::is_current(token) {
            return Err(Error::Stale);
        }
        let app = DesktopWorkspace::application().ok_or(Error::Retired)?;
        frame.read_selection(&app)
    }
    // One observation owns one immutable session selection across shortcuts,
    // the full panel and repeated visits to this member of a quick-look group.
    fn read_selection(
        self: &Arc<Self>,
        app: &crate::workspace::Application,
    ) -> std::result::Result<
        impl FnOnce() -> std::result::Result<crate::content::Selection, crate::workspace::tasks::Error>
        + Send
        + 'static
        + use<>,
        crate::workspace::tasks::Error,
    > {
        use crate::{
            content::{ContentRef, Occurrence, Origin},
            workspace::tasks::Error,
        };
        let frame = self.clone();
        let reader = app.tasks.reader()?;
        let mut cached = self.observed.get().cloned();
        let mut snapshot = None;
        if self.ephemeral && cached.is_none() {
            if let Some(t) = self.transient.as_ref().filter(|t| t.peek || t.special) {
                let event = Occurrence {
                    id: Uuid::from_bytes(t.event.id),
                    reference: ContentRef::session(Uuid::new_v4())?,
                    app: self.source.clone(),
                    url: self.url.clone(),
                    timestamp_ms: ((t.event.stamp + super::super::REFERENCE) * 1000.).round()
                        as i64,
                };
                snapshot = Some((
                    t.frozen().ok_or(Error::Stale)?,
                    t.grant().ok_or(Error::Denied)?,
                    event,
                    t.member,
                ));
            } else {
                cached = Some(app.tasks.observed_text(
                    self.text.as_str(),
                    Origin::Selection,
                    self.source.clone(),
                    self.url.clone(),
                )?);
            }
        }
        Ok(move || {
            reader.check()?;
            if frame.ephemeral {
                let input = match snapshot {
                    Some((material, grant, event, member)) => {
                        reader.preview_at(material, &[grant], event, member)?
                    }
                    None => cached.ok_or(Error::Stale)?,
                };
                return Ok(frame.observed.get_or_init(|| input).clone());
            }
            let event = frame
                .choice()
                .map(|e| Uuid::parse_str(&e.id))
                .transpose()
                .map_err(|_| Error::Invalid)?;
            let reference = ContentRef::new(
                Uuid::from_bytes(frame.id),
                frame.version.try_into().map_err(|_| Error::Invalid)?,
            )?;
            reader.history(reference, event)
        })
    }
    pub fn suggestion(&self) -> &andthen_core::intelligence::Suggestion {
        self.suggestion
            .get_or_init(|| andthen_core::intelligence::suggest(&self.text))
    }
    pub fn rich_formats(&self) -> Option<plist::Dictionary> {
        let data = self.rich.as_deref()?;
        plist::Value::from_reader(std::io::Cursor::new(data))
            .ok()?
            .into_dictionary()
    }

    pub fn choice(&self) -> Option<&Moment> {
        self.events.get(self.selected?)
    }
}
impl ClipboardFrame {
    pub(crate) fn source(&self) -> crate::follow_up::Source<'_> {
        crate::follow_up::Source {
            record: Uuid::from_bytes(self.id),
            digest: self.image.as_deref(),
            markup: self.markup.as_deref(),
            ocr: self.ocr.as_deref(),
        }
    }
    pub(in crate::input::archive) fn live(&self) -> Option<Arc<Live>> {
        let store = crate::workspace::CatalogSession::resolve(self.session)?;
        Arc::ptr_eq(&store, &crate::workspace::DesktopWorkspace::store()?).then_some(store)
    }
    pub(in crate::input) fn grouped(&self) -> bool {
        self.choice().and_then(|e| e.format.as_deref()) == Some("多项")
    }
    pub(crate) fn current_text(&self) -> Option<&str> {
        (self.files.is_empty() && self.image.is_none() && self.current_single())
            .then_some(self.text.as_str())
    }
    pub(crate) fn selected_text(
        self: &Arc<Self>,
        app: &crate::workspace::Application,
    ) -> Option<crate::content::Selection> {
        if !self.complete || self.grouped() || self.image.is_some() || !self.files.is_empty() {
            return None;
        }
        let store = self.live()?;
        if !app.store().is_some_and(|db| Arc::ptr_eq(&store, &db)) {
            return None;
        }
        let selected = self.read_selection(app).ok()?().ok()?;
        (selected.single()?.text() == Some(self.text.as_str())).then_some(selected)
    }

    pub(crate) fn stage(self: &Arc<Self>, en: bool) -> Option<Uuid> {
        use crate::ai::{
            delivery::{Attachment, Link, Material},
            session::{LibraryInput, Origin},
        };
        if !self.complete || self.grouped() {
            return None;
        }
        let store = self.live()?;
        let workspace = crate::workspace::DesktopWorkspace::application()?;
        let app = &workspace.conversations;
        let mut input = LibraryInput {
            origin: Origin::Clipboard,
            app: self
                .choice()
                .map_or_else(|| self.source.clone(), |v| v.app.clone()),
            url: self
                .choice()
                .map_or_else(|| self.url.clone(), |v| v.url.clone()),
            ..Default::default()
        };
        if let Some(source) = &self.transient {
            if !source.peek {
                input.origin = Origin::Native(
                    if source.special {
                        "专用复制"
                    } else {
                        "划词"
                    }
                    .into(),
                );
            }
            if self.image.is_some() {
                let doc = source.document()?;
                input.append(vec![doc.title(en)]);
                return Some(app.stage_document(input, Some(doc)));
            }
        }
        let key = Uuid::from_bytes(self.id).to_string().to_ascii_uppercase();
        if let Some(digest) = &self.image {
            use crate::content::ContentRef;
            let source = self.source();
            let owner =
                ContentRef::new(Uuid::from_bytes(self.id), self.version.try_into().ok()?).ok()?;
            let event = self
                .choice()
                .map(|e| Uuid::parse_str(&e.id))
                .transpose()
                .ok()?;
            store
                .read(|db, _| {
                    source.validate(
                        &db,
                        crate::commands::source::Check::FollowUp(
                            owner
                                .version()
                                .ok_or(INVALID)?
                                .try_into()
                                .map_err(|_| INVALID)?,
                        ),
                    )?;
                    Ok(())
                })
                .ok()?;
            let selection = workspace.tasks.reader().ok()?.history(owner, event).ok()?;
            let image = selection.single()?;
            if image.asset()?.digest != *digest {
                return None;
            }
            input.source = Link {
                record: Some(key),
                version: Some(image.reference().version()?.try_into().ok()?),
            };
            input.ocr = self.ocr.clone();
            input.rows.push(Material {
                title: if en { "Image" } else { "图片" }.into(),
                id: Some(digest.clone()),
                inline: false,
                link: input.source.clone(),
                fields: crate::ai::delivery::ImageFields {
                    position: Some(0),
                    ..Default::default()
                },
                attachment: Some(Attachment::Selected(Box::new(image.clone()))),
            });
        } else {
            input.selection = Some(self.selected_text(&workspace)?);
            input.text = Some(self.text.clone());
        }
        Some(app.stage(input))
    }
}

impl ClipboardFrame {
    /// A Vision reader may outlive the history strip. Validate against the
    /// same source and exclusion layer even after its transient token retires.
    pub(in crate::input::archive) fn validate_pixels(
        &self,
        db: &andthen_storage::documents::Catalog<'_>,
        item: &crate::content::Selected,
    ) -> Result<()> {
        let event = &self.choice().ok_or(INVALID)?.id;
        let id = Uuid::parse_str(event).map_err(|_| INVALID)?;
        if !item.valid()
            || item.member() != Some(0)
            || item.event() != Some(id)
            || item
                .asset()
                .is_none_or(|asset| Some(&asset.digest) != self.image.as_ref())
            || db.clipboard_owner(event)? != Some(self.id)
            || db.history_event(id)?.as_slice() != [item.reference()]
        {
            return Err(INVALID);
        }
        // The row projects the latest copy, which can have the same pixels
        // and a different seal. A retry belongs to this immutable member.
        let revision = db.read_revision(item.reference())?.ok_or(INVALID)?;
        if revision.rendered != self.image || revision.markup != self.markup {
            return Err(INVALID);
        }
        Ok(())
    }

    pub(crate) fn pixels_current(&self, selection: &crate::content::Selection) -> bool {
        self.live()
            .zip(selection.single())
            .is_some_and(|(store, item)| {
                store.read(|db, _| self.validate_pixels(&db, item)).is_ok()
            })
    }
}

impl Output {
    pub(super) fn project(self, session: u64, complete: bool) -> Arc<ClipboardFrame> {
        Arc::new(ClipboardFrame {
            complete,
            session,
            id: self.id,
            version: self.version,
            ocr: self.ocr,
            markup: self.markup,
            rich: self.rich,
            metadata: self.metadata,
            text: self.text,
            observed: Default::default(),
            suggestion: Default::default(),
            created: self.created + super::super::REFERENCE,
            used: self.used,
            ephemeral: false,
            transient: None,
            url: None,
            favorite: self.favorite,
            pinned: self.pinned.is_some(),
            image: self.digest,
            files: self.files,
            source: self.source,
            dimensions: self.dimensions,
            thumbnail: self.thumbnail,
            event_total: self.total,
            event_offset: self.offset,
            events: self.events,
            selected: self.chosen,
        })
    }

    pub(super) fn descriptor(&self) -> Result<Entry> {
        let chosen = self.chosen.and_then(|i| self.events.get(i));
        let event = chosen
            .map(|v| Uuid::parse_str(&v.id).map(|id| id.into_bytes()))
            .transpose()
            .map_err(|_| INVALID)?;
        Ok(Entry {
            id: self.id,
            event: event.unwrap_or_default(),
            version: self.version,
            has_event: event.is_some(),
            plain: false,
            original: self.missing
                || self.rich.is_some()
                || chosen.and_then(|e| e.format.as_deref()) == Some("原格式"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selected_copy_and_full_text_stay_in_rust_and_expire_with_the_library() {
        use crate::{
            input::archive::{Content, Details, tests::setup},
            workspace::{CatalogSession, DesktopWorkspace},
        };
        let (_folder, store) = setup();
        let catalog = CatalogSession::new(store.clone());
        let desktop = DesktopWorkspace::isolated(store.clone());
        let original = "多字节文字".repeat(1400);
        let copy = |name: &str, event: String, stamp: f64| {
            Content {
                text: &original,
                details: Details {
                    source: Some(name.into()),
                    ..Default::default()
                },
                ..Default::default()
            }
            .save(&store, event, stamp)
            .unwrap()
        };
        let first = crate::library::new_record_id();
        let owner = copy("旧来源", first.clone(), 100.);
        assert_eq!(copy("新来源", crate::library::new_record_id(), 101.), owner);
        let entry = Entry {
            id: Uuid::parse_str(&owner).unwrap().into_bytes(),
            version: 1,
            event: Uuid::parse_str(&first).unwrap().into_bytes(),
            has_event: true,
            plain: false,
            original: false,
        };
        let (actual, preview) = display(catalog.token(), &[entry], true)
            .unwrap()
            .pop()
            .unwrap();
        assert!(actual.has_event);
        assert_eq!(actual.event, entry.event);
        assert!(preview.rich.is_none() && preview.files.is_empty() && preview.image.is_none());
        let token = preview.retain();
        drop(preview);
        let frame = ClipboardFrame::get(token).unwrap();
        assert_eq!(frame.current_text(), Some(original.as_str()));
        assert_eq!(frame.events.len(), 2);
        assert_eq!(frame.choice().unwrap().app.as_deref(), Some("旧来源"));
        assert!(frame.stage(false).is_some());
        drop(desktop);
        assert!(frame.current_text().is_none() && frame.stage(true).is_none());
        ClipboardFrame::retire(token);
    }

    #[test]
    fn retrying_one_quick_note_resumes_its_existing_publication() {
        use crate::{
            input::QuickEffect, input::archive::tests::setup, workspace::CatalogSession,
            workspace::DesktopWorkspace, workspace::jobs, workspace::tasks::State,
        };
        let (folder, store) = setup();
        let catalog = CatalogSession::new(store.clone());
        let _desktop = DesktopWorkspace::isolated(store.clone());
        let app = DesktopWorkspace::application().unwrap();
        let token = Arc::new(ClipboardFrame {
            session: catalog.token(),
            complete: true,
            ephemeral: true,
            text: "快览临时笔记".into(),
            ..Default::default()
        })
        .retain();
        let frame = ClipboardFrame::get(token).unwrap();
        let command = frame.toolbar(token, false);
        let queue = jobs::bind();
        let save = || command.execute("note", "", true, |_| panic!("unexpected clipboard write"));
        let QuickEffect::Saving(denied) = save() else {
            panic!("not admitted")
        };
        assert!(matches!(save(), QuickEffect::Stale));
        app.tasks.set_library_writable(false).unwrap();
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        assert!(jobs::runtime().unwrap().block_on(denied.receipt()).is_err());
        assert!(app.tasks.pending().is_empty());
        app.tasks.set_library_writable(true).unwrap();
        let QuickEffect::Saving(original) = save() else {
            panic!("not admitted after regrant")
        };
        // Offline at publication, after admission. Unlike revocation before
        // processing, this retains a frozen note and an outstanding save.
        let offline = folder.0.with_extension("unmounted");
        std::fs::rename(&folder.0, &offline).unwrap();
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        std::fs::rename(&offline, &folder.0).unwrap();
        assert!(
            jobs::runtime()
                .unwrap()
                .block_on(original.receipt())
                .is_err()
        );
        let id = app
            .tasks
            .pending()
            .into_iter()
            .find_map(|item| item.execution())
            .unwrap();
        let QuickEffect::Saving(retry) = save() else {
            panic!("retry refused")
        };
        assert!(matches!(app.tasks.observe(id), Some(State::Running)));
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        let key = jobs::runtime().unwrap().block_on(retry.receipt()).unwrap();
        assert_eq!(
            jobs::runtime()
                .unwrap()
                .block_on(original.receipt())
                .unwrap(),
            key
        );
        assert!(app.tasks.pending().is_empty());
        ClipboardFrame::retire(token);
        jobs::shutdown();
    }

    #[test]
    fn quick_qr_requires_the_matching_first_frame_and_uses_the_final_pixels_for_recognition() {
        use crate::{
            input::QuickEffect, input::archive::tests::setup, operations::Builtin,
            operations::Devices, operations::OperationId, qr::Generation,
            workspace::CatalogSession, workspace::DesktopWorkspace, workspace::jobs,
            workspace::tasks::State,
        };
        let (_folder, store) = setup();
        let catalog = CatalogSession::new(store.clone());
        let _desktop = DesktopWorkspace::isolated(store);
        let app = DesktopWorkspace::application().unwrap();
        let token = Arc::new(ClipboardFrame {
            session: catalog.token(),
            complete: true,
            ephemeral: true,
            text: "快览文本".into(),
            ..Default::default()
        })
        .retain();
        let frame = ClipboardFrame::get(token).unwrap();
        let command = frame.toolbar(token, false);
        let quick = || {
            let QuickEffect::Qr(input) = command.execute("qr", "", false, |_| panic!("copy"))
            else {
                panic!()
            };
            let input = input().unwrap();
            assert_eq!(input.single().unwrap().text(), Some("快览文本"));
            input
        };
        let rt = jobs::runtime().unwrap();
        let _input = quick();
        let (denied, opening) = app.qr_target.reserve();
        drop(denied);
        assert!(!rt.block_on(opening.accepted()));
        assert!(command.current());
        let input = quick();
        let (late, old) = app.qr_target.reserve();
        let (mounted, current) = app.qr_target.reserve();
        late.first_frame();
        assert!(!rt.block_on(old.accepted()));
        assert!(command.current());
        mounted.first_frame();
        assert!(rt.block_on(current.accepted()));
        ClipboardFrame::retire(token);
        assert!(!command.current());
        let generated = rt
            .block_on(
                Generation::start(app.tasks.clone(), input, 512)
                    .unwrap()
                    .render(),
            )
            .unwrap();
        let expected = crate::qr::Artwork::encode("快览文本", 512)
            .unwrap()
            .into_png();
        assert_eq!(
            generated
                .image
                .single()
                .unwrap()
                .session_image()
                .unwrap()
                .pixels,
            expected
        );
        thread_local! {static EXPECTED: std::cell::RefCell<Option<Arc<[u8]>>>=const{std::cell::RefCell::new(None)};}
        EXPECTED.replace(Some(expected));
        let queue = jobs::bind();
        app.tasks.connect(Devices {
            video: None,
            clipboard_layout: crate::input::output::Layout::Mac,
            codes: Some(|pixels, seal, reply| {
                assert_eq!(EXPECTED.take().unwrap(), pixels);
                assert!(seal.is_none());
                reply(Ok(vec!["快览文本".into()]));
                Box::new(|| {})
            }),
            recognize: |_, _, _| panic!("OCR called for QR"),
            copy_intent: || panic!("copy"),
            write: |_, _, _| panic!("write"),
        });
        let choice = app
            .tasks
            .menu(&generated.image)
            .into_iter()
            .find(|c| c.offer.id == OperationId::Builtin(Builtin::ReadQr))
            .unwrap();
        let run = app
            .tasks
            .invoke(Uuid::new_v4(), &choice, Default::default())
            .unwrap();
        assert!(EXPECTED.with_borrow(|s| s.is_some()));
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        assert!(EXPECTED.take().is_none());
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        let State::Complete(decoded) = run.snapshot().unwrap().state else {
            panic!()
        };
        let next = decoded.select(&[0]).unwrap();
        assert_eq!(next.single().unwrap().text(), Some("快览文本"));
        assert!(!app.tasks.menu(&next).is_empty());
    }
    #[test]
    fn transient_page_uses_full_content_and_stale_menu_cannot_publish() {
        use crate::{
            input::{
                QuickEffect,
                archive::tests::setup,
                output::{Receipt, Write},
            },
            workspace::{CatalogSession, DesktopWorkspace},
        };
        let (_folder, store) = setup();
        let catalog = CatalogSession::new(store.clone());
        let _desktop = DesktopWorkspace::isolated(store);
        let body = "多行正文\n".repeat(512);
        let token = Arc::new(ClipboardFrame {
            session: catalog.token(),
            complete: true,
            ephemeral: true,
            text: body.clone(),
            ..Default::default()
        })
        .retain();
        let frame = ClipboardFrame::get(token).unwrap();
        assert!(frame.ephemeral);
        assert!(frame.live().is_some());
        let command = frame.toolbar(token, false);
        let forbidden = |_: &str| panic!("unexpected OS write");
        let QuickEffect::Qr(read) = command.execute("qr", "", true, forbidden) else {
            panic!()
        };
        assert_eq!(
            read().unwrap().single().unwrap().text(),
            Some(body.as_str())
        );
        assert!(matches!(
            command.execute("copy", "", true, |value| {
                assert_eq!(value, body);
                Write::Published {
                    generation: 42,
                    application: None,
                }
            }),
            QuickEffect::Copied(Receipt::Copied)
        ));
        ClipboardFrame::retire(token);
        assert!(matches!(
            command.execute("copy", "", true, forbidden),
            QuickEffect::Stale
        ));
        assert!(matches!(
            command.execute("chooseAI", "", true, forbidden),
            QuickEffect::Stale
        ));
    }

    #[test]
    fn history_card_releases_rendering_when_retired() {
        let output = Output {
            text: "正文".into(),
            thumbnail: Some(vec![1, 2, 3]),
            chosen: Some(0),
            events: vec![Moment {
                id: Uuid::new_v4().to_string(),
                action: "copy".into(),
                format: None,
                app: Some("chosen".into()),
                url: Some("source".into()),
                date: 10.,
            }],
            ..Default::default()
        };
        let card = output.project(0, false);
        assert!(card.descriptor().unwrap().has_event);
        assert!(
            card.rich.is_none()
                && card.files.is_empty()
                && card.image.is_none()
                && card.markup.is_none()
        );
        let token = card.retain();
        drop(card);
        let frame = ClipboardFrame::get(token).unwrap();
        assert_eq!(frame.text, "正文");
        assert_eq!(frame.choice().unwrap().app.as_deref(), Some("chosen"));
        assert_eq!(frame.thumbnail.as_deref(), Some([1, 2, 3].as_slice()));
        ClipboardFrame::retire(token);
        assert!(ClipboardFrame::get(token).is_none());
        assert_eq!(Arc::strong_count(&frame), 1);
    }
}
