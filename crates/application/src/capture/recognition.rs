//! A recognition window owns one immutable result. The native recognizer
//! delivers only redacted pixels and its raw UTF-8 observations. Never route
//! a menu selection by index without matching the result that produced it.
#[cfg(any(windows, test))]
pub mod composite;
pub mod observations;
pub mod search;
mod still;
use crate::{
    content::{Representation, Selection},
    delivery::Outcome,
    editor::menu::Projection,
    editor::pad,
    follow_up::Failure,
    images::vision,
    input::output::Write,
    pages::delivery::ActiveSource,
    workspace::Application,
    workspace::DesktopWorkspace,
    workspace::jobs,
    workspace::tasks::Error,
};
use andthen_core::Rect;
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    ops::Range,
    rc::{Rc, Weak},
    sync::Arc,
};
pub use still::Still;

/// A library readout follows the exact event chosen when the user requested
/// recognition. Updating the card after OCR may replace its display object.
pub struct LibraryImage {
    subject: Arc<vision::Subject>,
    grant: andthen_core::content::RecognitionGrant,
}

impl LibraryImage {
    pub fn selected(id: uuid::Uuid) -> Option<Self> {
        let app = DesktopWorkspace::application()?;
        Some(Self {
            subject: Arc::new(vision::Subject::selected(id)?),
            grant: app.tasks.recognition_grant(),
        })
    }

    pub fn current(&self) -> bool {
        self.grant.valid() && self.subject.current()
    }

    pub fn recognize(
        self: &Rc<Self>,
        retry: bool,
        read: vision::Reader,
        english: bool,
        complete: impl FnOnce(Result<Option<Selection>, vision::Failure>) + 'static,
    ) {
        // Freeze the same reader as the inspector before Vision can refresh the
        // page. Read only after the verified result is available in the catalog.
        let Some(load) = ActiveSource::freeze()
            .filter(|_| self.current())
            .and_then(|source| source.selection_job(None, None).ok())
        else {
            return complete(Err(vision::Failure::Changed));
        };
        let source = self.clone();
        vision::start(
            self.subject.clone(),
            retry,
            read,
            english,
            Some(Box::new(move |answer| {
                let expected = match answer {
                    Ok(text) if text.is_empty() => return complete(Ok(None)),
                    Ok(text) => text,
                    Err(error) => return complete(Err(error)),
                };
                let Some(runtime) = jobs::runtime() else {
                    return complete(Err(vision::Failure::Unavailable));
                };
                jobs::task(async move {
                    let selected = runtime
                        .spawn_blocking(load)
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .and_then(|input| input.single().cloned())
                        .filter(|item| source.current() && item.ocr() == Some(&*expected))
                        .and_then(|item| item.restrict(Representation::OcrText).ok())
                        .map(Selection::from)
                        .ok_or(vision::Failure::Changed);
                    complete(selected.map(Some));
                    Ok(())
                });
            })),
        );
    }
}

pub struct Code {
    selection: Selection,
    saves: RefCell<HashMap<Option<Range<usize>>, crate::notes::Save>>,
    pinning: RefCell<HashSet<Option<Range<usize>>>>,
    pub text: Arc<str>,
    pub bounds: Option<Rect>,
    pub link: bool,
}
impl Code {
    fn new(text: &str, selection: Selection, bounds: Rect, link: bool) -> Self {
        let visible = (bounds.width > 0.
            && bounds.height > 0.
            && [bounds.x, bounds.y, bounds.right(), bounds.top()]
                .iter()
                .all(|v| v.is_finite()))
        .then(|| bounds.intersection(Rect::new(0., 0., 1., 1.)))
        .flatten();
        Self {
            selection,
            saves: RefCell::default(),
            pinning: RefCell::default(),
            text: text.into(),
            bounds: visible,
            link,
        }
    }
    fn save_note(&self, owner: &Application, selection: Selection) -> Delivery {
        // This observation is immutable. Returning to its original byte range
        // must retry the same publication even after saving a different range.
        let range = selection.single().and_then(|item| item.range());
        let previous = self.saves.borrow().get(&range).cloned();
        match crate::notes::Save::submit(owner, previous.as_ref(), || Ok(selection)) {
            Ok(save) => {
                if previous.is_some_and(|prior| prior.same_observer(&save)) {
                    return Delivery::Ignore;
                }
                self.saves.borrow_mut().insert(range, save.clone());
                Delivery::Saving(save)
            }
            Err(Error::Duplicate) => Delivery::Ignore,
            Err(_) => Delivery::Failed(Failure::Platform),
        }
    }
    fn fragment(&self, displayed: &str, range: Range<usize>) -> Option<Selection> {
        displayed.get(range.clone())?;
        let range = if self.text.as_ref() == displayed {
            range
        } else {
            // The read-only control shows U+2400 for a NUL. Keep the source
            // bytes even when an identical literal glyph occurs beside it.
            if displayed != self.text.replace('\0', "␀") {
                return None;
            }
            let offset = |end| {
                self.text
                    .chars()
                    .take(displayed[..end].chars().count())
                    .map(char::len_utf8)
                    .sum()
            };
            offset(range.start)..offset(range.end)
        };
        if range.is_empty() {
            return Some(self.selection.clone());
        }
        Some(
            self.selection
                .single()?
                .clone()
                .fragment(range)
                .ok()?
                .into(),
        )
    }
}

