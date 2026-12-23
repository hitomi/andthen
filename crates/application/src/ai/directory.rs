//! The UI thread owns every live conversation. A window may hold a lease
//! after removal, but its replies and teardown cannot address a replacement
//! that happens to have the same archive UUID.
use super::session::{LibraryInput, Session};
use crate::workspace::DesktopWorkspace;
use andthen_core::intelligence::TurnId;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use unicode_segmentation::UnicodeSegmentation;
use uuid::Uuid;

/// Only localized summary labels belong here. The editable question stays in
/// its live session and is never copied in full for a library card.
pub(super) struct Labels {
    title: String,
    day: String,
}

fn preview(input: &str) -> String {
    input.graphemes(true).take(100).collect()
}

#[derive(Default)]
pub struct Conversations {
    pub(super) settling: Cell<Option<Uuid>>,
    summaries: RefCell<Vec<Uuid>>,
    library_read: Cell<Option<(Uuid, Uuid)>>,
    revision: Cell<u64>,
    pending: RefCell<Option<(Uuid, Rc<Session>)>>,
    windows: RefCell<HashMap<u64, TurnId>>,
    runners: RefCell<HashMap<TurnId, Rc<RefCell<super::runner::Runner>>>>,
    live: RefCell<HashMap<TurnId, Rc<Session>>>,
}

/// Only owned bytes and the exact storage lease cross the worker boundary.
/// The foreground will discard a read if another workspace or live editor won.
pub struct ArchiveRead {
    reader: crate::content::Reader,
    store: std::sync::Arc<andthen_storage::live::Live>,
    id: Uuid,
    request: Uuid,
    english: bool,
}
pub struct Loaded {
    read: ArchiveRead,
    data: Option<super::archive::Restored>,
}
impl ArchiveRead {
    pub fn start(id: Uuid, english: bool) -> Option<Self> {
        let store = DesktopWorkspace::store()?;
        if DesktopWorkspace::conversations()?.settling.get() == Some(id) {
            return None;
        }
        let reader = DesktopWorkspace::application()?.tasks.reader().ok()?;
        let request = Uuid::new_v4();
        DesktopWorkspace::conversations()?
            .library_read
            .set(Some((id, request)));
        Some(Self {
            reader,
            store,
            id,
            request,
            english,
        })
    }
    pub fn load(self) -> Loaded {
        let data = Session::read_archive(&self.store, self.id, self.english, Some(&self.reader));
        Loaded { read: self, data }
    }
}
impl Loaded {
    pub fn install(self, key: u64, format: impl FnMut(f64) -> String) -> bool {
        let Some(directory) = DesktopWorkspace::conversations() else {
            return false;
        };
        let current = Some((self.read.id, self.read.request));
        if directory.library_read.get() != current {
            return false;
        }
        let Some(data) = self.data else {
            directory.library_read.set(None);
            return false;
        };
        let id = TurnId {
            bytes: self.read.id.into_bytes(),
        };
        if directory.get(id).is_some()
            || !DesktopWorkspace::store()
                .is_some_and(|store| std::sync::Arc::ptr_eq(&store, &self.read.store))
        {
            return false;
        }
        let session = Rc::new(Session::new(id));
        session.install(data, format)
            && DesktopWorkspace::conversations().is_some_and(|owner| Rc::ptr_eq(&owner, &directory))
            && directory.library_read.get() == current
            && directory.mount(key, session)
    }
}

impl Conversations {
    /// Only one execution owner may publish a given conversation in a workspace.
    pub fn activate(
        &self,
        key: u64,
        runner: super::runner::Runner,
    ) -> Option<Rc<RefCell<super::runner::Runner>>> {
        let id = *self.windows.borrow().get(&key)?;
        let mut runners = self.runners.borrow_mut();
        if runners.contains_key(&id) || !runner.belongs_to(&self.get(id)?) {
            return None;
        }
        let runner = Rc::new(RefCell::new(runner));
        runners.insert(id, runner.clone());
        Some(runner)
    }

