//! A conversation mounted by the desktop UI. The UI thread owns this handle.
//! Only immutable submissions and the platform capabilities leave its thread.
pub(crate) mod document;
mod images;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::mounted_conversation;

use super::{
    TurnId,
    chat::{self, Picture},
    composer,
    delivery::{Advance, Clipboard, Input, System},
    service::Book,
    session::{Action, Facts, Session},
};
use crate::{editor::menu::Projection, workspace::DesktopWorkspace};
use andthen_core::intelligence::{TipInput, andthen_tip_actions};
use andthen_storage::live::Live;
pub use images::Image;
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, LazyLock},
    time::Instant,
};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub(super) struct Requested {
    pub settings: isize,
    pub editor: u64,
    pub model: Option<Uuid>,
}

pub struct Runner {
    session: Rc<Session>,
    book: Rc<Book>,
    store: Arc<Live>,
    system: Arc<dyn System>,
    state: State,
    closed: bool,
    deleted: bool,
    document: Option<document::Document>,
    uploads: Vec<Arc<[u8]>>,
    previews: Vec<Picture>,
    pending: Option<images::Loading>,
    // A failed first registration has no archived prompt to replay yet.
    draft_retry: Option<(Requested, Option<Clipboard>)>,
}

pub struct View {
    pub frame: chat::Frame,
    pub title: String,
    pub choices: Vec<(String, String, bool)>,
    pub fields: Vec<chat::Field>,
    pub busy: bool,
    pub unsaved: bool,
    pub issue: String,
    pub answer: String,
    pub output: String,
    pub retry: bool,
    pub actionable: bool,
    pub choosing: bool,
    pub tip: bool,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) tip: bool,
    english: bool,
    pub(super) unsaved: bool,
    pub(super) refresh: bool,
    pub(super) error: String,
    pub(super) published: bool,
    pub(super) capture_requested: bool,
}

fn now() -> f64 {
    static ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);
    ORIGIN.elapsed().as_secs_f64()
}

impl State {
    pub(super) fn fail(&mut self, zh: &str, en: &str) {
        self.error = if self.english { en } else { zh }.to_owned();
    }
    pub(super) fn changed(&mut self) {
        self.fail(
            "输入或设置已变更，请重试。",
            "Input or settings changed. Try again.",
        )
    }
    fn issue(&self) -> String {
        if self.unsaved {
            if self.english {
                "Couldn’t save the conversation. Try saving it again before closing."
            } else {
                "对话未能保存。请在关闭前重试保存。"
            }
            .to_owned()
        } else {
            self.error.clone()
        }
    }
}

impl Runner {
    pub(super) fn belongs_to(&self, owner: &Rc<Session>) -> bool {
        Rc::ptr_eq(owner, &self.session)
    }
    pub fn attach(id: &str, english: bool, tip: bool, system: Arc<dyn System>) -> Option<Self> {
        let session = composer::owner(id)?;
        let book = Book::desktop()?;
        let store = DesktopWorkspace::store()?;
        if session.running.borrow().is_some() || session.managed.get() {
            return None;
        }
        let committed = session.journal.borrow().is_some();
        if session.editor.borrow().is_none() {
            session.resume_editor(english)?;
        }
        session.managed.set(true);
        let mut runner = Self {
            pending: None,
            draft_retry: None,
            session,
            book,
            store,
            system,
            closed: false,
            deleted: false,
            document: None,
            uploads: Vec::new(),
            previews: Vec::new(),
            state: State {
                english,
                tip: tip && !committed,
                ..Default::default()
            },
        };
        runner.load_document();
        runner.restore_previews();
        Some(runner)
    }

    /// Run an explicit operation at most once, after its window was opened.
    /// Never authorize a different prompt, target or edited source in its place.
    pub fn start(&mut self, read: impl FnOnce() -> Option<Clipboard> + 'static) -> bool {
        if !self.live() || self.session.admission_owner(&self.store).is_none() {
            return false;
        }
        let Some(requested) = self.session.requested.take() else {
            return false;
        };
        if !self.current_request(requested) {
            self.state.changed();
        } else {
            self.submit(None, read);
        }
        true
    }

    fn current_request(&self, requested: Requested) -> bool {
        self.book.revision() == requested.settings
            && self.session.target.get() == requested.model
            && self
                .session
                .editor
                .borrow()
                .as_ref()
                .is_some_and(|e| e.revision == requested.editor)
    }

    fn recognizing(&self) -> bool {
        self.document
            .as_ref()
            .is_some_and(document::Document::waiting)
    }