struct Follow {
    key: String,
    index: usize,
    selection: Selection,
}

#[derive(Default)]
pub struct Frame {
    pub id: String,
    pub qr: bool,
    pub busy: bool,
    pub copied: Cell<bool>,
    pub error: String,
    pub codes: Vec<Code>,
    pub width: f32,
    pub height: f32,
    pub menu: Projection,
    pub selected: Cell<usize>,
    follow_up: RefCell<Option<Follow>>,
}

#[derive(Default)]
struct Readout {
    owner: Weak<Application>,
    grant: Option<andthen_core::content::UseGrant>,
    ticket: u64,
    attempt: u32,
    frame: Rc<Frame>,
    pending: Vec<Code>,
    automatic: bool,
    dismiss: Option<fn(u64)>,
}

thread_local! {
    static ACTIVE:RefCell<HashMap<u64,Readout>>=RefCell::default();
}
pub fn frame(token: u64) -> Option<Rc<Frame>> {
    ACTIVE.with_borrow(|items| Some(items.get(&token)?.frame.clone()))
}

impl Readout {
    fn authorized(&self) -> bool {
        self.grant
            .as_ref()
            .is_none_or(|grant| grant.can_recognize())
    }

    fn next(&mut self, qr: bool) -> u64 {
        self.pending.clear();
        self.ticket = self.ticket.wrapping_add(1).max(1);
        self.frame = Rc::new(Frame {
            id: format!("{}r", self.ticket),
            qr,
            busy: true,
            ..Default::default()
        });
        self.ticket
    }
    fn retry(&mut self, id: &str) -> Option<(u64, u32)> {
        if !self.authorized()
            || self.frame.id != id
            || !self.frame.qr
            || self.frame.busy
            || !self.frame.codes.is_empty()
        {
            return None;
        }
        self.attempt = self.attempt.checked_add(1)?;
        Some((self.next(true), self.attempt))
    }
    fn add(&mut self, ticket: u64, text: &str, bounds: Rect, link: bool) {
        if self.frame.busy
            && self.authorized()
            && self.ticket == ticket
            && !text.is_empty()
            && (self.frame.qr || self.pending.is_empty())
        {
            let Some(owner) = self.owner.upgrade() else {
                return;
            };
            let mut selection = owner
                .tasks
                .temporary(text, crate::content::Origin::Operation);
            if let Some(grant) = &self.grant {
                let Some(item) = selection.single() else {
                    return;
                };
                let Ok(item) = owner.tasks.content.preview_item(item.clone(), grant) else {
                    return;
                };
                selection = item.into();
            }
            self.pending
                .push(Code::new(text, selection, bounds, self.frame.qr && link))
        }
    }
    fn finish(
        &mut self,
        ticket: u64,
        width: u32,
        height: u32,
        copied: bool,
        message: &str,
    ) -> bool {
        if !self.authorized() || !self.frame.busy || self.ticket != ticket {
            return false;
        }
        let menu = match self.pending.as_slice() {
            [code]
                if code.selection.single().is_some_and(|item| {
                    item.representation() == Representation::OcrText && item.ocr().is_some()
                }) =>
            {
                Projection::ocr_text()
            }
            _ => Projection::text(None),
        };
        self.frame = Rc::new(Frame {
            id: ticket.to_string(),
            qr: self.frame.qr,
            busy: false,
            codes: std::mem::take(&mut self.pending),
            menu,
            width: width as f32,
            height: height as f32,
            copied: Cell::new(copied),
            error: message.to_owned(),
            selected: Cell::new(0),
            follow_up: RefCell::default(),
        });
        true
    }
}