    pub fn owns(&self, key: u64) -> bool {
        self.windows.borrow().contains_key(&key)
    }

    pub fn matches_frame(&self, key: u64, ticket: Uuid, epoch: u64) -> bool {
        let id = TurnId {
            bytes: ticket.into_bytes(),
        };
        epoch != 0
            && self.windows.borrow().get(&key) == Some(&id)
            && self.get(id).is_some_and(|session| {
                session
                    .editor
                    .borrow()
                    .as_ref()
                    .is_some_and(|editor| editor.epoch == epoch)
            })
    }

    pub(super) fn settings_changed(&self) {
        let sessions = self.runners.borrow().values().cloned().collect::<Vec<_>>();
        for session in sessions {
            if let Ok(mut s) = session.try_borrow_mut()
                && s.settings_changed()
            {
                s.notify();
            }
        }
    }

    /// A catalog change must not cancel a live request as part of preflight.
    pub fn blocks_switch(&self) -> bool {
        self.settling.get().is_some()
            || self.runners.try_borrow().map_or(true, |sessions| {
                sessions
                    .values()
                    .any(|runner| runner.try_borrow_mut().map_or(true, |r| r.blocks_removal()))
            })
    }

    pub fn running(&self, id: Uuid) -> bool {
        self.settling.get() == Some(id)
            || self
                .runners
                .borrow()
                .get(&TurnId {
                    bytes: id.into_bytes(),
                })
                .is_some_and(|runner| runner.try_borrow_mut().map_or(true, |r| r.blocks_removal()))
    }

    pub(super) fn invalidate_read(&self, id: Uuid) {
        if self
            .library_read
            .get()
            .is_some_and(|(pending, _)| pending == id)
        {
            self.library_read.set(None);
        }
    }

    pub fn removed(&self, id: Uuid) {
        self.invalidate_read(id);
        if DesktopWorkspace::conversations()
            .is_some_and(|current| std::ptr::eq(self, current.as_ref()))
            && let Some(book) = super::service::Book::desktop()
        {
            book.settled(id);
        }
        let key = TurnId {
            bytes: id.into_bytes(),
        };
        let Some(runner) = self.runners.borrow_mut().remove(&key) else {
            return;
        };
        self.windows.borrow_mut().retain(|_, v| *v != key);
        if let Some(session) = self.get(key) {
            self.remove(&session);
        }
        runner.borrow_mut().removed();
    }

    pub(crate) fn flush_for_exit(&self) -> bool {
        if self.settling.get().is_some() {
            return false;
        }
        let sessions = self.runners.borrow().values().cloned().collect::<Vec<_>>();
        let success = super::runner::flush_for_exit(sessions.iter().map(|s| s.as_ref()));
        for session in sessions {
            if let Ok(s) = session.try_borrow() {
                s.notify();
            }
        }
        success
    }

    /// Promote a floating editor into the library without re-decoding the
    /// source or interrupting its job. Draft membership ends on publication.
    pub fn expose(&self, key: u64, english: bool) -> bool {
        let Some(id) = self.windows.borrow().get(&key).copied() else {
            return false;
        };
        let Some(session) = self.get(id) else {
            return false;
        };
        if session.journal.borrow().is_some() {
            return true;
        }
        let uuid = Uuid::from_bytes(id.bytes);
        if !self.has_draft(uuid) {
            session.labels.replace(Some(Labels {
                title: if english { "New chat" } else { "新建对话" }.into(),
                day: if english { "Draft" } else { "草稿" }.into(),
            }));
            self.summaries.borrow_mut().insert(0, uuid);
            self.revision.set(self.revision.get().wrapping_add(1));
        }
        true
    }

    /// An editor that failed to transfer still owns its session, but
    /// should no longer appear in the library's list of open drafts.
    pub fn withdraw(&self, key: u64) {
        let Some(id) = self.windows.borrow().get(&key).copied() else {
            return;
        };
        if let Some(s) = self.get(id)
            && s.labels.take().is_some()
        {
            self.summaries
                .borrow_mut()
                .retain(|v| v.as_bytes() != &id.bytes);
            self.revision.set(self.revision.get().wrapping_add(1));
        }
    }

