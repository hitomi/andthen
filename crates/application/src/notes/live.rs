//! A controller belongs to one library and shares the inspector's draft book.
//! An autosave wakes the UI with no model data. The accepted revision, not
//! the selected page or a native timer, decides which actions are published.
use super::*;
use crate::{pages::queue::Queue, workspace::CatalogSession};
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use store::{INVALID, STALE};

type Result<T> = std::result::Result<T, i32>;
struct Completion {
    id: Uuid,
    revision: u64,
    result: Result<bool>,
}
struct Mailbox {
    ready: Mutex<Vec<Completion>>,
    notify: Box<dyn Fn() + Send + Sync>,
}
impl Mailbox {
    fn post(&self, result: Completion) {
        let mut ready = self.ready.lock().unwrap();
        let wake = ready.is_empty();
        ready.push(result);
        drop(ready);
        if wake {
            (self.notify)();
        }
    }
}

/// The library owns the draft book even while there is no visible editor.
/// A native observer can disappear during a reentrant navigation.
#[derive(Default)]
pub(crate) struct Hub {
    book: DraftBook,
    desktop: std::cell::OnceCell<DesktopNotes>,
    controller: RefCell<std::rc::Weak<Controller>>,
}

impl crate::workspace::Application {
    /// Both desktops bind once per catalog, before publishing its first
    /// window. A detached library can still have pending edits in pins.
    pub fn bind_notes(&self, english: bool, notify: fn(u64, DesktopNoteEvent)) -> bool {
        let cell = &self.library.notes.desktop;
        if cell.get().is_some() {
            return false;
        }
        DesktopNotes::bind(self, english, notify).is_some_and(|session| cell.set(session).is_ok())
    }
}

impl crate::pages::Library {
    pub fn note_observer(&self, token: u64) -> Option<&DesktopNotes> {
        self.notes
            .desktop
            .get()
            .filter(|service| service.owns(token))
    }

    pub(crate) fn recover_note(&self) -> bool {
        let Some(id) = self.drafts().pending().first().copied() else {
            return false;
        };
        let Some(desktop) = self.notes.desktop.get() else {
            return false;
        };
        let owner = &desktop.owner;
        let message = if owner.presentation.english {
            "Quit cancelled. Save your note or save a copy before quitting."
        } else {
            "笔记未保存，退出已取消。请检查剩余空间或将文字另存。"
        };
        *owner.alert.borrow_mut() = Some((id, message.to_owned()));
        owner.presentation.send(id, Action::OpenCopy);
        true
    }

    pub fn drafts(&self) -> &DraftBook {
        &self.notes.book
    }

    /// A backup or a switch must never report that drafts were saved
    /// simply because no native window was attached.
    pub fn flush_notes(&self) -> bool {
        self.with_editor(|notes| {
            Controller::receive(notes);
            notes.flush(None);
        });
        self.drafts().pending().is_empty()
    }

    pub fn note_alert(&self) -> Option<String> {
        let owner = self.notes.controller.borrow().upgrade()?;
        owner.alert.borrow().as_ref().map(|(_, text)| text.clone())
    }

    pub(crate) fn dismiss_note_alert(&self) {
        if let Some(owner) = self.notes.controller.borrow().upgrade() {
            owner.alert.borrow_mut().take();
        }
    }

    /// GPUI lends its immutable text buffers directly. The first edit
    /// validates the record and the existing draft owns conflict handling.
    pub fn edit_note(&self, key: &str, version: i64, base: Arc<str>, text: Arc<str>) {
        if self.section() != "notes" || base == text {
            return;
        }
        let Some(card) = self
            .active_card()
            .filter(|c| c.kind == "note" && c.id == key)
        else {
            return;
        };
        let id = Uuid::from_bytes(card.key);
        self.with_editor(|notes| notes.edit_shared(id, Some(version), Some(base), text, true));
    }

    pub(crate) fn edit_pinned_note(&self, id: Uuid, version: i64, base: Arc<str>, text: Arc<str>) {
        self.with_editor(|notes| notes.edit_shared(id, Some(version), Some(base), text, true));
    }

    fn with_editor(&self, work: impl FnOnce(&mut Notes<'_, Adapter<'_>>)) {
        let Some(controller) = self.notes.controller.borrow().upgrade() else {
            return;
        };
        controller.with_editor(self.selection().focus, work);
    }

