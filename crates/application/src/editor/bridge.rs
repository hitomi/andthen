//! The session runs serially on the workspace thread. Native modals may
//! re-enter. Never lend a RefCell borrow to the host, even for persistence.
use super::directory::{Change, Directory};
use super::*;
use crate::ai::service::Book;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Effect {
    Confirm,
    Delete,
    Templates,
    Scripts,
    Toolbar,
}
type Apply<'a> = dyn Fn(Effect, &str) -> i32 + 'a;

struct Write {
    effect: Effect,
    change: Change,
    committed: Option<Entry>,
    removed: Option<usize>,
}

impl Editor {
    fn write(&self, op: &str, value: &str) -> Result<Write, String> {
        let c = &self.catalog;
        let draft = self.draft.as_ref().ok_or_else(String::new)?;
        let entry = &draft.entry;
        if draft.stale(c) {
            return Err(c.stale(entry.script()).into());
        }
        let step = match value {
            "up" => -1,
            "down" => 1,
            _ => 0,
        };
        let index = || {
            c.ordered()
                .iter()
                .position(|e| e.script() == entry.script() && e.id == entry.id)
        };
        if op == "pin" || op == "move" {
            let ids = Toolbar {
                ids: c.ordered().iter().map(|e| e.key()).collect(),
                count: c.toolbar.len(),
                index: index().ok_or_else(String::new)?,
                pinned: (op == "pin").then(|| !c.toolbar.contains(&entry.key())),
                step: (op == "move").then_some(step),
            }
            .revise()
            .ok_or_else(String::new)?;
            return Ok(Write {
                effect: Effect::Toolbar,
                change: Change::Toolbar(ids),
                committed: None,
                removed: None,
            });
        }
        let mut committed = None;
        let mut removed = None;
        let list = c.group(entry.script());
        let mut entries = if op == "priority" {
            if draft.dirty() || entry.script() || step == 0 {
                return Err(String::new());
            }
            let position = list
                .iter()
                .position(|item| item.id == entry.id)
                .ok_or_else(String::new)?;
            let target = position
                .checked_add_signed(step)
                .filter(|i| {
                    list.get(*i)
                        .is_some_and(|other| other.pinned() == entry.pinned())
                })
                .ok_or_else(String::new)?;
            let mut order = list.to_vec();
            order.swap(position, target);
            order
        } else {
            let verb = if op == "remove" {
                removed = Some(index().ok_or_else(String::new)?);
                library::Operation::Remove
            } else {
                library::Operation::Save
            };
            let plan = c.plan(entry, verb)?;
            if let Some(name) = plan.name {
                let mut current = entry.clone();
                current.name = name;
                committed = Some(current);
            }
            plan.order
                .into_iter()
                .map(|item| match item {
                    Some(i) => list.get(i).cloned(),
                    None => committed.clone(),
                })
                .collect::<Option<Vec<_>>>()
                .ok_or_else(String::new)?
        };
        if !entry.script() {
            entries.sort_by_key(|e| !e.pinned());
        }
        Ok(Write {
            effect: if entry.script() {
                Effect::Scripts
            } else {
                Effect::Templates
            },
            change: if entry.script() {
                Change::Scripts(entries)
            } else {
                Change::Templates(entries)
            },
            committed,
            removed,
        })
    }
}

#[derive(Default)]
pub struct Session {
    state: RefCell<Editor>,
    pub(super) tasks: Rc<crate::workspace::tasks::Tasks>,
    pub(super) directory: Option<RefCell<Directory>>,
    pub(super) book: Option<Rc<Book>>,
    deciding: Cell<bool>,
    committing: Cell<bool>,
    composing: Cell<bool>,
}

impl Session {
    #[cfg(test)]
    pub(crate) fn open(store: Arc<andthen_storage::live::Live>) -> Self {
        Self::open_with_tasks(
            store.clone(),
            Rc::new(crate::workspace::tasks::Tasks::new(store)),
        )
    }

    pub(crate) fn open_with_tasks(
        store: Arc<andthen_storage::live::Live>,
        tasks: Rc<crate::workspace::tasks::Tasks>,
    ) -> Self {
        let book = Book::open(store.clone(), &[]).ok().map(Rc::new);
        let directory = Directory::open(store, book.as_deref(), tasks.clone()).map(RefCell::new);
        Self {
            book,
            directory,
            tasks,
            ..Default::default()
        }
    }