    pub fn update_draft(&self, key: u64) -> bool {
        let Some(id) = self.windows.borrow().get(&key).copied() else {
            return false;
        };
        let uuid = Uuid::from_bytes(id.bytes);
        if !self.has_draft(uuid) {
            return false;
        }
        if let Some(s) = self.get(id)
            && s.journal.borrow().is_some()
        {
            self.summaries.borrow_mut().retain(|v| *v != uuid);
            s.labels.take();
        }
        self.revision.set(self.revision.get().wrapping_add(1));
        true
    }

    pub fn discard_draft(&self, id: Uuid) -> bool {
        if !self.has_draft(id) || self.running(id) {
            return false;
        }
        if !self
            .get(TurnId {
                bytes: id.into_bytes(),
            })
            .is_some_and(|s| s.journal.borrow().is_none())
        {
            return false;
        }
        self.removed(id);
        true
    }

    pub fn can_release(&self, key: u64) -> bool {
        let Some(id) = self.windows.borrow().get(&key).copied() else {
            return true;
        };
        let Some(session) = self.get(id) else {
            return true;
        };
        let draft = session.draft.borrow();
        session.journal.borrow().is_some()
            && draft.question.is_empty()
            && draft.excluded.is_empty()
            && !self.running(Uuid::from_bytes(id.bytes))
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision.get()
    }

    pub(crate) fn has_draft(&self, id: Uuid) -> bool {
        self.summaries.borrow().contains(&id)
    }