impl Frame {
    pub fn select(&self, index: usize) -> bool {
        if index >= self.codes.len() || self.selected.replace(index) == index {
            return false;
        }
        self.follow_up.take();
        true
    }

    /// Pin the exact selection for both the visible buttons and their
    /// overflow menus. A changed or ambiguous range invalidates older clicks.
    pub fn follow_target(&self, displayed: &str, range: Option<Range<usize>>) -> Option<String> {
        let index = self.selected.get();
        let code = self.codes.get(index)?;
        let mut target = self.follow_up.borrow_mut();
        let Some(selection) = range.and_then(|r| code.fragment(displayed, r)) else {
            target.take();
            return None;
        };
        if let Some(previous) = target.as_ref()
            && previous.index == index
            && previous.selection.same_inputs(&selection)
        {
            return Some(previous.key.clone());
        }
        let key = uuid::Uuid::new_v4().to_string();
        *target = Some(Follow {
            key: key.clone(),
            index,
            selection,
        });
        Some(key)
    }
    pub fn copy_fragment(
        &self,
        index: usize,
        displayed: &str,
        range: Range<usize>,
    ) -> Option<Selection> {
        if index != self.selected.get() || range.is_empty() {
            return None;
        }
        self.codes.get(index)?.fragment(displayed, range)
    }
    pub fn selected_input(&self, key: &str) -> Option<Selection> {
        let target = self.follow_up.borrow();
        let input = target.as_ref()?;
        (input.key == key && input.index == self.selected.get() && input.selection.valid())
            .then(|| input.selection.clone())
    }
    fn code(&self, id: &str) -> Option<&Code> {
        let (stamp, index) = id.split_once('/')?;
        let index = index.parse::<usize>().ok()?;
        if stamp != self.id || index != self.selected.get() {
            return None;
        }
        self.codes.get(index)
    }
    fn follow(
        &self,
        app: &Application,
        selection: Selection,
        action: Option<&str>,
        anchor: Rect,
        english: bool,
        current: impl FnOnce() -> bool + 'static,
    ) -> Result<async_channel::Receiver<()>, Failure> {
        let (ready, mounted) = async_channel::bounded(1);
        let mut arguments = None;
        let mut template = None;
        if let Some(value) = action {
            if self.menu.lease != Projection::text(None).lease {
                return Err(Failure::Stale);
            }
            let (script, choice) = self.menu.selected(value).ok_or(Failure::Stale)?;
            choice
                .resolve(app, script, &selection)
                .map_err(|_| Failure::Stale)?;
            arguments = choice.overrides;
            if script {
                let request = pad::Request {
                    script: Some(choice.id),
                    revision: Some(choice.revision),
                    arguments,
                    anchor: Some([anchor.x, anchor.y, anchor.width, anchor.height]),
                    mounted: Some(ready),
                    current: Some(Box::new(current)),
                    ..Default::default()
                };
                return pad::open(request, selection)
                    .then_some(mounted)
                    .ok_or(Failure::Platform);
            }
            template = Some(choice.id);
        }
        let title = if self.qr {
            if english { "QR code" } else { "二维码" }
        } else {
            "OCR"
        };
        let input = crate::ai::session::LibraryInput::selected(
            selection,
            crate::ai::session::Origin::Native(title.into()),
        )
        .ok_or(Failure::Stale)?;
        let ticket = app.conversations.stage(input);
        crate::ai::presenter::open_checked(
            ticket,
            template,
            arguments,
            action.is_none(),
            move |_| current() && ready.try_send(()).is_ok(),
        )
        .then_some(mounted)
        .ok_or(Failure::Platform)
    }
}

pub enum Delivery {
    Ignore,
    Retry(u64, u32),
    Height(usize),
    Select,
    Copy(Outcome),
    CopyStored(Selection),
    Open(Arc<str>),
    Saving(crate::notes::Save),
    Pinning(async_channel::Receiver<bool>),
    Process(Selection),
    Opening(async_channel::Receiver<()>),
    Manage,
    Failed(Failure),
}

