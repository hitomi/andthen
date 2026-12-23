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
        owner.notify(DesktopNoteEvent::Open(id));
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
        if self.section() != "notes" || version < 1 || base == text {
            return;
        }
        let Some(card) = self
            .active_card()
            .filter(|c| c.kind == "note" && c.id == key)
        else {
            return;
        };
        let id = Uuid::from_bytes(card.key);
        self.with_editor(|notes| notes.edit(id, version, base, text));
    }

    pub(crate) fn edit_pinned_note(&self, id: Uuid, version: i64, base: Arc<str>, text: Arc<str>) {
        self.with_editor(|notes| notes.edit(id, version, base, text));
    }

    fn with_editor(&self, work: impl FnOnce(&Controller)) {
        let Some(controller) = self.notes.controller.borrow().upgrade() else {
            return;
        };
        work(&controller);
    }

    pub(crate) fn flush_selected_notes(&self, chosen: &[Uuid]) -> bool {
        let pending: std::collections::HashSet<_> = self.drafts().pending().into_iter().collect();
        let mut selected = chosen.iter().copied().filter(|id| pending.contains(id));
        self.with_editor(|notes| {
            for id in selected.clone() {
                notes.flush(Some(id));
            }
        });
        !selected.any(|id| self.drafts().note(id).is_some())
    }

    pub(crate) fn handle_note(&self, id: Uuid, effect: &crate::commands::BrowserEffect) {
        use crate::commands::BrowserEffect::*;
        self.with_editor(|notes| match effect {
            SaveNote => notes.flush(Some(id)),
            SaveCopy => {
                notes.save(id, true, true);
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
        self.owner.receive();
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
        if copy {
            let draft = book
                .note(id)
                .filter(|n| n.revision == revision)
                .ok_or(STALE)?;
            let original = store::read_note(&db, id, true)?;
            let id = store::create(&db, &draft.text)?;
            Ok(((true, Some(Copy { id, original })), true))
        } else {
            let changed = store::update(&db, book, id, revision)?;
            Ok(((changed, None), changed))
        }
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

    fn describe(&self, code: i32) -> String {
        match (code, self.presentation.english) {
            (-1, true) => "The original note has been deleted.",
            (-1, false) => "原笔记已被删除。",
            (-3, true) => "The note changed elsewhere. Your draft is preserved.",
            (-3, false) => "其他窗口修改了笔记。已保留当前草稿。",
            (_, true) => "Unable to save this note. Your draft is preserved.",
            (_, false) => "无法保存笔记。已保留当前草稿。",
        }
        .to_owned()
    }
    fn notify(&self, event: DesktopNoteEvent) {
        (self.presentation.notify)(self.presentation.key, event);
    }

    fn clear_alert(&self, id: Uuid) {
        self.alert.borrow_mut().take_if(|(source, _)| *source == id);
    }

    fn edit(&self, id: Uuid, version: i64, base: Arc<str>, text: Arc<str>) {
        if self.book.note(id).is_none() {
            let Some(live) = CatalogSession::resolve(self.presentation.key) else {
                return;
            };
            // A delayed event from a closed editor must not resurrect a deleted record.
            match live.read(|db, _| store::read_note(&db, id, false)) {
                Ok(Some(_)) => (),
                Ok(None) => return,
                Err(code) => {
                    *self.alert.borrow_mut() = Some((id, self.describe(code)));
                    return self.notify(DesktopNoteEvent::Refresh);
                }
            }
        }
        let apply = || {
            self.book
                .edit(id, version, base.clone(), text.clone(), true)
        };
        let mut result = apply();
        if matches!(result, Some((Effect::FlushFirst, ..))) && self.save(id, false, true) {
            result = apply();
        }
        match result {
            Some((Effect::Clean, ..)) => {
                self.timers.borrow_mut().remove(&id);
            }
            Some((Effect::Pending, revision, delay)) => self.schedule(id, revision, delay),
            _ => return,
        }
        self.clear_alert(id);
        if self.pins.borrow().shows_note(id.as_bytes()) {
            self.pins.borrow_mut().publish_note(id.as_bytes(), text);
        }
        if matches!(result, Some((Effect::Clean, ..))) {
            self.notify(DesktopNoteEvent::Refresh);
        }
    }

    fn flush(&self, only: Option<Uuid>) {
        if let Some(id) = only {
            self.save(id, false, false);
        } else {
            for id in self.book.pending() {
                self.save(id, false, false);
            }
        }
    }

    fn save(&self, id: Uuid, copy: bool, alert: bool) -> bool {
        let Some(draft) = self.book.reserve(id) else {
            return false;
        };
        self.timers.borrow_mut().remove(&id);
        let result = commit(
            self.presentation.key,
            &self.book,
            id,
            draft.revision,
            copy,
            &AtomicBool::new(false),
        );
        let changed = matches!(result, Ok((true, _)));
        let saved = self.finish(id, draft.revision, result.map(|(_, copy)| copy), alert);
        if changed {
            self.notify(DesktopNoteEvent::Changed);
        }
        saved
    }

    fn finish(&self, id: Uuid, revision: u64, result: Result<Option<Copy>>, alert: bool) -> bool {
        let Some(draft) = self.book.note(id).filter(|n| n.revision == revision) else {
            return false;
        };
        let reason;
        let status = match &result {
            Ok(None) => NoteResult::Saved,
            Ok(Some(copy)) => NoteResult::Copied {
                original: copy.original.is_some(),
            },
            Err(STALE) => return false,
            Err(code) => {
                reason = self.describe(*code);
                NoteResult::Failed(&reason)
            }
        };
        match self.book.finish(id, revision, status) {
            Effect::Clean => {
                self.pins
                    .borrow()
                    .note_committed(id.as_bytes(), draft.version);
                if let Some(library) = crate::workspace::DesktopWorkspace::library()
                    && std::ptr::eq(library.notes.controller.borrow().as_ptr(), self)
                {
                    library.note_saved(id, draft.version, draft.text);
                }
            }
            Effect::Keep => {
                self.timers.borrow_mut().remove(&id);
                let focus = crate::workspace::DesktopWorkspace::library()
                    .and_then(|lib| lib.selection().focus);
                if let Err(code) = result
                    && (alert || focus != Some(id))
                {
                    *self.alert.borrow_mut() = Some((id, self.describe(code)));
                }
                self.notify(DesktopNoteEvent::Refresh);
                return false;
            }
            Effect::Relink | Effect::Detach => {
                let Ok(Some(copy)) = result else { return false };
                self.clear_alert(id);
                if let Some((version, original)) = copy.original {
                    self.pins.borrow().note_committed(id.as_bytes(), version);
                    self.pins
                        .borrow_mut()
                        .publish_note(id.as_bytes(), original.into());
                } else {
                    crate::pins::registry::managed::detach(id);
                }
                self.notify(DesktopNoteEvent::Open(copy.id));
                return true;
            }
            _ => return false,
        }
        self.clear_alert(id);
        self.timers.borrow_mut().remove(&id);
        self.notify(DesktopNoteEvent::Refresh);
        true
    }

    fn receive(&self) {
        let ready = std::mem::take(&mut *self.mailbox.ready.lock().unwrap());
        let mut changed = false;
        for Completion {
            id,
            revision,
            result,
        } in ready
        {
            changed |= result == Ok(true);
            self.finish(id, revision, result.map(|_| None), false);
        }
        if changed {
            self.notify(DesktopNoteEvent::Changed);
        }
    }
}

#[cfg(test)]
pub(crate) fn create(live: &andthen_storage::live::Live, value: &str) -> Result<[u8; 16]> {
    live.apply_change(|db| Ok((store::create(&db, value)?.into_bytes(), true)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use andthen_storage::live::Live;
    use std::sync::mpsc;

    thread_local! {
        static OPENED: std::cell::Cell<Option<Uuid>> = const { std::cell::Cell::new(None) };
    }

    fn text(live: &Live, id: Uuid) -> String {
        live.read(|db, _| store::read_note(&db, id, true))
            .unwrap()
            .unwrap()
            .1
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
                    notify: |_, event| {
                        if let DesktopNoteEvent::Open(id) = event {
                            OPENED.set(Some(id));
                        }
                    },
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
    fn delayed_editor_flushes_old_input_before_preserving_conflicting_local_draft() {
        session(|notes, live, id, _| {
            notes.edit(id, 1, "原文".into(), "贴窗".into());
            let old = notes.book.note(id).unwrap().revision;
            notes.edit(id, 1, "原文".into(), "资料库\0新内容".into());
            assert_eq!(text(live, id), "贴窗");
            assert!(!notes.finish(id, old, Err(INVALID), false));
            notes.flush(None);
            assert_eq!(notes.book.orphan(None), Some(id));
            assert!(notes.book.note(id).unwrap().failure.is_some());
            assert!(notes.save(id, true, true));
            assert_eq!(text(live, OPENED.take().unwrap()), "资料库\0新内容");
            assert!(notes.book.pending().is_empty());
        });
    }

    #[test]
    fn reserve_invalidates_old_timers_and_missing_sources_detach_only_after_copy() {
        session(|notes, live, id, _| {
            notes.edit(id, 1, "原文".into(), "新稿".into());
            let old = notes.book.note(id).unwrap().revision;
            CatalogSession::remove(notes.presentation.key, &[id.to_string().to_uppercase()])
                .unwrap();
            notes.flush(Some(id));
            assert_eq!(
                write(&notes.book, id, old, 1, "原文", "新稿", |_| panic!()),
                Write::Stale
            );
            assert_eq!(notes.book.pending_deletion().unwrap(), [(id, true)]);
            assert!(notes.save(id, true, true));
            assert_eq!(text(live, OPENED.take().unwrap()), "新稿");
        });
    }

    #[test]
    fn rollback_admits_retry_and_reentrant_edit_inherits_committed_baseline() {
        session(|notes, live, id, _| {
            let book = &notes.book;
            notes.edit(id, 1, "原文".into(), "甲".into());
            let rev = book.note(id).unwrap().revision;
            assert_eq!(
                write(book, id, rev, 1, "原文", "甲", |_| false),
                Write::RolledBack
            );
            let key = id.to_string().to_uppercase();
            assert_eq!(
                write(book, id, rev, 1, "原文", "甲", |expected| {
                    assert_eq!(expected, Some("原文"));
                    assert_eq!(
                        write(book, id, rev, 1, "原文", "甲", |_| panic!()),
                        Write::Stale
                    );
                    notes.edit(id, 1, "甲".into(), "乙".into());
                    live.write(|db| db.replace_note(&key, &db.note_body(&key)?.unwrap(), "甲"))
                        .unwrap()
                }),
                Write::Written
            );
            assert!(!notes.finish(id, rev, Ok(None), false));
            notes.flush(None);
            assert_eq!(text(live, id), "乙");
            assert!(book.pending().is_empty());
        });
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
            pipeline.edit(id, 1, "原文".into(), "本地".into());

            assert!(Arc::ptr_eq(&content(0), &content(1)));
            assert!(Arc::ptr_eq(
                &content(0),
                &pipeline.book.note(id).unwrap().text
            ));
            live.write(|db| db.replace_note(&key, &db.note_body(&key)?.unwrap(), "其他窗口"))
                .unwrap();
            pipeline.flush(Some(id));
            assert_eq!(
                pipeline.book.note(id).unwrap().failure.as_deref(),
                Some("其他窗口修改了笔记。已保留当前草稿。")
            );
            assert!(pipeline.save(id, true, true));
            assert!(pipeline.pins.borrow().shows_note(id.as_bytes()));
            assert_eq!(&*content(0), "其他窗口");
            assert!(Arc::ptr_eq(&content(0), &content(1)));
            let copy = OPENED.take().unwrap();
            assert_eq!(
                live.read(|db, _| store::read_note(&db, copy, true))
                    .unwrap()
                    .map(|(_, text)| text)
                    .as_deref(),
                Some("本地")
            );
            pipeline.edit(id, 2, "其他窗口".into(), "恢复".into());
            CatalogSession::remove(pipeline.presentation.key, &[key]).unwrap();
            assert!(pipeline.save(id, true, true));
            assert!(pipeline.book.note(id).is_none());
            assert_eq!(&*content(0), "恢复");
            assert!(Arc::ptr_eq(&content(0), &content(1)));
            assert_eq!(text(live, OPENED.take().unwrap()), "恢复");
            assert!(pipeline.book.pending().is_empty());
            pipeline.edit(id, 2, "其他窗口".into(), "已删除".into());
            assert!(pipeline.book.pending().is_empty());
        });
    }

    #[test]
    fn late_autosave_completion_cannot_retire_or_revert_newer_input() {
        session(|pipeline, live, id, ready| {
            pipeline.edit(id, 1, "原文".into(), "第一稿".into());
            ready.recv_timeout(Duration::from_secs(4)).unwrap();
            assert_eq!(
                live.read(|db, _| store::read_note(&db, id, true))
                    .unwrap()
                    .map(|(_, text)| text)
                    .as_deref(),
                Some("第一稿")
            );
            pipeline.edit(id, 2, "第一稿".into(), "第二稿".into());
            pipeline.receive();
            assert_eq!(pipeline.book.note(id).unwrap().text.as_ref(), "第二稿");
            assert!(pipeline.timers.borrow().contains_key(&id));
            pipeline.flush(None);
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
            use andthen_core::browse::navigation::{Mode, Section};
            library.local_dates(|_| Default::default(), |_, _| 20261218.);
            library.visit(Section::Notes, Some(id));
            let ticket = library
                .request_page(live.clone(), Mode::Refresh, false)
                .unwrap()
                .unwrap()
                .recv_blocking()
                .unwrap();
            assert!(library.accept_page(ticket).unwrap().accepted);
            library.edit_note(&key, 0, "旧稿".into(), "无版本".into());
            library.edit_note(&key, 1, "旧稿".into(), "旧稿".into());
            assert!(observer.note(id).is_none());
            library.edit_note(&key, 1, "旧稿".into(), "新稿".into());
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
            library.edit_note(&key, 2, "新稿".into(), "过期".into());
            assert!(observer.note(id).is_none());
        }
        std::fs::remove_dir_all(path).unwrap();
    }
}