    pub(crate) fn handle_note(&self, id: Uuid, effect: &crate::commands::BrowserEffect) {
        use crate::commands::BrowserEffect::*;
        self.with_editor(|notes| match effect {
            EditNote { value } => notes.edit_change(id, value),
            SaveNote => notes.flush(Some(id)),
            SaveCopy | SaveOrphan => notes.copy(id),
            PrepareBatch { flush, .. } => {
                for key in flush.iter().filter_map(|s| Uuid::parse_str(s).ok()) {
                    notes.flush(Some(key));
                }
            }
            _ => (),
        });
    }
}

/// The desktop queue owns its messages. No callback holds a borrowed
/// platform object across a timer, worker or window close.
#[derive(Clone, Copy)]
struct Presentation {
    key: u64,
    english: bool,
    notify: fn(u64, DesktopNoteEvent),
}

pub enum DesktopNoteEvent {
    Ready,
    Changed,
    Refresh,
    Open(Uuid),
}

impl Presentation {
    fn send(&self, id: Uuid, action: Action) {
        match action {
            Action::Detach => crate::pins::registry::managed::detach(id),
            Action::Changed => (self.notify)(self.key, DesktopNoteEvent::Changed),
            Action::OpenCopy => (self.notify)(self.key, DesktopNoteEvent::Open(id)),
            Action::Saved | Action::Keep | Action::Revert | Action::Alert => {
                (self.notify)(self.key, DesktopNoteEvent::Refresh)
            }
            _ => (),
        }
    }
}

pub struct DesktopNotes {
    session: CatalogSession,
    owner: Rc<Controller>,
}

impl DesktopNotes {
    fn bind(
        app: &crate::workspace::Application,
        english: bool,
        notify: fn(u64, DesktopNoteEvent),
    ) -> Option<Self> {
        let session = CatalogSession::new(app.store()?);
        let key = session.token();
        let controller = Controller::new(
            Presentation {
                key,
                english,
                notify,
            },
            app.library.drafts(),
            move || notify(key, DesktopNoteEvent::Ready),
        );
        let owner = Rc::new(controller);
        *app.library.notes.controller.borrow_mut() = Rc::downgrade(&owner);
        Some(Self { session, owner })
    }

    fn owns(&self, key: u64) -> bool {
        self.session.token() == key
    }
    pub fn ready(&self) {
        let focus = crate::workspace::DesktopWorkspace::library().and_then(|l| l.selection().focus);
        self.owner.with_editor(focus, Controller::receive);
    }
}

struct Controller {
    pins: Rc<RefCell<crate::pins::registry::Registry>>,
    alert: RefCell<Option<(Uuid, String)>>,
    presentation: Presentation,
    book: DraftBook,
    timers: RefCell<HashMap<Uuid, Queue>>,
    mailbox: Arc<Mailbox>,
}

struct Copy {
    id: Uuid,
    original: Option<(i64, String)>,
}

fn commit(
    generation: u64,
    book: &DraftBook,
    id: Uuid,
    revision: u64,
    copy: bool,
    cancelled: &AtomicBool,
) -> Result<(bool, Option<Copy>)> {
    let live = CatalogSession::resolve(generation).ok_or(STALE)?;
    live.apply_change(|db| {
        if cancelled.load(Ordering::Acquire) {
            return Err(STALE);
        }
        // Read and create under the same writer lease, including for a note
        // that disappeared from the current page while its draft was open.
        let original = if copy {
            store::read_note(&db, id, true)?
        } else {
            None
        };
        let saved = store::submit(db, Some(book), if copy { 3 } else { 2 }, id, revision, "")?;
        let created = copy.then(|| Copy {
            id: Uuid::from_bytes(saved.id),
            original,
        });
        Ok(((saved.changed, created), saved.changed))
    })
}