pub fn perform(
    token: u64,
    op: &str,
    id: &str,
    value: &str,
    anchor: Rect,
    english: bool,
    write: impl FnOnce(&str) -> Write,
) -> Delivery {
    use Delivery::*;
    // Release the registry before a platform or presentation call. A new
    // popup may replace this one synchronously as the current command runs.
    let Some((frame, owner)) = ACTIVE.with_borrow(|all| {
        let slot = all.get(&token)?;
        if !slot.authorized() {
            return None;
        }
        Some((slot.frame.clone(), slot.owner.upgrade()?))
    }) else {
        return Ignore;
    };
    if !DesktopWorkspace::application().is_some_and(|app| Rc::ptr_eq(&app, &owner)) {
        return Ignore;
    }
    match op {
        "capture" => {
            let Some(code) = frame.codes.first() else {
                return Ignore;
            };
            if frame.qr || frame.id != id || frame.copied.get() {
                return Ignore;
            }
            // Claim before writing. Re-entry or a delayed observer cannot
            // duplicate this copy or turn a library preview into a write.
            if !ACTIVE.with_borrow_mut(|all| {
                all.get_mut(&token)
                    .is_some_and(|slot| std::mem::take(&mut slot.automatic))
            }) {
                return Ignore;
            }
            let done = owner.copy_readout(&code.selection, write).outcome();
            frame.copied.set(done == Outcome::Confirmed);
            return Copy(done);
        }
        "retry" => {
            return ACTIVE
                .with_borrow_mut(|all| all.get_mut(&token)?.retry(id))
                .map_or(Ignore, |(id, attempt)| Retry(id, attempt));
        }
        "height" if id == frame.id => {
            return value
                .parse()
                .ok()
                .filter(|n| (40..=480).contains(n))
                .map_or(Ignore, Height);
        }
        "select"
            if id == frame.id && value.parse::<usize>().is_ok_and(|i| i < frame.codes.len()) =>
        {
            return Select;
        }
        _ => (),
    }
    // Only the explicit original-text and original-URL commands address
    // a whole observation. All other actions require the visible range.
    if matches!(op, "copy" | "open") {
        let Some(code) = frame.code(id) else {
            return Ignore;
        };
        if op == "open" {
            return if code.link {
                Open(code.text.clone())
            } else {
                Ignore
            };
        }
        if code
            .selection
            .single()
            .is_some_and(|item| item.reference().version().is_some())
        {
            return CopyStored(code.selection.clone());
        }
        let done = owner.copy_readout(&code.selection, write).outcome();
        if done == Outcome::Confirmed && !frame.qr {
            frame.copied.set(true);
        }
        return Copy(done);
    }
    let Some(selection) = frame.selected_input(id) else {
        return Ignore;
    };
    let index = frame.selected.get();
    let code = &frame.codes[index];
    match op {
        "manage" => Manage,
        "process" => Process(selection),
        "chooseAI" | "run" => {
            let parent = Rc::downgrade(&frame);
            let target = id.to_owned();
            let current = move || {
                parent.upgrade().is_some_and(|original| {
                    self::frame(token).is_some_and(|live| {
                        Rc::ptr_eq(&live, &original) && live.selected_input(&target).is_some()
                    })
                })
            };
            frame
                .follow(
                    &owner,
                    selection,
                    (op == "run").then_some(value),
                    anchor,
                    english,
                    current,
                )
                .map_or_else(Failed, Opening)
        }
        "note" => code.save_note(&owner, selection),
        "pin" => {
            let range = selection.single().and_then(|item| item.range());
            if !code.pinning.borrow_mut().insert(range.clone()) {
                return Ignore;
            }
            let (sender, receipt) = async_channel::bounded(1);
            let pending = Rc::downgrade(&frame);
            let pending_range = range.clone();
            let accepted = owner
                .tasks
                .pin_at(selection, Some(anchor))
                .is_ok_and(|watch| {
                    crate::workspace::jobs::task(async move {
                        let mounted = watch.mounted().await.is_ok();
                        if let Some(frame) = pending.upgrade() {
                            frame.codes[index]
                                .pinning
                                .borrow_mut()
                                .remove(&pending_range);
                        }
                        let _ = sender.try_send(mounted);
                        Ok(())
                    })
                });
            if accepted {
                Pinning(receipt)
            } else {
                code.pinning.borrow_mut().remove(&range);
                Failed(Failure::Platform)
            }
        }
        _ => Ignore,
    }
}