    pub(crate) fn draft_ids(&self, query: &str) -> Vec<Uuid> {
        use andthen_core::search::normalize;
        let needle = normalize(query.trim());
        self.summaries
            .borrow()
            .iter()
            .copied()
            .filter(|&id| {
                if needle.is_empty() {
                    return true;
                }
                let Some(owner) = self.get(TurnId {
                    bytes: id.into_bytes(),
                }) else {
                    return false;
                };
                if normalize(&owner.draft.borrow().question).contains(&needle) {
                    return true;
                }
                self.draft_row(id).is_some_and(|row| {
                    normalize(&row.title).contains(&needle)
                        || normalize(&row.text).contains(&needle)
                })
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn stage_images(
        &self,
        rows: Vec<super::delivery::Material>,
        sources: Vec<String>,
    ) -> Uuid {
        self.stage(LibraryInput {
            rows,
            sources,
            ..Default::default()
        })
    }

    pub(crate) fn stage(&self, material: LibraryInput) -> Uuid {
        self.stage_document(material, None)
    }

    pub(crate) fn stage_document(
        &self,
        mut material: LibraryInput,
        document: Option<super::runner::document::Document>,
    ) -> Uuid {
        material.bind_images();
        let key = Uuid::new_v4();
        let session = Rc::new(Session::new(TurnId {
            bytes: key.into_bytes(),
        }));
        session.document.replace(document);
        session.batch.replace(Some(material));
        self.pending.replace(Some((key, session)));
        key
    }

    fn mount(&self, token: u64, session: Rc<Session>) -> bool {
        let id = session.id;
        let mut windows = self.windows.borrow_mut();
        if windows.contains_key(&token) || self.live.borrow().contains_key(&id) {
            return false;
        }
        self.invalidate_read(Uuid::from_bytes(id.bytes));
        windows.insert(token, id);
        self.live.borrow_mut().insert(id, session);
        true
    }

    #[cfg(test)]
    pub(crate) fn take_staged_input(&self, key: Uuid) -> Option<LibraryInput> {
        self.take_images(key)?.batch.take()
    }

    pub(crate) fn take_images(&self, key: Uuid) -> Option<Rc<Session>> {
        self.pending
            .borrow_mut()
            .take_if(|(id, _)| *id == key)
            .map(|(_, session)| session)
    }

    pub(crate) fn draft_row(&self, key: Uuid) -> Option<crate::pages::DraftRow> {
        let owner = self.get(TurnId {
            bytes: *key.as_bytes(),
        })?;
        let labels = owner.labels.borrow();
        let labels = labels.as_ref()?;
        let draft = owner.draft.borrow();
        let editor = owner.editor.borrow();
        let text = if !draft.question.is_empty() {
            preview(&draft.question)
        } else {
            owner
                .batch
                .borrow()
                .as_ref()
                .and_then(|b| {
                    b.text
                        .as_deref()
                        .filter(|t| !t.trim().is_empty())
                        .or_else(|| editor.as_ref()?.fields.get("text").map(String::as_str))
                        .or_else(|| b.rows.first().map(|row| row.title.as_str()))
                })
                .map(preview)
                .unwrap_or_default()
        };
        Some(crate::pages::DraftRow {
            id: key.to_string().to_ascii_uppercase(),
            title: editor
                .as_ref()
                .map_or_else(|| labels.title.clone(), |e| preview(&e.title(e.english))),
            text,
            day: labels.day.clone(),
        })
    }

    pub fn get(&self, id: TurnId) -> Option<Rc<Session>> {
        self.live.borrow().get(&id).cloned()
    }

    fn remove(&self, session: &Session) {
        let mut live = self.live.borrow_mut();
        if live
            .get(&session.id)
            .is_some_and(|item| std::ptr::eq(item.as_ref(), session))
        {
            live.remove(&session.id);
            let mut ids = self.summaries.borrow_mut();
            let len = ids.len();
            ids.retain(|id| id.as_bytes() != &session.id.bytes);
            if ids.len() != len {
                self.revision.set(self.revision.get().wrapping_add(1));
            }
        }
    }
}

/// A single session survives tip expansion and window replacements.
pub struct Opening {
    pub id: String,
    pub tip: bool,
    pub choices: Vec<(String, String, bool)>,
}

pub fn open_text(token: u64, ticket: &str, english: bool) -> Option<Opening> {
    launch(token, ticket, english, None, None, true)
}

/// Explicitly open an editor. A preselected template is never sufficient
/// authorization to send from this entry point.
pub fn open_draft(
    token: u64,
    ticket: &str,
    english: bool,
    template: Option<Uuid>,
) -> Option<Opening> {
    prepare(token, ticket, english, template, None, false, true)
}

/// The owner calls Runner::start only after the presentation succeeded.
/// An empty parameter map explicitly chooses defaults. None requests fields.
pub fn launch(
    token: u64,
    ticket: &str,
    english: bool,
    template: Option<Uuid>,
    arguments: Option<HashMap<String, String>>,
    offer_actions: bool,
) -> Option<Opening> {
    prepare(
        token,
        ticket,
        english,
        template,
        arguments,
        offer_actions,
        false,
    )
}

fn prepare(
    token: u64,
    ticket: &str,
    english: bool,
    template: Option<Uuid>,
    arguments: Option<HashMap<String, String>>,
    offer_actions: bool,
    editable: bool,
) -> Option<Opening> {
    let directory = DesktopWorkspace::conversations()?;
    let session = directory.take_images(Uuid::parse_str(ticket).ok()?)?;
    let opening = session.prepare(english, template, arguments, offer_actions, editable)?;
    directory.mount(token, session).then_some(opening)
}

pub fn stage_blank() -> Option<String> {
    Some(
        DesktopWorkspace::conversations()?
            .stage(LibraryInput::default())
            .to_string(),
    )
}

#[cfg(test)]
pub(super) fn stage_pin(text: &str) -> Option<String> {
    let app = DesktopWorkspace::application()?;
    let selection = app.tasks.temporary(text, crate::content::Origin::Operation);
    Some(
        app.conversations
            .stage(LibraryInput::selected(
                selection,
                super::session::Origin::Native("贴文".into()),
            )?)
            .to_string(),
    )
}

pub fn abandon(token: u64) {
    if let Some(owner) = DesktopWorkspace::conversations()
        && let Some(id) = owner.windows.borrow_mut().remove(&token)
        && let Some(session) = owner.get(id)
    {
        owner.runners.borrow_mut().remove(&id);
        owner.remove(&session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::{
        chat, composer, delivery::System, runner::Runner, service::Book, session::Origin,
    };
    use std::sync::Arc;

    fn with_directory(run: impl FnOnce(&Conversations)) {
        let folder = std::env::temp_dir().join(format!("andthen-window-{}", Uuid::new_v4()));
        {
            let store = andthen_storage::live::Live::open(&folder, false, 1 << 20).unwrap();
            let _desktop = DesktopWorkspace::isolated(store);
            run(&DesktopWorkspace::conversations().unwrap());
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn text_handoffs_keep_a_single_session_until_gpui_releases_it() {
        with_directory(|owner| {
            let ticket = owner
                .stage(LibraryInput {
                    origin: Origin::Answer,
                    text: Some("中文和🌿".into()),
                    ..Default::default()
                })
                .to_string();
            let scene = open_text(101, &ticket, false).unwrap();
            assert!(scene.choices.is_empty());
            let session = owner.get(owner.windows.borrow()[&101]).unwrap();
            let frame = chat::opening(&session, false).unwrap();
            assert_eq!(scene.id, frame.id);
            assert!(frame.draft && !frame.busy && frame.can_attach);
            assert!(!frame.material.is_empty() || !frame.preview.is_empty());
            assert!(composer::route(frame.epoch, &frame.id, "chat.question", "继续").is_some());
            assert!(open_text(102, &ticket, false).is_none());
            let id = TurnId {
                bytes: Uuid::parse_str(&frame.id).unwrap().into_bytes(),
            };
            assert_eq!(owner.get(id).unwrap().draft.borrow().question, "继续");
            assert!(owner.expose(101, false));
            assert!(!owner.can_release(101));
            abandon(101);
            assert!(owner.get(id).is_none());
            assert!(composer::route(frame.epoch, &frame.id, "chat.question", "迟到").is_none());
            let pin = stage_pin("贴窗内容").unwrap();
            let new = open_text(103, &pin, true).unwrap();
            let key = owner.windows.borrow()[&103];
            let window = owner.get(key).unwrap();
            assert!(!owner.mount(104, window.clone()));
            abandon(101);
            assert!(owner.get(key).is_some());
            assert_eq!(
                window.batch.borrow().as_ref().unwrap().text.as_deref(),
                Some("贴窗内容")
            );
            assert_eq!(Uuid::parse_str(&new.id).unwrap().into_bytes(), key.bytes);
            abandon(103);
            assert!(owner.get(key).is_none());
        });
    }

    #[test]
    fn only_the_latest_unclaimed_batch_can_open_and_only_once() {
        let directory = Conversations::default();
        let stale = directory.stage_images(vec![], vec!["first".into()]);
        let key = directory.stage_images(vec![], vec!["second".into()]);
        assert!(directory.take_images(stale).is_none());
        assert!(Conversations::default().take_images(key).is_none());
        let chat = directory.take_images(key).unwrap();
        assert_eq!(chat.batch.borrow().as_ref().unwrap().sources, ["second"]);
        assert!(directory.take_images(key).is_none());
    }

    #[test]
    fn draft_previews_follow_the_owner_without_splitting_graphemes() {
        let directory = Conversations::default();
        let key = directory.stage(LibraryInput {
            text: Some("贴窗内容".into()),
            ..Default::default()
        });
        let original = directory.take_images(key).unwrap();
        assert!(directory.mount(1, original.clone()));
        assert!(directory.draft_row(key).is_none());
        assert!(directory.expose(1, false));
        assert_eq!(directory.draft_row(key).unwrap().text, "贴窗内容");
        let body = format!("{}👨‍👩‍👦", "文".repeat(99));
        original.set_question(&format!("{body} extra"));
        assert!(directory.update_draft(1));
        let row = directory.draft_row(key).unwrap();
        assert_eq!(row.text, body);
        assert_eq!(row.day, "草稿");
        assert_eq!(row.title, "新建对话");
    }

    #[test]
    fn switching_and_closing_a_draft_preserves_the_new_selection_and_search() {
        use crate::pages::Library;
        use andthen_core::browse::navigation::{Section, Selection};
        with_directory(|directory| {
            let library = Library::default();
            let open = |token| {
                let ticket = stage_blank().unwrap();
                let scene = open_text(token, &ticket, false).unwrap();
                Uuid::parse_str(&scene.id).unwrap()
            };
            let first = open(1);
            let second = open(2);
            assert!(directory.expose(1, false));
            library.visit(Section::Conversations, Some(first));
            assert_eq!(directory.draft_ids(""), [first]);
            assert!(directory.expose(2, false));
            let command = |op, value| {
                crate::BrowserCommand::parse(crate::Command {
                    op,
                    id: &second.to_string(),
                    value,
                })
                .unwrap()
                .resolve_library(&library)
            };
            let stale_delete = crate::BrowserCommand::parse(crate::Command {
                op: "delete",
                id: &first.to_string(),
                value: "",
            })
            .unwrap();
            assert_eq!(
                command("select", "cs"),
                Some(crate::BrowserEffect::SelectionChanged)
            );
            assert!(stale_delete.resolve_library(&library).is_none());
            assert!(directory.has_draft(first));
            assert_eq!(library.selection(), Selection::single(Some(second)));
            assert_eq!(
                command("delete", ""),
                Some(crate::BrowserEffect::DiscardDraft)
            );
            let session = directory
                .get(TurnId {
                    bytes: second.into_bytes(),
                })
                .unwrap();
            session.set_question(&format!("{}全角Ａ", "字".repeat(200)));
            assert!(directory.update_draft(2));
            let revision = directory.revision();
            assert!(directory.expose(2, false));
            assert_eq!(directory.revision(), revision);
            assert_eq!(directory.draft_ids(""), [second, first]);
            assert_eq!(directory.draft_ids(" 全角a "), [second]);
            assert!(directory.draft_ids("另一条").is_empty());

            abandon(1);
            assert!(!directory.update_draft(1));
            assert_ne!(directory.revision(), revision);
            assert_eq!(directory.draft_ids(""), [second]);
            assert_eq!(library.selection().focus, Some(second));
            assert_eq!(library.focused_draft(), Some(second));
            abandon(2);
            assert!(library.focused_draft().is_none());
            assert!(command("select", "cs").is_none());
            assert!(command("delete", "").is_none());
            assert!(directory.draft_ids("").is_empty());
        });
    }

    #[test]
    fn a_retired_window_cannot_edit_or_unregister_a_reopened_chat() {
        with_directory(|directory| {
            let ticket = stage_blank().unwrap();
            let scene = open_text(1, &ticket, false).unwrap();
            let uuid = Uuid::parse_str(&scene.id).unwrap();
            let id = TurnId {
                bytes: uuid.into_bytes(),
            };
            let old = directory.get(id).unwrap();
            let frame = chat::opening(&old, false).unwrap();
            assert!(directory.expose(1, false));
            let replacement = Rc::new(Session::new(id));
            replacement.prepare(false, None, None, false, true).unwrap();
            assert!(!directory.mount(2, replacement.clone()));
            abandon(1);
            assert!(directory.mount(2, replacement.clone()));
            assert!(directory.draft_row(uuid).is_none());
            assert!(directory.expose(2, false));

            directory.remove(&old);
            abandon(1);
            assert!(Rc::ptr_eq(&directory.get(id).unwrap(), &replacement));
            assert!(composer::route(frame.epoch, &frame.id, "chat.question", "迟到").is_none());
            assert!(replacement.draft.borrow().question.is_empty());
            let current = chat::opening(&replacement, false).unwrap();
            assert!(
                composer::route(current.epoch, &current.id, "chat.question", "新问题").is_some()
            );
            assert_eq!(directory.draft_row(uuid).unwrap().text, "新问题");
            abandon(2);
            assert!(directory.get(id).is_none());
        });
    }

    struct DraftOnly;
    impl System for DraftOnly {
        fn inline(&self, _: usize) -> Option<Vec<u8>> {
            panic!("draft does not load images")
        }
        fn convert(&self, _: &[u8]) -> Result<Option<Vec<u8>>, String> {
            panic!("draft does not convert images")
        }
        fn time_label(&self, _: f64) -> String {
            panic!("draft does not create turns")
        }
        fn key(&self, _: Uuid, _: &str) -> Result<String, String> {
            panic!("draft does not access credentials")
        }
        fn wake(&self) {}
    }

    #[test]
    fn idle_drafts_follow_template_changes_and_only_discard_when_available() {
        with_directory(|directory| {
            let book = Book::desktop().unwrap();
            let id = Uuid::new_v4();
            let template = |name: &str| {
                serde_json::from_value(serde_json::json!({
                    "id":id, "name":name, "body":"{{input}}", "pinned":false
                }))
                .unwrap()
            };
            book.commit_actions(&book.templates().unwrap(), &[template("初稿")])
                .unwrap();
            let scene = open_draft(1, &stage_blank().unwrap(), false, Some(id)).unwrap();
            let key = Uuid::parse_str(&scene.id).unwrap();
            let runner = Runner::attach(&scene.id, false, false, Arc::new(DraftOnly)).unwrap();
            let runner = directory.activate(1, runner).unwrap();
            assert!(directory.expose(1, false));
            assert_eq!(directory.draft_row(key).unwrap().title, "初稿");
            book.commit_actions(&book.templates().unwrap(), &[template("修改后")])
                .unwrap();
            assert_eq!(directory.draft_row(key).unwrap().title, "修改后");
            book.commit_actions(&book.templates().unwrap(), &[])
                .unwrap();
            assert!(!runner.borrow().view().issue.is_empty());

            let busy = runner.borrow_mut();
            assert!(directory.blocks_switch());
            assert!(!directory.discard_draft(key));
            drop(busy);
            assert!(!directory.blocks_switch());
            assert!(directory.discard_draft(key));
            assert!(runner.borrow().is_removed());
            assert!(!directory.owns(1));
            assert!(!directory.has_draft(key));
            assert!(!directory.discard_draft(key));
        });
    }

    #[test]
    fn only_clean_archived_sessions_can_be_released_when_browsing() {
        use crate::ai::archive::{FREE, Journal, Status};
        let directory = Conversations::default();
        let key = directory.stage(LibraryInput::default());
        let chat = directory.take_images(key).unwrap();
        assert!(directory.mount(1, chat.clone()));
        assert!(directory.expose(1, false));
        assert!(!directory.can_release(1));
        let turn = Uuid::new_v4();
        let turn_id = TurnId {
            bytes: turn.into_bytes(),
        };
        let body = serde_json::json!({
            "id":key, "origin":"test", "template":{"id":FREE, "name":"ask", "body":"{{input}}"},
            "turns":[{"id":turn, "created":1., "status":"生成中", "answer":"",
                "target":{"service":"test", "model":{"id":Uuid::new_v4(), "name":"test"}},
                "prompt":{"before":"question", "after":"", "images":[]}, "context":[], "sources":[]}]
        });
        let mut journal = Journal::stage(&chat, turn_id, &body.to_string(), false).unwrap();
        assert!(journal.update(turn_id, Status::Complete, "answer", None));
        chat.journal.replace(Some(journal));
        assert!(!directory.discard_draft(key));
        assert!(directory.update_draft(1));
        assert!(directory.draft_ids("").is_empty());
        assert!(directory.draft_row(key).is_none());
        assert!(directory.can_release(1));

        chat.set_question("追问");
        assert!(!directory.can_release(1));
        chat.set_question("");
        chat.set_excluded(&[turn_id]);
        assert!(!directory.can_release(1));
        chat.set_excluded(&[]);
        directory.settling.set(Some(key));
        assert!(!directory.can_release(1));
        directory.settling.set(None);
        assert!(directory.can_release(1));
    }
}