    pub(crate) fn services(&self) -> Option<Rc<Book>> {
        self.book.clone()
    }

    pub(crate) fn enabled(&self, script: bool, id: Uuid) -> bool {
        if !script {
            return self.book.as_ref().is_some_and(|book| book.has_template(id));
        }
        self.directory.as_ref().is_some_and(|directory| {
            directory
                .try_borrow()
                .is_ok_and(|d| d.scripts().iter().any(|entry| entry.enabled_as(id)))
        })
    }

    fn environment(&self, meta: directory::Environment) -> bool {
        let Some(directory) = self.directory.as_ref() else {
            return false;
        };
        let Some(catalog) = directory.borrow().catalog(self.book.as_deref(), meta) else {
            return false;
        };
        self.sync(catalog)
    }
    pub fn prepare_local(&self, english: bool) -> bool {
        self.book.is_some() && self.environment(directory::Environment::local(english))
    }

    /// The directory has already committed by the time a notification is
    /// delivered. Local clients render the updated view directly.
    pub fn edit_local(
        &self,
        cmd: crate::Command<'_>,
        decide: impl Fn(bool, &str) -> i32,
    ) -> Option<pad::Watch> {
        if lifecycle(cmd.op) {
            return None;
        }
        self.send(cmd.op, cmd.id, cmd.value, &|effect, name| match effect {
            Effect::Confirm | Effect::Delete => decide(effect == Effect::Delete, name),
            Effect::Templates | Effect::Scripts | Effect::Toolbar => {
                pad::invalidate();
                1
            }
        })
        .job
    }

    /// A section change leaves the draft alive. Only a replacement of
    /// this draft, window dismissal or catalog switch interrupts a run.
    pub(crate) fn interrupts_local(&self, command: Option<crate::Command<'_>>) -> bool {
        let state = self.state.borrow();
        state.draft.as_ref().is_some_and(Draft::running)
            && command.is_none_or(|cmd| match cmd.op {
                "action.select" => !state.current(cmd.id) && state.catalog.find(cmd.id).is_some(),
                "action.newAI" | "action.newScript" => true,
                "action.duplicate" | "action.remove" | "action.cancel" => state.current(cmd.id),
                _ => false,
            })
    }

    pub fn blur_local(&self) {
        self.composing.set(false);
    }

    pub fn leave_local(&self, decide: impl Fn(&str) -> i32) -> bool {
        self.send("action.confirm", "", "", &|effect, name| match effect {
            Effect::Confirm => decide(name),
            Effect::Templates | Effect::Scripts => {
                pad::invalidate();
                1
            }
            _ => 0,
        })
        .approved
    }

    pub(crate) fn reset_local(&self) {
        self.composing.set(false);
        self.state.borrow_mut().load_at(0);
    }

    pub fn view(&self) -> View {
        let mut state = self.state.borrow_mut();
        state.sync_execution();
        state.view()
    }

    /// Resolve the exact trial revision before sharing it with another action.
    pub fn script_output(
        &self,
        id: &str,
        revision: &str,
        range: Option<Range<usize>>,
    ) -> Option<crate::content::Selection> {
        if self.committing.get() || self.composing.get() || self.deciding.get() {
            return None;
        }
        let state = self.state.try_borrow().ok()?;
        if state.closed || !state.current(id) {
            return None;
        }
        state.result(revision, range)
    }

    /// A trial may reuse the exact output of the previous run. Only an
    /// authored input needs a new selection, stable until the next edit.
    pub fn script_input_fragment(
        &self,
        id: &str,
        revision: &str,
        displayed: &str,
        range: std::ops::Range<usize>,
    ) -> Option<crate::content::Selection> {
        use crate::content::Origin;
        if self.committing.get() || self.composing.get() || self.deciding.get() {
            return None;
        }
        let mut state = self.state.try_borrow_mut().ok()?;
        if state.closed || !state.current(id) {
            return None;
        }
        let draft = state.draft.as_mut()?;
        if !draft.entry.script()
            || Uuid::parse_str(revision).ok() != Some(draft.revision)
            || draft.input != displayed
        {
            return None;
        }
        let input = draft
            .input_selection
            .get_or_insert_with(|| self.tasks.temporary(draft.input.as_str(), Origin::Authored));
        let item = input.single()?;
        if !self.tasks.owns(input) || item.text()? != displayed {
            return None;
        }
        Some(item.clone().fragment(range).ok()?.into())
    }