impl Controller {
    fn new(
        presentation: Presentation,
        book: &DraftBook,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            pins: crate::workspace::DesktopWorkspace::application()
                .map(|app| app.pins.clone())
                .unwrap_or_default(),
            alert: RefCell::default(),
            presentation,
            book: book.clone(),
            timers: RefCell::default(),
            mailbox: Arc::new(Mailbox {
                ready: Mutex::default(),
                notify: Box::new(notify),
            }),
        }
    }

    fn schedule(&self, id: Uuid, revision: u64, delay_ms: u32) {
        let generation = self.presentation.key;
        let book = self.book.clone();
        let mailbox = self.mailbox.clone();
        let started = self.timers.borrow_mut().entry(id).or_default().submit(
            Duration::from_millis(u64::from(delay_ms)),
            move |cancelled| {
                let result = commit(generation, &book, id, revision, false, &cancelled)
                    .map(|(changed, _)| changed);
                if result != Err(STALE) {
                    mailbox.post(Completion {
                        id,
                        revision,
                        result,
                    });
                }
            },
        );
        if !started {
            self.mailbox.post(Completion {
                id,
                revision,
                result: Err(INVALID),
            });
        }
    }

    fn with_editor(&self, focus: Option<Uuid>, work: impl FnOnce(&mut Notes<'_, Adapter<'_>>)) {
        self.observe(focus, |id, action| self.presentation.send(id, action), work);
    }

    fn observe(
        &self,
        focus: Option<Uuid>,
        mut notify: impl FnMut(Uuid, Action),
        work: impl FnOnce(&mut Notes<'_, Adapter<'_>>),
    ) {
        let port = Adapter {
            pipeline: self,
            notify: &mut notify,
            copy: None,
            changed: false,
        };
        let mut notes = Notes {
            book: &self.book,
            focus,
            port,
        };
        work(&mut notes);
        if notes.port.changed {
            notes.emit(Uuid::nil(), 0, Action::Changed, "");
        }
    }

    fn receive(notes: &mut Notes<'_, Adapter<'_>>) {
        let pipeline = notes.port.pipeline;
        let ready = std::mem::take(&mut *pipeline.mailbox.ready.lock().unwrap());
        for Completion {
            id,
            revision,
            result,
        } in ready
        {
            if result == Ok(true) {
                notes.port.changed = true;
            }
            if !pipeline
                .book
                .note(id)
                .is_some_and(|draft| draft.revision == revision)
            {
                continue;
            }
            match result {
                Ok(_) => {
                    notes.finish(id, revision, NoteResult::Saved, false);
                }
                Err(code) => {
                    let reason = notes.port.describe(code);
                    notes.finish(id, revision, NoteResult::Failed(&reason), false);
                }
            }
        }
    }
}

struct Adapter<'a> {
    pipeline: &'a Controller,
    notify: &'a mut dyn FnMut(Uuid, Action),
    copy: Option<Copy>,
    changed: bool,
}

impl Adapter<'_> {
    fn describe(&self, code: i32) -> String {
        match (code, self.pipeline.presentation.english) {
            (-1, true) => "The original note has been deleted.",
            (-1, false) => "原笔记已被删除。",
            (-3, true) => "The note changed elsewhere. Your draft is preserved.",
            (-3, false) => "其他窗口修改了笔记。已保留当前草稿。",
            (_, true) => "Unable to save this note. Your draft is preserved.",
            (_, false) => "无法保存笔记。已保留当前草稿。",
        }
        .to_owned()
    }
}