    fn live(&self) -> bool {
        !self.closed
            && DesktopWorkspace::conversations()
                .and_then(|d| d.get(self.session.id))
                .is_some_and(|s| Rc::ptr_eq(&self.session, &s))
            && DesktopWorkspace::store().is_some_and(|s| Arc::ptr_eq(&self.store, &s))
            && Book::desktop().is_some_and(|s| Rc::ptr_eq(&self.book, &s))
    }
    fn active(&self) -> Option<TurnId> {
        self.session.delivery.borrow().as_ref().map(|j| j.id())
    }
    pub(super) fn settings_changed(&mut self) -> bool {
        if !self.live() {
            return false;
        }
        if !self.session.rebind(&self.book) {
            self.state.changed();
        } else if self.session.journal.borrow().is_none() && self.active().is_none() {
            self.state.error.clear();
        }
        true
    }

    pub fn notify(&self) {
        self.system.wake()
    }

    pub fn blocks_removal(&self) -> bool {
        !self.closed && (self.state.unsaved || self.active().is_some() || self.recognizing())
    }

    pub fn is_removed(&self) -> bool {
        self.deleted
    }

    /// Called only after deletion committed. Never finish a writer against a
    /// deleted record, even if a late wake still has the original window token.
    pub fn removed(&mut self) {
        if self.deleted {
            return;
        }
        if !self.closed {
            self.advance(Advance::Remove);
            self.session.managed.set(false);
        }
        self.pending.take();
        self.document.take();
        self.closed = true;
        self.deleted = true;
        self.notify();
    }

    pub fn attachment_error(&mut self, reason: String) {
        if self.live() && self.active().is_none() && self.session.journal.borrow().is_none() {
            self.state.error = reason;
        }
    }
    pub fn take_refresh(&mut self) -> bool {
        std::mem::take(&mut self.state.refresh)
    }

    pub fn view(&self) -> View {
        let s = &self.session;
        let busy = self.active().is_some() || self.recognizing();
        let state = &self.state;
        let en = state.english;
        let unsaved = state.unsaved
            || matches!(
                s.recovery(),
                Some(
                    andthen_storage::content::TurnRecovery::AwaitingAuthorization
                        | andthen_storage::content::TurnRecovery::Resume
                )
            );
        let issue = if s.unverified.borrow().is_some() {
            if en {"Request registration could not be verified. Nothing was sent. Retry saving to check."}
            else {"调用记录待核对，请求未发送。请重试保存以核对。"}
            .to_owned()
        } else {
            state.issue()
        };
        let mut frame = chat::live_frame(s, en, busy, unsaved, issue, &self.previews);
        if self.captures()
            && let Some(chat) = Arc::get_mut(&mut frame)
        {
            chat.can_attach = false;
            chat.expandable = false;
        }
        let mut v = View {
            title: frame.title.clone(),
            issue: frame.issue.clone(),
            frame,
            busy,
            unsaved,
            tip: state.tip,
            choosing: false,
            choices: Vec::new(),
            fields: Vec::new(),
            answer: String::new(),
            output: String::new(),
            retry: false,
            actionable: false,
        };
        if !state.tip {
            return v;
        }
        if let Some(editor) = s.editor.borrow().as_ref() {
            v.title = editor.title(en);
            v.choosing = v.frame.draft && editor.free();
            if v.choosing {
                v.choices = Projection::text_actions(en);
                return v;
            }
            if editor.awaiting && !busy {
                v.fields = chat::tip_fields(editor, en).unwrap_or_default();
                return v;
            }
        }
        // A rejected initial registration has no turn ID to retry. Keep the
        // exact draft usable, but never resend an unresolved journal entry.
        v.retry = !busy
            && !unsaved
            && v.frame.draft
            && !v.issue.is_empty()
            && s.recovery().is_none()
            && self.draft_retry.as_ref().map_or_else(
                || self.captures(),
                |(request, _)| self.current_request(*request),
            );
        if let Some(last) = v.frame.turns.last() {
            let flags = andthen_tip_actions(TipInput {
                busy,
                unsaved: v.unsaved,
                has_turn: true,
                running: last.running,
                complete: last.complete,
                has_answer: !last.answer.trim().is_empty(),
            });
            if flags.visible {
                v.answer.clone_from(&last.answer);
                v.output.clone_from(&last.id);
                v.actionable = flags.actionable;
                v.retry = flags.retry;
                if v.issue.is_empty() {
                    v.issue.clone_from(&last.issue);
                }
            }
        }
        v
    }

    fn advance(&mut self, event: Advance<'_>) {
        if let Some(id) = self.active() {
            self.session
                .advance(id, event, now(), self.book.revision(), &mut self.state);
            if std::mem::take(&mut self.state.published) {
                self.published();
            }
        }
    }