    pub(crate) fn shutdown(&self) {
        self.send("action.close", "", "", &|_, _| 0);
    }

    /// Only the original draft can consume this notification.
    pub async fn observe(&self, watch: pad::Watch) -> bool {
        while watch.wakeups.recv().await.is_ok() {
            let mut state = self.state.borrow_mut();
            if !state.observing(watch.id) {
                break;
            }
            if state.sync_execution() && !state.observing(watch.id) {
                return true;
            }
        }
        false
    }

    fn sync(&self, catalog: Catalog) -> bool {
        self.state
            .borrow_mut()
            .sync(catalog, self.committing.get() || self.composing.get())
    }

    fn commit(&self, op: &str, value: &str, apply: &Apply<'_>) -> bool {
        let plan = self.state.borrow().write(op, value);
        let write = match plan {
            Ok(write) => write,
            Err(error) => {
                if !error.is_empty() {
                    self.state.borrow_mut().issue = error;
                }
                return false;
            }
        };
        let Ok(bytes) = write.change.payload() else {
            return false;
        };
        if let Some(directory) = self.directory.as_ref() {
            let saved = directory.borrow_mut().publish(
                self.book.as_deref(),
                &self.state.borrow().catalog,
                &write.change,
                &bytes,
            );
            if saved.is_none() {
                let mut state = self.state.borrow_mut();
                state.issue = state
                    .catalog
                    .text(
                        "未能保存修改。请重新打开后续操作并重试。",
                        "Could not save. Reopen follow-up actions and try again.",
                    )
                    .to_owned();
                return false;
            }
            let mut state = self.state.borrow_mut();
            write.change.install(&mut state.catalog);
            if let Some(entry) = &write.committed {
                state.catalog.titles.remove(&entry.key());
            }
        } else {
            return false;
        }
        self.committing.set(true);
        // Notify menu and shortcut observers only after the durable commit.
        let saved = apply(write.effect, "") == 1;
        self.committing.set(false);
        let mut state = self.state.borrow_mut();
        if !saved || state.closed {
            return false;
        }
        if let Some(entry) = write.committed {
            if state.catalog.saved(&entry) != Some(&entry) {
                state.issue = state.catalog.stale(entry.script()).into();
                return false;
            }
            let Some(draft) = &mut state.draft else {
                return false;
            };
            draft.entry = entry.clone();
            draft.original = Some(entry);
        }
        if let Some(index) = write.removed {
            state.load_at(index);
        }
        state.issue.clear();
        true
    }

    fn confirm(&self, delete: bool, apply: &Apply<'_>) -> bool {
        let (name, generation) = {
            let e = self.state.borrow();
            let Some(draft) = &e.draft else {
                return !delete;
            };
            if !delete && !draft.dirty() {
                return true;
            }
            let name = if delete {
                let Some(saved) = e.catalog.saved(&draft.entry) else {
                    return false;
                };
                if draft.stale(&e.catalog) {
                    return false;
                }
                e.catalog.title(saved).to_owned()
            } else {
                draft
                    .entry
                    .name
                    .trim_matches(|c: char| c.is_whitespace() || c == '\u{200b}')
                    .to_owned()
            };
            (name, e.generation)
        };
        self.deciding.set(true);
        let choice = apply(
            if delete {
                Effect::Delete
            } else {
                Effect::Confirm
            },
            &name,
        );
        self.deciding.set(false);
        if self.composing.get() || self.state.borrow().generation != generation {
            return false;
        }
        match choice {
            1 => self.commit(if delete { "remove" } else { "save" }, "", apply),
            2 => !delete,
            _ => false,
        }
    }