impl Port for Adapter<'_> {
    fn perform(
        &mut self,
        id: Uuid,
        revision: u64,
        action: Action,
        text: &str,
        delay: u32,
    ) -> Reply {
        use Action::*;
        let pipeline = self.pipeline;
        let publish = |value: &str| {
            let mut pins = pipeline.pins.borrow_mut();
            if pins.shows_note(id.as_bytes()) {
                let body = pipeline
                    .book
                    .note(id)
                    .filter(|n| n.revision == revision && action == Schedule)
                    .map_or_else(|| Arc::from(value), |n| n.text);
                pins.publish_note(id.as_bytes(), body);
            }
        };
        if matches!(action, Saved | Schedule | Revert | Relink | Detach) {
            pipeline
                .alert
                .borrow_mut()
                .take_if(|(source, _)| *source == id);
        }
        match action {
            Alert => {
                *pipeline.alert.borrow_mut() = Some((id, text.to_owned()));
                (self.notify)(id, Alert);
                return Reply::Ok;
            }
            Validate | Load => {
                let Some(live) = CatalogSession::resolve(pipeline.presentation.key) else {
                    return Reply::Skip;
                };
                return match live.read(|db, _| store::read_note(&db, id, action == Load)) {
                    Ok(Some((version, text))) => Reply::Loaded(version, text),
                    Ok(None) => Reply::Skip,
                    Err(code) => Reply::Failed(self.describe(code)),
                };
            }
            Write | SaveCopy => {
                pipeline.timers.borrow_mut().remove(&id);
                return match commit(
                    pipeline.presentation.key,
                    &pipeline.book,
                    id,
                    revision,
                    action == SaveCopy,
                    &AtomicBool::new(false),
                ) {
                    Ok((changed, copy)) => {
                        self.changed |= changed;
                        let missing = copy.as_ref().is_some_and(|c| c.original.is_none());
                        self.copy = copy;
                        if missing { Reply::Missing } else { Reply::Ok }
                    }
                    Err(STALE) => Reply::Skip,
                    Err(code) => Reply::Failed(self.describe(code)),
                };
            }
            Schedule => pipeline.schedule(id, revision, delay),
            Saved | Revert | Keep => {
                pipeline.timers.borrow_mut().remove(&id);
            }
            Relink | Detach => {
                let Some(copy) = self.copy.take() else {
                    return Reply::Skip;
                };
                if let Some((version, original)) = copy.original {
                    pipeline
                        .pins
                        .borrow()
                        .note_committed(id.as_bytes(), version);
                    publish(&original);
                }
                (self.notify)(id, action);
                (self.notify)(copy.id, OpenCopy);
                return Reply::Ok;
            }
            _ => (),
        }
        if matches!(action, Schedule | Revert) {
            publish(text);
        }
        (self.notify)(id, action);
        Reply::Ok
    }
}