    /// Drain coalesced platform notifications, preserving the driver's single
    /// in-flight pull. Delayed writes and stale wakes never target another id.
    pub fn wake(&mut self) {
        if !self.live() {
            return;
        }
        self.receive_document();
        self.receive_previews();
        // A fast stream may enqueue the next packet immediately. Handle
        // only packets queued on entry, then yield back to the UI executor.
        let pending = self
            .session
            .delivery
            .borrow()
            .as_ref()
            .map_or(0, |j| j.pending());
        for _ in 0..pending {
            self.advance(Advance::Wake);
        }
    }

    fn save(&mut self) {
        let draft = self.session.journal.borrow().is_none();
        if self.session.save(&self.store).is_ok() {
            self.saved(draft);
        }
    }

    fn saved(&mut self, was_draft: bool) {
        self.state.unsaved = false;
        self.state.refresh = true;
        if self.session.journal.borrow().is_none() {
            self.state
                .fail("请求未发送，可以重试。", "Nothing was sent. You can retry.");
        } else {
            self.state.error.clear();
            if was_draft {
                // A lost receipt was reconciled to an existing turn. The draft
                // and its attachments now belong to the archived conversation.
                self.published();
            }
        }
    }

    fn stop(&mut self) {
        if let Some(doc) = self.document.as_mut().filter(|d| d.waiting()) {
            doc.cancel_request();
            self.state.fail("已停止识别。", "Text recognition stopped.");
            return;
        }
        self.advance(Advance::Cancel);
        // During preparation there is no published turn to finalize. Finish
        // the pending cancellation now instead of waiting for the worker.
        if self.active().is_some() {
            self.advance(Advance::Abort(""));
        }
    }

    /// The owner must retain the window and runner if this returns false.
    /// A deleted session cannot be resurrected by a late save.
    pub fn close(&mut self) -> bool {
        if self.closed {
            return true;
        }
        if self.live() {
            self.stop();
            if self.state.unsaved {
                return false;
            }
        } else {
            self.advance(Advance::Remove);
        }
        self.pending.take();
        self.document.take();
        self.closed = true;
        self.session.managed.set(false);
        true
    }

    fn submit(&mut self, retry: Option<Uuid>, read: impl FnOnce() -> Option<Clipboard> + 'static) {
        let s = &self.session;
        if self.active().is_some()
            || self.recognizing()
            || self.state.unsaved
            || s.admission_owner(&self.store).is_none()
        {
            return;
        }
        let revision = self.book.revision();
        let editing = s.editor.borrow().as_ref().map(|e| e.revision);
        if retry.is_none() && self.document.is_some() {
            let Some(requirements) = s.capture_requirements(&self.book) else {
                self.state.changed();
                return;
            };
            if requirements.recognize
                && let Some(editor) = editing
            {
                self.await_recognition(
                    Requested {
                        settings: revision,
                        model: s.target.get(),
                        editor,
                    },
                    read,
                );
                return;
            }
        }
        let mut input = Input {
            retry,
            revision,
            capture: self.captures(),
            attached: self.captures(),
            english: self.state.english,
            model: s.target.get(),
            ..Default::default()
        };
        if s.populate(&mut input).is_none() {
            self.state.changed();
            return;
        }
        if !self.captures() {
            input.uploads.clone_from(&self.uploads);
        }
        let model = input.model;
        let remember = self.state.tip && s.journal.borrow().is_none();
        let mut clipboard = None;
        let admission = s.admit(&self.book, input, false, || {
            let snapshot = read()?;
            if remember {
                clipboard = Some(snapshot.clone());
            }
            Some(snapshot)
        });
        // Reading the system clipboard can pump platform events. Never send
        // an admitted snapshot into a replacement session or a changed model.
        if !self.live()
            || self.book.revision() != revision
            || model != s.target.get()
            || editing != s.editor.borrow().as_ref().map(|e| e.revision)
        {
            self.state.changed();
            return;
        }
        if remember {
            self.draft_retry = editing.map(|editor| {
                (
                    Requested {
                        settings: revision,
                        editor,
                        model,
                    },
                    clipboard,
                )
            });
        }
        let plan = match admission {
            Ok(Some(plan)) => plan,
            Ok(None) => {
                self.state
                    .fail("剪贴板中没有可用的文字。", "No usable clipboard text.");
                return;
            }
            Err(error) => {
                self.state.error = error;
                return;
            }
        };
        if !s.submit(plan, self.platform(), now(), &mut self.state) {
            self.state.fail(
                "无法启动请求，请重试。",
                "Couldn’t start the request. Try again.",
            );
        } else if std::mem::take(&mut self.state.capture_requested) {
            self.save_capture();
        }
    }