pub fn begin(
    token: u64,
    qr: bool,
    automatic: bool,
    still: Option<&Still>,
    dismiss: fn(u64),
) -> u64 {
    let Some(app) = DesktopWorkspace::application() else {
        return 0;
    };
    if still.is_some_and(|image| !image.current()) {
        return 0;
    }
    ACTIVE.with_borrow_mut(|all| {
        let slot = all.entry(token).or_default();
        slot.owner = Rc::downgrade(&app);
        slot.grant = still.and_then(Still::grant).cloned();
        slot.attempt = 0;
        slot.automatic = automatic && !qr;
        slot.dismiss = Some(dismiss);
        slot.next(qr)
    })
}
pub fn finish_ocr(token: u64, ticket: u64, text: &str, error: &str) -> bool {
    ACTIVE.with_borrow_mut(|all| {
        all.get_mut(&token).is_some_and(|slot| {
            if slot.frame.qr {
                return false;
            }
            slot.add(ticket, text, Rect::default(), false);
            slot.finish(ticket, 0, 0, false, error)
        })
    })
}

pub fn finish_library(token: u64, ticket: u64, input: Selection) -> bool {
    ACTIVE.with_borrow_mut(|all| {
        let Some(slot) = all.get_mut(&token) else {
            return false;
        };
        if slot.frame.qr
            || !slot.frame.busy
            || slot.ticket != ticket
            || !slot
                .owner
                .upgrade()
                .is_some_and(|owner| owner.tasks.owns(&input))
        {
            return false;
        }
        let Some(text) = input
            .single()
            .filter(|item| item.representation() == Representation::OcrText)
            .and_then(|item| item.text())
        else {
            return false;
        };
        slot.pending
            .push(Code::new(text, input.clone(), Rect::default(), false));
        slot.finish(ticket, 0, 0, false, "")
    })
}

pub fn finish_native(
    token: u64,
    ticket: u64,
    width: u32,
    height: u32,
    error: &str,
    en: bool,
) -> bool {
    ACTIVE.with_borrow_mut(|all| {
        let Some(slot) = all.get_mut(&token) else {
            return false;
        };
        if !slot.frame.busy || slot.ticket != ticket {
            return false;
        }
        if !slot.frame.qr {
            slot.pending.retain(|code| !code.text.trim().is_empty());
        }
        let message = if !slot.pending.is_empty() {
            ""
        } else if !error.is_empty() {
            error
        } else {
            match (slot.frame.qr, slot.automatic, en) {
                (true, _, true) => "No readable QR code found",
                (true, _, false) => "没有找到可读取的二维码",
                (false, true, true) => "No text recognized. Adjust the selection and try again.",
                (false, true, false) => "未识别到文字，可调整选区后重试。",
                (false, false, true) => "No text recognized",
                (false, false, false) => "没有识别到文字",
            }
        };
        slot.finish(ticket, width, height, false, message)
    })
}

pub(crate) fn dismiss_all() {
    // Invalidate first, then release UI resources. Native task cancellation
    // may synchronously dispatch another completion.
    for (token, entry) in ACTIVE.take() {
        if let Some(close) = entry.dismiss {
            close(token);
        }
    }
}