    fn send(&self, op: &str, id: &str, value: &str, apply: &Apply<'_>) -> Reply {
        let Some(op) = op.strip_prefix("action.") else {
            return Reply::default();
        };
        if self.committing.get() || self.state.borrow().closed {
            return Reply::default();
        }
        let current = self.state.borrow().current(id);
        if op == "composition" && current {
            self.composing.set(value == "1");
            return Reply::approved(true);
        }
        if op == "blur" {
            self.composing.set(false);
            return Reply::approved(true);
        }
        if op != "close" && self.composing.get() {
            return Reply::default();
        }
        if current && matches!(op, "input" | "name" | "body") {
            return Reply::approved(self.state.borrow_mut().edit(op, value));
        }
        if self.deciding.get() {
            return Reply::default();
        }
        let approved = match op {
            "close" => {
                let mut state = self.state.borrow_mut();
                state.closed = true;
                state.load(None, false);
                true
            }
            "confirm" => self.confirm(false, apply),
            "manageTemplates" => {
                if self
                    .state
                    .borrow()
                    .draft
                    .as_ref()
                    .is_some_and(|d| !d.entry.script())
                {
                    return Reply::approved(true);
                }
                if !self.confirm(false, apply) {
                    return Reply::default();
                }
                let first = self.state.borrow().catalog.templates.first().cloned();
                let saved = first.is_some();
                self.state.borrow_mut().load(
                    Some(first.unwrap_or_else(|| Entry::blank(false, Uuid::new_v4()))),
                    saved,
                );
                true
            }
            "select" if current => true,
            "select" => {
                if self.state.borrow().catalog.find(id).is_none() || !self.confirm(false, apply) {
                    return Reply::default();
                }
                let target = self.state.borrow().catalog.find(id).cloned();
                if target.is_none() {
                    return Reply::default();
                }
                self.state.borrow_mut().load(target, true);
                true
            }
            "newAI" | "newScript" => {
                if !self.confirm(false, apply) {
                    return Reply::default();
                }
                self.state
                    .borrow_mut()
                    .load(Some(Entry::blank(op == "newScript", Uuid::new_v4())), false);
                true
            }
            _ if !current => false,
            "cancel" => {
                if self.state.borrow().catalog.find(id).is_some() || !self.confirm(false, apply) {
                    return Reply::default();
                }
                self.state.borrow_mut().load_at(0);
                true
            }
            "duplicate" => self.state.borrow_mut().duplicate(),
            "remove" => self.confirm(true, apply),
            "pin" | "move" | "priority" | "save" => self.commit(op, value, apply),
            "run" => {
                let Ok(args) = serde_json::from_str(value) else {
                    return Reply::default();
                };
                let job = self
                    .state
                    .borrow_mut()
                    .run_script(&self.tasks, None, None, args);
                return Reply {
                    approved: job.is_some(),
                    job,
                };
            }
            "use" => {
                let Ok((revision, range)) =
                    serde_json::from_str::<(&str, Option<Range<usize>>)>(value)
                else {
                    return Reply::default();
                };
                self.state
                    .borrow_mut()
                    .use_result(revision, range)
                    .is_some()
            }
            "restore" | "stop" => self.state.borrow_mut().clear_output(op, value).is_some(),
            _ => self.state.borrow_mut().edit(op, value),
        };
        Reply::approved(approved)
    }
}