    pub fn command(
        &mut self,
        op: &str,
        value: &str,
        read: impl FnOnce() -> Option<Clipboard> + 'static,
    ) -> bool {
        if !self.live() {
            return false;
        }
        if self.recognizing() && !matches!(op, "expand" | "chat.stop" | "stop") {
            return false;
        }
        let s = &self.session;
        if matches!(
            op,
            "chat.retry" | "retry" | "choose" | "run" | "chat.submit" | "chat.send" | "chat.paste"
        ) && s.admission_owner(&self.store).is_none()
        {
            return false;
        }
        s.requested.take();
        let idle = self.active().is_none();
        let draft = s.journal.borrow().is_none();
        match op {
            "expand" => self.state.tip = false,
            "chat.stop" | "stop" => self.stop(),
            "checkpoint" | "save" | "chat.save"
                if idle && (self.state.unsaved || self.session.recovery().is_some()) =>
            {
                let Some(app) = DesktopWorkspace::application() else {
                    return false;
                };
                let access = app.tasks.history_access();
                if self
                    .session
                    .authorize_save(&self.store, || access.valid())
                    .is_err()
                {
                    return false;
                }
                self.book.settled(Uuid::from_bytes(self.session.id.bytes));
                self.saved(draft);
            }
            "chat.retry" if idle && !self.state.unsaved => {
                let command = s.draft.borrow_mut().command(
                    s.id,
                    Facts {
                        committed: !draft,
                        ..Default::default()
                    },
                    &s.transcript.access().refs,
                    op,
                    value,
                );
                if command.action != Action::Retry {
                    return false;
                }
                let Ok(id) = command.key.parse() else {
                    return false;
                };
                self.submit(Some(id), read);
            }
            "retry" if self.state.tip => {
                let v = self.view();
                if !v.retry || (!value.is_empty() && v.output != value) {
                    return false;
                }
                if draft {
                    if let Some((_, snapshot)) = self.draft_retry.clone() {
                        self.submit(None, move || snapshot);
                    } else {
                        // OCR can fail before the first admission or clipboard read.
                        self.submit(None, read);
                    }
                    return true;
                }
                let Ok(id) = v.output.parse() else {
                    return false;
                };
                self.submit(Some(id), read);
            }
            "choose" if self.state.tip && idle && draft => {
                if !Projection::text_action(value)
                    .is_some_and(|id| s.choose(&self.book, id, true, false))
                {
                    self.state.changed();
                } else if s.editor.borrow().as_ref().is_some_and(|e| !e.awaiting) {
                    self.submit(None, read);
                } else {
                    self.state.error.clear();
                }
            }
            "run" if self.state.tip && idle && draft => {
                if !s.editor.borrow().as_ref().is_some_and(|e| e.awaiting) {
                    return false;
                }
                if !value.is_empty() && !composer::tip_values(&self.view().frame.id, value) {
                    return false;
                }
                self.submit(None, read);
            }
            "chat.submit" if idle => self.submit(None, read),
            "chat.paste" if idle && draft => {
                if let Some(clip) = read()
                    && self.live()
                    && composer::install(s, composer::Supplement::Paste(clip))
                {
                    self.state.error.clear();
                } else {
                    self.state
                        .fail("剪贴板中没有可用的文字。", "No usable clipboard text.");
                }
            }
            "chat.images" if idle && draft => return self.edit_images(value),
            "chat.templateChanged" => {
                self.prepare_recognition();
                self.state.error.clear()
            }
            "chat.edited" | "chat.draftEdited" | "chat.modelChanged" => self.state.error.clear(),
            "chat.send" | "chat.question" | "chat.field" | "chat.model" | "chat.template"
            | "chat.context" => match s.edit(&self.book, op, value) {
                Some("chat.submit") => self.submit(None, read),
                Some("chat.templateChanged") => {
                    self.prepare_recognition();
                    self.state.error.clear()
                }
                Some(_) => self.state.error.clear(),
                None => return false,
            },
            _ => return false,
        }
        true
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        if !self.closed {
            self.close();
        }
    }
}

/// First acquire every editor, then cancel and checkpoint all live calls.
/// A later exit veto leaves the retained conversations editable. A failed
/// checkpoint must stay visible even when another window saved successfully.
pub fn flush_for_exit<'a>(runners: impl IntoIterator<Item = &'a RefCell<Runner>>) -> bool {
    let Ok(mut active) = runners
        .into_iter()
        .map(RefCell::try_borrow_mut)
        .collect::<Result<Vec<_>, _>>()
    else {
        return false;
    };
    let mut success = true;
    for runner in &mut active {
        if runner.closed {
            continue;
        }
        if !runner.live() {
            runner.advance(Advance::Remove);
            continue;
        }
        runner.stop();
        if runner.state.unsaved {
            runner.save();
        }
        success &= !runner.state.unsaved && runner.active().is_none();
    }
    success
}