pub fn close(token: u64) {
    ACTIVE.with_borrow_mut(|all| all.remove(&token));
}
pub fn add(token: u64, ticket: u64, text: &str, bounds: Rect, link: bool) {
    ACTIVE.with_borrow_mut(|all| {
        if let Some(slot) = all.get_mut(&token) {
            slot.add(ticket, text, bounds, link);
        }
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    struct Root(std::path::PathBuf);
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn workspace() -> (Root, DesktopWorkspace) {
        let root = Root(std::env::temp_dir().join(crate::library::new_record_id()));
        let db = andthen_storage::live::Live::open(&root.0, false, 1 << 28).unwrap();
        (root, DesktopWorkspace::isolated(db))
    }
    #[test]
    fn library_readout_keeps_the_selected_event_and_ocr_revision_through_nested_ranges() {
        use crate::{
            content::Retention,
            input::archive::{Content, Details},
            library::new_record_id,
        };
        use andthen_core::browse::navigation::{CopyRef, DateBits, Mode, Section};
        use uuid::Uuid;
        let (_root, _desktop) = workspace();
        let app = DesktopWorkspace::application().unwrap();
        let store = app.store().unwrap();
        let model = Uuid::new_v4();
        let templates = andthen_core::actions::library::builtin_prompts()
            .into_iter()
            .map(crate::editor::Entry::from)
            .collect::<Vec<_>>();
        let settings = serde_json::json!({
            "services":[{"id":Uuid::new_v4(),"name":"Local","address":"http://127.0.0.1:8080/v1",
                "models":[{"id":model,"name":"Text","contextCharacters":4096,"maxImages":0}]}],
            "language":"简体中文","templates":templates,"defaultModelID":model
        });
        store
            .write(|db| {
                db.set_preference("ai", "settings", &serde_json::to_vec(&settings).unwrap())
            })
            .unwrap();
        assert!(app.editor().menu().is_some());
        Projection::refresh_local();
        let save = |event: &str, stamp, source: &str| {
            Content {
                image: Some(b"pixels"),
                thumbnail: Some(b"thumb"),
                details: Details {
                    dimensions: Some("10 × 10".into()),
                    source: Some(source.into()),
                    ..Default::default()
                },
                ..Default::default()
            }
            .save(&store, event.into(), stamp)
            .unwrap()
        };
        let first = new_record_id();
        let second = new_record_id();
        let record = save(&first, 1_000_000_000., "First");
        assert_eq!(record, save(&second, 1_000_000_001., "Second"));
        let id: Uuid = record.parse().unwrap();
        let library = &app.library;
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
        let queue = jobs::bind();
        let recognize = |token, read| {
            let target = Rc::new(LibraryImage::selected(id).unwrap());
            let ticket = begin(token, false, false, None, |_| {});
            target.recognize(false, read, false, move |outcome| {
                let Ok(Some(input)) = outcome else {
                    panic!("missing library OCR")
                };
                assert!(finish_library(token, ticket, input));
            });
            while let Ok(job) = queue.try_recv() {
                jobs::drive(job).unwrap();
            }
            let result = frame(token).unwrap();
            assert!(!result.busy);
            (target, result)
        };
        const TEXT: &str = "前甲乙　后";
        let (second_target, fresh) = recognize(122, |pixels, _, complete| {
            assert_eq!(pixels, b"pixels");
            complete(Ok(TEXT.into()));
            Box::new(|| {})
        });
        let second_item = fresh.codes[0].selection.single().unwrap();
        assert_eq!(second_item.event(), Some(second.parse().unwrap()));
        assert_eq!(
            second_item.occurrence().unwrap().app.as_deref(),
            Some("Second")
        );
        close(122);
        library.choose_event(
            id,
            Some(CopyRef {
                id,
                event: first.parse().unwrap(),
                date: DateBits((1_000_000_000_f64 - 978_307_200.).to_bits()),
                app: Some("First".into()),
                url: None,
                format: Some("图片".into()),
            }),
        );
        assert!(!second_target.current());
        let (first_target, cached) =
            recognize(123, |_, _, _| panic!("cached OCR must not read pixels"));
        let inspector = ActiveSource::freeze()
            .unwrap()
            .selection_job(None, None)
            .unwrap()()
        .unwrap();
        let original = inspector.single().unwrap();
        let key = cached.follow_target(TEXT, Some(3..9)).unwrap();
        let input = cached.selected_input(&key).unwrap();
        let buttons = cached.menu.buttons(false);
        assert!(buttons.iter().any(|item| item.script));
        assert!(!buttons.iter().any(|item| item.title == "看图回答"));
        let ocr = buttons
            .iter()
            .position(|item| item.title == "整理截图文字")
            .unwrap();
        let (script, choice) = cached.menu.selected(&ocr.to_string()).unwrap();
        assert!(!script);
        assert!(choice.resolve(&app, script, &input).is_ok());
        let independent = begin(124, false, false, None, |_| {});
        assert!(finish_ocr(124, independent, TEXT, ""));
        let separate = frame(124).unwrap();
        assert!(
            !separate
                .menu
                .buttons(false)
                .iter()
                .any(|item| item.title == "整理截图文字")
        );
        assert!(
            choice
                .resolve(&app, script, &separate.codes[0].selection)
                .is_err()
        );
        close(124);
        let value = input.single().unwrap().clone().fragment(3..6).unwrap();
        assert_eq!(value.reference(), original.reference());
        assert_eq!(value.event(), Some(first.parse().unwrap()));
        assert_eq!(value.member(), Some(0));
        assert_eq!(value.ocr_revision(), original.ocr_revision());
        assert_eq!(value.ocr_revision(), second_item.ocr_revision());
        assert_eq!(value.representation(), Representation::OcrText);
        assert_eq!(value.range(), Some(6..9));
        assert_eq!(value.retention(), Retention::Session);
        assert_eq!(value.ocr(), Some("乙"));
        assert_eq!(value.text(), Some("乙"));
        assert!(value.occurrence().unwrap().app.is_none());
        assert!(!value.supports(Representation::RenderedImage));
        let draft = crate::ai::session::LibraryInput::selected(
            value.into(),
            crate::ai::session::Origin::Ocr,
        )
        .unwrap();
        assert_eq!(draft.text.as_deref(), Some("乙"));
        assert_eq!(draft.ocr.as_deref(), Some("乙"));
        assert!(draft.rows.is_empty() && draft.app.is_none());
        let Delivery::CopyStored(full) =
            perform(123, "copy", "1/0", "", Rect::default(), false, |_| panic!())
        else {
            panic!("stored copy must use background preparation")
        };
        assert_eq!(full.single().unwrap().event(), original.event());
        app.tasks.set_recognition_allowed(false).unwrap();
        app.tasks.set_recognition_allowed(true).unwrap();
        assert!(!first_target.current());
        close(123);
        jobs::shutdown();
    }
    #[test]
    fn automatic_capture_claim_is_single_use_and_shutdown_revokes_native_readers() {
        let (_root, _desktop) = workspace();
        thread_local! {static CLOSED:Cell<u32>=const{Cell::new(0)};}
        let launched = begin(112, false, true, None, |key| {
            assert!(frame(key).is_none());
            CLOSED.set(CLOSED.get() + 1);
        });
        assert_ne!(launched, 0);
        ACTIVE.with_borrow_mut(|r| {
            r.get_mut(&112)
                .unwrap()
                .add(launched, "原文", Rect::default(), false)
        });
        assert!(finish_native(112, launched, 0, 0, "", false));
        let claim = || {
            perform(
                112,
                "capture",
                &launched.to_string(),
                "",
                Rect::default(),
                false,
                |s| {
                    assert_eq!(s, "原文");
                    Write::Published {
                        generation: 1,
                        application: None,
                    }
                },
            )
        };
        assert!(matches!(claim(), Delivery::Copy(Outcome::Confirmed)));
        assert!(matches!(claim(), Delivery::Ignore));
        dismiss_all();
        dismiss_all();
        assert_eq!(CLOSED.get(), 1);
        assert!(!finish_native(112, launched, 0, 0, "late", false));
        assert!(matches!(claim(), Delivery::Ignore));
    }

    #[test]
    fn readout_keeps_original_bytes_private_and_save_requires_one_authorized_intent() {
        use crate::workspace::jobs;
        let (root, _desktop) = workspace();
        let app = DesktopWorkspace::application().unwrap();
        let profile = app
            .preferences
            .get_or_init(|| Rc::new(crate::preferences::Profile::open(&root.0.join("settings"))));
        profile.remember(true);
        let db = app.store().unwrap();
        let jobs = jobs::bind();
        let initial = db.revision();
        let ticket = begin(121, false, true, None, |_| {});
        assert!(finish_ocr(121, ticket, "甲\0乙🌱", ""));
        let value = frame(121).unwrap();
        let fragment = value.copy_fragment(0, "甲␀乙🌱", 3..9).unwrap();
        assert_eq!(fragment.single().unwrap().text(), Some("\0乙"));
        assert!(value.copy_fragment(1, "甲␀乙🌱", 3..9).is_none());
        assert!(value.copy_fragment(0, "甲␀丙🌱", 3..9).is_none());
        let process = |id: &str| {
            perform(
                121,
                "process",
                id,
                "",
                Rect::default(),
                true,
                |_| unreachable!(),
            )
        };
        let key = value.follow_target("甲␀乙🌱", Some(3..9)).unwrap();
        let Delivery::Process(selected) = process(&key) else {
            panic!("missing selection")
        };
        assert!(selected.same_inputs(&fragment));
        let changed = value.follow_target("甲␀乙🌱", Some(0..0)).unwrap();
        assert!(matches!(process(&key), Delivery::Ignore));
        let Delivery::Process(full) = process(&changed) else {
            panic!("missing original")
        };
        assert_eq!(full.single().unwrap().text(), Some("甲\0乙🌱"));
        assert_eq!(db.revision(), initial);
        let writes = Cell::new(0);
        let command = |action: &str| {
            let id = match action {
                "capture" => value.id.clone(),
                "note" => changed.clone(),
                _ => format!("{}/0", value.id),
            };
            perform(121, action, &id, "", Rect::default(), true, |s| {
                assert_eq!(s, "甲\0乙🌱");
                writes.set(writes.get() + 1);
                Write::Published {
                    generation: writes.get(),
                    application: Some("org.test.local".into()),
                }
            })
        };
        for action in ["capture", "copy"] {
            assert!(matches!(
                command(action),
                Delivery::Copy(Outcome::Confirmed)
            ));
        }
        assert_eq!(writes.get(), 2);
        app.clipboard(2).flush().unwrap();
        assert_eq!(db.revision(), initial);
        app.tasks.set_library_writable(false).unwrap();
        assert!(matches!(command("note"), Delivery::Failed(_)));
        assert!(frame(121).is_some());
        app.tasks.set_library_writable(true).unwrap();
        let Delivery::Saving(save) = command("note") else {
            panic!("note not admitted")
        };
        assert!(matches!(command("note"), Delivery::Ignore));
        jobs::drive(jobs.try_recv().unwrap()).unwrap();
        let result = jobs::runtime().unwrap().block_on(save.receipt()).unwrap();
        assert_eq!(result.version(), Some(1));
        assert!(matches!(command("note"), Delivery::Ignore));
        assert!(app.tasks.pending().is_empty());
        close(121);
        jobs::shutdown();
    }

    #[test]
    fn no_copy_on_empty_observation_or_missing_qr_payload() {
        let (_root, _desktop) = workspace();
        for qr in [false, true] {
            let ticket = begin(117, qr, true, None, |_| {});
            if !qr {
                ACTIVE.with_borrow_mut(|r| {
                    r.get_mut(&117)
                        .unwrap()
                        .add(ticket, "  \n", Rect::default(), false)
                });
            }
            assert!(finish_native(117, ticket, 0, 0, "", true));
            let output = frame(117).unwrap();
            assert!(output.codes.is_empty());
            assert!(!output.error.is_empty());
            assert!(matches!(
                perform(
                    117,
                    "capture",
                    &ticket.to_string(),
                    "",
                    Rect::default(),
                    true,
                    |_| unreachable!()
                ),
                Delivery::Ignore
            ));
            close(117);
        }
    }

    #[test]
    fn old_retry_and_menu_rows_cannot_target_new_observations() {
        let (_root, _desktop) = workspace();
        let mut table = Readout {
            owner: Rc::downgrade(&DesktopWorkspace::application().unwrap()),
            ..Default::default()
        };
        let busy = table.next(true);
        assert!(table.retry("1r").is_none());
        assert!(table.finish(busy, 0, 0, false, "retry"));
        let (ticket, attempt) = table.retry("1").unwrap();
        assert_eq!(attempt, 1);
        table.add(busy, "old", Rect::default(), false);
        assert!(!table.finish(busy, 0, 0, false, ""));
        let raw = "圖\0e\u{301}";
        table.add(ticket, raw, Rect::new(-0.25, 0., 0.5, 0.5), false);
        table.add(ticket, "two", Rect::new(0., 0., f64::NAN, 0.5), false);
        assert!(table.finish(ticket, 800, 600, false, ""));
        assert!(table.retry("2").is_none());
        let frame = table.frame;
        assert!(frame.code("1/0").is_none());
        let first = frame.code("2/0").unwrap();
        assert_eq!(first.text.as_ref(), raw);
        assert_eq!(first.bounds, Some(Rect::new(0., 0., 0.25, 0.5)));
        let shown = "圖␀e\u{301}";
        let key = frame.follow_target(shown, Some(3..7)).unwrap();
        let selection = frame.selected_input(&key).unwrap();
        assert_eq!(selection.single().unwrap().text(), Some("\0e"));
        assert_eq!(selection.single().unwrap().range(), Some(3..5));
        assert!(frame.follow_target(shown, Some(3..4)).is_none());
        assert!(frame.selected_input(&key).is_none());
        let key = frame.follow_target(shown, Some(0..0)).unwrap();
        assert_eq!(
            frame.selected_input(&key).unwrap().single().unwrap().text(),
            Some(raw)
        );
        assert!(frame.select(1));
        assert!(frame.selected_input(&key).is_none());
        assert!(frame.code("2/0").is_none());
        assert_eq!(frame.code("2/1").unwrap().bounds, None);
    }
}