#[cfg(test)]
pub(crate) fn create(live: &andthen_storage::live::Live, value: &str) -> Result<[u8; 16]> {
    live.apply_change(|db| {
        let result = store::submit(db, None, 1, Uuid::nil(), 0, value)?;
        Ok((result.id, result.changed))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use andthen_storage::live::Live;
    use std::sync::mpsc;

    fn observe(
        pipeline: &Controller,
        work: impl FnOnce(&mut Notes<'_, Adapter<'_>>),
    ) -> Vec<(Action, Uuid)> {
        let mut actions = Vec::new();
        pipeline.observe(None, |id, action| actions.push((action, id)), work);
        actions
    }

    fn session(run: impl FnOnce(&Controller, &Live, Uuid, mpsc::Receiver<()>)) {
        let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
        {
            let live = Live::open(&path, false, 1 << 20).unwrap();
            let generation = CatalogSession::new(live.clone());
            let (tx, rx) = mpsc::channel();
            let pipeline = Controller::new(
                Presentation {
                    key: generation.token(),
                    english: false,
                    notify: |_, _| {},
                },
                &DraftBook::default(),
                move || {
                    let _ = tx.send(());
                },
            );
            let saved = create(&live, "原文").unwrap();
            run(&pipeline, &live, Uuid::from_bytes(saved), rx);
        }
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn save_copy_rebinds_to_current_original_or_detaches_after_deletion() {
        session(|pipeline, live, id, _| {
            let key = id.to_string().to_ascii_uppercase();
            let windows = [Uuid::new_v4(), Uuid::new_v4()];
            for w in windows {
                pipeline
                    .pins
                    .borrow_mut()
                    .test_bind(*w.as_bytes(), *id.as_bytes());
            }
            let content = |index: usize| {
                pipeline
                    .pins
                    .borrow()
                    .content(&windows[index].to_string().to_ascii_uppercase())
                    .unwrap()
                    .text
            };
            observe(pipeline, |notes| notes.edit(id, None, "本地", false));

            assert!(Arc::ptr_eq(&content(0), &content(1)));
            assert!(Arc::ptr_eq(
                &content(0),
                &pipeline.book.note(id).unwrap().text
            ));
            live.write(|db| db.replace_note(&key, &db.note_body(&key)?.unwrap(), "其他窗口"))
                .unwrap();
            observe(pipeline, |notes| notes.flush(Some(id)));
            assert_eq!(
                pipeline.book.note(id).unwrap().failure.as_deref(),
                Some("其他窗口修改了笔记。已保留当前草稿。")
            );
            let actions = observe(pipeline, |notes| notes.copy(id));
            assert_eq!(actions[0], (Action::Relink, id));
            assert_eq!(&*content(0), "其他窗口");
            assert!(Arc::ptr_eq(&content(0), &content(1)));
            let copy = actions[1].1;
            assert_eq!(actions[1].0, Action::OpenCopy);
            assert_eq!(
                live.read(|db, _| store::read_note(&db, copy, true))
                    .unwrap()
                    .map(|(_, text)| text)
                    .as_deref(),
                Some("本地")
            );
            observe(pipeline, |notes| notes.edit(id, None, "恢复", false));
            CatalogSession::remove(pipeline.presentation.key, &[key]).unwrap();
            let actions = observe(pipeline, |notes| notes.copy(id));
            assert_eq!(actions[0].0, Action::Detach);
            assert_eq!(&*content(0), "恢复");
            assert!(Arc::ptr_eq(&content(0), &content(1)));
            assert_eq!(actions[1].0, Action::OpenCopy);
            assert!(pipeline.book.pending().is_empty());
            observe(pipeline, |notes| notes.edit(id, None, "已删除", false));
            assert!(pipeline.book.pending().is_empty());
        });
    }

    #[test]
    fn late_autosave_completion_cannot_retire_or_revert_newer_input() {
        session(|pipeline, live, id, ready| {
            observe(pipeline, |notes| notes.edit(id, None, "第一稿", false));
            ready.recv_timeout(Duration::from_secs(4)).unwrap();
            assert_eq!(
                live.read(|db, _| store::read_note(&db, id, true))
                    .unwrap()
                    .map(|(_, text)| text)
                    .as_deref(),
                Some("第一稿")
            );
            observe(pipeline, |notes| notes.edit(id, None, "第二稿", false));
            let actions = observe(pipeline, Controller::receive);
            assert_eq!(pipeline.book.note(id).unwrap().text.as_ref(), "第二稿");
            assert!(!actions.iter().any(|v| v.0 == Action::Saved));
            observe(pipeline, |notes| notes.flush(None));
            assert!(pipeline.timers.borrow().is_empty());
            assert!(pipeline.book.pending().is_empty());
            assert_eq!(
                live.read(|db, _| store::read_note(&db, id, true))
                    .unwrap()
                    .map(|(_, text)| text)
                    .as_deref(),
                Some("第二稿")
            );
        });
    }
}

#[cfg(test)]
mod direct_tests {
    use super::*;
    use crate::{commands::BrowserEffect, pages::Library};
    use andthen_storage::live::Live;

    impl Library {
        pub(crate) fn observe_test_notes(&self, token: u64) -> impl Drop + use<> {
            let controller = Controller::new(
                Presentation {
                    key: token,
                    english: false,
                    notify: |_, _| {},
                },
                self.drafts(),
                || {},
            );
            let owner = Rc::new(controller);
            *self.notes.controller.borrow_mut() = Rc::downgrade(&owner);
            owner
        }
    }

    #[test]
    fn library_edits_and_flushes_the_same_book_as_the_observer() {
        let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
        {
            let live = Live::open(&path, false, 1 << 20).unwrap();
            let generation = CatalogSession::new(live.clone());
            let id = Uuid::new_v4();
            let key = id.to_string().to_ascii_uppercase();
            live.write(|db| store::create_note(&db, &key, 10., "旧稿"))
                .unwrap();
            let library = Library::default();
            let observer = library.drafts().clone();
            let owner = library.observe_test_notes(generation.token());
            library.handle_note(
                id,
                &BrowserEffect::EditNote {
                    value: r#"{"version":1,"base":"旧稿","text":"新稿"}"#.into(),
                },
            );
            assert_eq!(observer.note(id).unwrap().text.as_ref(), "新稿");
            library.handle_note(id, &BrowserEffect::SaveNote);
            assert!(observer.note(id).is_none());
            assert_eq!(
                live.read(|db, _| store::read_note(&db, id, true))
                    .unwrap()
                    .map(|(_, text)| text)
                    .as_deref(),
                Some("新稿")
            );
            drop(owner);
            library.handle_note(
                id,
                &BrowserEffect::EditNote {
                    value: r#"{"version":2,"base":"新稿","text":"过期"}"#.into(),
                },
            );
            assert!(observer.note(id).is_none());
        }
        std::fs::remove_dir_all(path).unwrap();
    }
}