#[derive(Default)]
struct Reply {
    approved: bool,
    job: Option<pad::Watch>,
}
impl Reply {
    fn approved(ok: bool) -> Self {
        Self {
            approved: ok,
            ..Default::default()
        }
    }
}
fn lifecycle(op: &str) -> bool {
    matches!(
        op,
        "action.confirm" | "action.close" | "action.blur" | "action.manageTemplates"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const T: &str = "template.00000000-0000-4000-8000-00000000000A";
    const S: &str = "script.00000000-0000-4000-8000-00000000000A";

    fn catalog() -> Catalog {
        serde_json::from_value(json!({
            "templates":[{"id":&T[9..],"name":"翻译","body":"{{text}}","pinned":true}],
            "scripts":[{"id":&S[7..],"name":"Trim","code":"return input.trim()","enabled":true}],
            "toolbar":[T,S],"shortcuts":{(S):"⌥⇧C"},
            "issue":"","defaultLabel":"Default","titles":{},"language":"日语","english":false,
            "targets":[{"id":&T[9..],"label":"text","maxImages":0}]
        }))
        .unwrap()
    }

    fn editor() -> Session {
        let session = Session::default();
        assert!(session.sync(catalog()));
        session
    }

    struct TempLibrary(std::path::PathBuf);
    impl Drop for TempLibrary {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn saved_editor() -> (TempLibrary, Session) {
        let root = TempLibrary(std::env::temp_dir().join(Uuid::new_v4().to_string()));
        let live = andthen_storage::live::Live::open(&root.0, false, 4 << 30).unwrap();
        let mut c = catalog();
        let scripts = serde_json::to_vec(&c.scripts).unwrap();
        let toolbar = serde_json::to_vec(&c.toolbar).unwrap();
        live.write(|db| {
            db.set_preference("scripts", "library", &scripts)?;
            db.set_preference("followUps", "toolbar", &toolbar)
        })
        .unwrap();
        let s = Session::open(live);
        fixture::bind(&s);
        let book = s.services().unwrap();
        book.commit_actions(&book.templates().unwrap(), &c.templates)
            .unwrap();
        c.language = book.actions().unwrap().language;
        c.targets.clear();
        assert!(s.sync(c));
        (root, s)
    }

    fn finish(session: &Session, watch: pad::Watch) -> bool {
        fixture::drive();
        crate::workspace::jobs::runtime()
            .unwrap()
            .block_on(session.observe(watch))
    }

    fn no_io(effect: Effect, _: &str) -> i32 {
        panic!("unexpected {effect:?}")
    }

    #[test]
    fn shared_directory_commits_without_a_host_round_trip_and_rejects_stale_script_edits() {
        use andthen_storage::live::Live;
        let path = std::env::temp_dir().join(format!("andthen-editor-{}", Uuid::new_v4()));
        let open = || {
            let store = Live::open(&path, false, 4 << 30).unwrap();
            let session = Session::open(store);
            let book = session.services().unwrap();
            assert!(Rc::ptr_eq(&book, &session.services().unwrap()));
            let id = book.templates().unwrap()[0].id;
            assert!(session.enabled(false, id));
            assert!(!session.enabled(true, id));
            let meta = serde_json::from_value(
                json!({"titles":{},"shortcuts":{},"issue":"","english":false}),
            )
            .unwrap();
            assert!(session.environment(meta));
            session
        };
        let session = open();
        let entry = session.view().id;
        let name = "来自 GPUI 的译文";
        assert!(session.send("action.name", &entry, name, &no_io).approved);
        assert!(
            session
                .send("action.save", &entry, "", &|effect, _| {
                    assert_eq!(effect, Effect::Templates);
                    1
                })
                .approved
        );
        assert_eq!(
            session.book.as_ref().unwrap().templates().unwrap()[0].name,
            name
        );
        assert!(!session.view().dirty);
        let original = session.state.borrow().catalog.scripts[0].clone();
        let id = original.key();
        assert!(session.send("action.select", &id, "", &no_io).approved);
        assert!(
            session
                .send("action.pin", &id, "", &|effect, _| {
                    assert_eq!(effect, Effect::Toolbar);
                    1
                })
                .approved
        );
        assert!(
            session
                .send("action.body", &id, "return 'e\u{0301}'", &no_io)
                .approved
        );
        assert!(
            session
                .send("action.save", &id, "", &|effect, _| {
                    assert_eq!(effect, Effect::Scripts);
                    1
                })
                .approved
        );
        let stale = directory::ScriptEdit {
            original: Some(original.clone()),
            draft: original,
            delete: true,
            english: false,
        };
        assert!(
            session
                .directory
                .as_ref()
                .unwrap()
                .borrow_mut()
                .edit(stale)
                .is_err()
        );
        drop(session);
        let reloaded = open();
        {
            let state = reloaded.state.borrow();
            assert_eq!(state.catalog.templates[0].name, name);
            assert!(!state.catalog.toolbar.contains(&id));
            assert!(
                matches!(&state.catalog.scripts[0].body,Body::Script{code,..} if code=="return 'e\u{0301}'")
            );
        }
        drop(reloaded);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn a_window_can_detach_and_reopen_while_a_script_is_running() {
        let (_root, session) = saved_editor();
        let workspace = std::rc::Rc::new(session);
        let window = workspace.clone();
        window.send("action.select", S, "", &no_io);
        window.send("action.input", S, " 结果 ", &no_io);
        let job = window.send("action.run", S, "{}", &no_io).job.unwrap();
        assert!(window.view().running);
        assert!(window.send("action.blur", "", "", &no_io).approved);
        drop(window);
        assert!(finish(&workspace, job));
        let reopened = workspace.clone();
        assert_eq!(reopened.view().output.as_deref(), Some("结果"));
        assert!(!reopened.view().running);
    }

    #[test]
    fn saving_switches_only_after_persistence_and_preserves_shortcut_identity() {
        let (_root, s) = saved_editor();
        let book = s.services().unwrap();
        let saved = book.templates().unwrap();
        let mut external = saved.clone();
        external[0].name = "其他窗口".into();
        book.commit_actions(&saved, &external).unwrap();
        assert_eq!(s.view().id, T);
        assert!(s.send("action.name", T, " 中文名  ", &no_io).approved);
        assert!(
            !s.send("action.select", S, "", &|effect, _| i32::from(
                effect == Effect::Confirm
            ))
            .approved
        );
        assert!(s.view().dirty);
        assert_eq!(s.view().name, " 中文名  ");
        assert!(book.templates().unwrap() == external);
        book.commit_actions(&external, &saved).unwrap();
        assert!(
            s.send("action.select", S, "", &|effect, name| {
                match effect {
                    Effect::Confirm => assert_eq!(name, "中文名"),
                    Effect::Templates => assert_eq!(book.templates().unwrap()[0].name, "中文名"),
                    _ => panic!(),
                }
                1
            })
            .approved
        );
        assert_eq!(s.view().id, S);
        assert_eq!(s.view().items[1].shortcut, "⌥⇧C");
        assert!(!s.send("action.body", T, "stale", &no_io).approved);
        assert!(!s.view().dirty);
    }

    #[test]
    fn reentrant_edit_or_ime_mark_cannot_be_discarded_by_an_earlier_dialog() {
        let s = editor();
        s.send("action.body", T, "é {{text}}", &no_io);
        assert!(
            !s.send("action.newScript", "", "", &|effect, _| {
                assert_eq!(effect, Effect::Confirm);
                assert!(!s.send("action.confirm", "", "", &no_io).approved);
                s.send("action.body", T, "e\u{301} {{text}}", &no_io);
                2
            })
            .approved
        );
        assert_eq!(s.view().body, "e\u{301} {{text}}");
        s.send("action.composition", T, "1", &no_io);
        assert!(!s.send("action.confirm", "", "", &no_io).approved);
        s.send("action.blur", "", "", &no_io);
        assert!(s.send("action.confirm", "", "", &|_, _| 2).approved);
        assert!(s.view().dirty); // approval alone must not clear another editor's veto
    }

    #[test]
    fn script_replacement_blocks_overwrite_and_stale_output_delivery() {
        let (_root, s) = saved_editor();
        s.send("action.select", S, "", &no_io);
        s.send("action.input", S, "late", &no_io);
        let first = s.send("action.run", S, "{}", &no_io).job.unwrap();
        s.send("action.body", S, "return 'local'", &no_io);
        assert!(!finish(&s, first));
        assert!(s.view().output.is_none());
        let mut updated = catalog();
        updated.scripts[0].name = "External".into();
        assert!(s.sync(updated));
        assert!(!s.send("action.save", S, "", &no_io).approved);
        assert!(s.send("action.run", S, "{}", &no_io).job.is_none());
        assert_eq!(s.view().body, "return 'local'");
        assert!(!s.view().issue.is_empty());
    }

    #[test]
    fn parameter_identity_preview_validation_and_model_compatibility() {
        let s = editor();
        let mut definition = json!([{"id":"","key":"__proto__","label":"语言","kind":"choice",
            "defaultValue":"英语","options":["英语","中文"],"defaultSource":"targetLanguage"}]);
        assert!(
            !s.send("action.definitions", T, &definition.to_string(), &no_io)
                .approved
        );
        assert!(!s.view().parameter_issue.is_empty());
        definition[0]["key"] = "lang".into();
        assert!(
            s.send("action.definitions", T, &definition.to_string(), &no_io)
                .approved
        );
        s.send("action.body", T, "{{param.lang}} / {{image}}", &no_io);
        assert_eq!(s.view().preview, "日语 / 〔1 张图片〕");
        let id = s.view().definitions[0].id;
        s.send("action.preview", T, r#"{"lang":"中文"}"#, &no_io);
        assert_eq!(s.view().preview, "中文 / 〔1 张图片〕");
        assert_eq!(s.view().definitions[0].id, id);
        s.send("action.target", T, &T[9..], &no_io);
        assert!(!s.send("action.save", T, "", &no_io).approved);
        assert!(s.view().issue.contains("图像模型"));
        s.send("action.body", T, "{{oops}}", &no_io);
        assert!(s.view().issue.contains("{{oops}}"));
    }

    #[test]
    fn prompt_examples_separate_text_and_image_and_honor_preview_parameters() {
        let s = editor();
        let mode = r#"[{"id":"","key":"mode","label":"模式","kind":"choice","defaultValue":"auto","options":["auto","ocr"]}]"#;
        assert!(s.send("action.definitions", T, mode, &no_io).approved);
        let body = concat!(
            "{% if text %}{{ text }}",
            "{% elif param.mode == \"ocr\" %}{{ ocr }}",
            "{% else %}{{ image }}{% endif %}",
        );
        assert!(s.send("action.body", T, body, &no_io).approved);
        let preview = s.view();
        assert_eq!(preview.fields[0].key, "mode");
        assert_eq!(
            preview.preview,
            "文字示例\nA morning by the sea.\n\n图片示例\n〔1 张图片〕"
        );
        assert!(
            s.send("action.preview", T, r#"{"mode":"ocr"}"#, &no_io)
                .approved
        );
        assert_eq!(
            s.view().preview,
            "文字示例\nA morning by the sea.\n\n图片示例\n沿海步道"
        );
        assert!(
            s.send("action.body", T, "{{ text }} / {{ image }}", &no_io)
                .approved
        );
        assert_eq!(s.view().preview, "A morning by the sea. / 〔1 张图片〕");
    }

    #[test]
    fn screenshot_recognition_uses_the_templates_image_branch() {
        let (_root, s) = saved_editor();
        for (body, recognizes) in [
            (
                "{% if text %}{{ ocr }}{% else %}{{ image }}{% endif %}",
                false,
            ),
            ("{{ text or ocr }}", true),
        ] {
            assert!(s.send("action.body", T, body, &no_io).approved);
            assert!(
                s.send("action.save", T, "", &|effect, _| {
                    assert_eq!(effect, Effect::Templates);
                    1
                })
                .approved
            );
            let menu = s.menu().unwrap();
            let item = menu
                .items
                .iter()
                .find(|i| !i.script && i.key() == T)
                .unwrap();
            let operation = &item.definition.operation;
            assert!(operation.preview_fields(false, 1, true));
            assert_eq!(!operation.preview_fields(false, 1, false), recognizes);
        }
    }

    #[test]
    fn script_arguments_are_typed_and_a_stopped_job_cannot_replace_a_new_run() {
        let (_root, s) = saved_editor();
        let send = |op: &str, value: &str| s.send(op, S, value, &no_io).job;
        send("action.select", "");
        send(
            "action.definitions",
            r#"[{"id":"","key":"active","label":"启用","kind":"toggle","defaultValue":"false"}]"#,
        );
        send("action.input", "current");
        send(
            "action.body",
            "return params.active === false ? input : params.active === true ? 'stale' : 'untyped'",
        );
        let enabled = send("action.run", r#"{"active":"true"}"#).unwrap();
        assert!(finish(&s, enabled));
        assert_eq!(s.view().output.as_deref(), Some("stale"));
        let old = send("action.run", r#"{"active":"true"}"#).unwrap();
        let first = s.view().script_state.unwrap();
        send("action.stop", &first);
        let replacement = send("action.run", "{}").unwrap();
        send("action.stop", &first);
        assert!(!finish(&s, old));
        assert!(s.view().running);
        assert!(finish(&s, replacement));
        assert_eq!(s.view().output.as_deref(), Some("current"));
    }

    #[test]
    fn copying_a_private_trial_uses_the_exact_selection_without_archiving_it() {
        use crate::{
            content::Retention, input::output::Receipt, input::output::Write, preferences::Profile,
            workspace::Application,
        };
        use andthen_storage::live::Live;

        let root = TempLibrary(std::env::temp_dir().join(Uuid::new_v4().to_string()));
        let app = Application::new(Live::open(&root.0, false, 1 << 27).unwrap());
        let profile = app
            .preferences
            .get_or_init(|| Rc::new(Profile::open(&root.0.join("options"))));
        profile.remember(true);
        assert!(profile.allowed(false, "org.test.local"));
        let session = app.editor();
        fixture::bind(&session);
        assert!(session.prepare_local(true));
        let id = session.state.borrow().catalog.scripts[0].key();
        let send = |op, value: &str| session.send(op, &id, value, &no_io);
        assert!(send("action.select", "").approved);
        assert!(send("action.input", "private").approved);
        assert!(send("action.body", "return input + '!'").approved);
        let job = send("action.run", "{}").job.unwrap();
        assert!(finish(&session, job));
        let revision = session.view().script_state.unwrap();
        let selection = session.script_output(&id, &revision, None).unwrap();
        assert_eq!(selection.retention(), Retention::Session);
        {
            let state = session.state.borrow();
            let draft = state.draft.as_ref().unwrap();
            assert!(selection.same_instance(draft.produced.as_ref().unwrap()));
        }

        let rt = crate::workspace::jobs::runtime().unwrap();
        let other = Application::new(Live::open(&root.0.join("other"), false, 1 << 27).unwrap());
        assert!(matches!(
            rt.block_on(other.copy_selected_text(&selection, |_| panic!("wrong library"))),
            Receipt::Failed
        ));
        let mut writes = 0;
        let receipt = rt.block_on(app.copy_selected_text(&selection, |text| {
            writes += 1;
            assert_eq!(text, "private!");
            Write::Published {
                generation: 41,
                application: Some("org.test.local".into()),
            }
        }));
        assert!(matches!(receipt, Receipt::Copied));
        assert_eq!(writes, 1);
        assert!(
            send(
                "action.use",
                &serde_json::json!([revision, null]).to_string()
            )
            .approved
        );
        let applied = session.view().script_state.unwrap();
        let part =
            |key: &str, rev: &str, text: &str| session.script_input_fragment(key, rev, text, 2..6);
        assert!(part(&id, &revision, "private!").is_none());
        assert!(part(T, &applied, "private!").is_none());
        assert!(part(&id, &applied, "changed!").is_none());
        let fragment = part(&id, &applied, "private!").unwrap();
        let expected = selection.single().unwrap().clone().fragment(2..6).unwrap();
        assert!(fragment.same_inputs(&expected.into()));
        assert!(
            part(&id, &applied, "private!")
                .unwrap()
                .same_inputs(&fragment)
        );
        let receipt = rt.block_on(app.copy_selected_text(&fragment, |text| {
            writes += 1;
            assert_eq!(text, "ivat");
            Write::Published {
                generation: 42,
                application: Some("org.test.local".into()),
            }
        }));
        assert!(matches!(receipt, Receipt::Copied));
        assert_eq!(writes, 2);
        assert!(send("action.restore", &applied).approved);
        assert!(part(&id, &applied, "private!").is_none());
        let restored = session.view().script_state.unwrap();
        let original = part(&id, &restored, "private").unwrap();
        assert_eq!(original.retention(), Retention::Session);
        assert!(
            part(&id, &restored, "private")
                .unwrap()
                .same_inputs(&original)
        );
        assert!(!original.same_inputs(&fragment));
        assert!(send("action.input", "next").approved);
        assert!(part(&id, &restored, "private").is_none());
        assert!(session.script_output(&id, &revision, None).is_none());
        fixture::drain();
        let reader = app.tasks.reader().unwrap();
        assert_eq!(reader.search(&Default::default(), 10, 0).unwrap().total, 0);
    }

    #[test]
    fn duplicate_pin_remove_and_script_trial_do_not_cross_type_namespaces() {
        let (_root, s) = saved_editor();
        assert!(s.send("action.duplicate", T, "", &no_io).approved);
        let copy = s.view();
        assert_ne!(copy.id, T);
        assert!(!copy.enabled && !copy.pinned && copy.dirty);
        assert!(s.send("action.cancel", &copy.id, "", &|_, _| 2).approved);
        assert!(
            s.send("action.pin", T, "", &|effect, _| {
                assert_eq!(effect, Effect::Toolbar);
                1
            })
            .approved
        );
        assert_eq!(s.state.borrow().catalog.toolbar, [S]);
        assert!(!s.view().pinned);
        assert!(
            s.send("action.remove", T, "", &|effect, _| {
                assert!(matches!(effect, Effect::Templates | Effect::Delete));
                1
            })
            .approved
        );
        assert!(s.services().unwrap().templates().unwrap().is_empty());
        assert_eq!(s.view().id, S);
        s.send("action.input", S, " example ", &no_io);
        let task = s.send("action.run", S, "{}", &no_io).job.unwrap();
        let old = s.view().script_state.unwrap();
        assert!(finish(&s, task));
        assert!(s.script_output(S, &old, None).is_none());
        let live = s.view().script_state.unwrap();
        assert!(s.script_output(T, &live, None).is_none());
        let output = s.script_output(S, &live, None).unwrap();
        assert_eq!(output.single().unwrap().text(), Some("example"));
        s.send(
            "action.use",
            S,
            &serde_json::json!([live, null]).to_string(),
            &no_io,
        );
        assert_eq!(s.view().input, "example");
        s.send("action.restore", S, &s.view().script_state.unwrap(), &no_io);
        assert_eq!(s.view().input, " example ");
    }
}
