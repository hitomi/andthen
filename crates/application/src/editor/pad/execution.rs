//! Both script editors submit an immutable definition through the workspace.
//! The draft owns a subscription. A presenter receives only a wakeup channel.
use super::*;
use crate::{
    operations::Builtin, operations::OperationId, operations::Trial, workspace::tasks::Error,
    workspace::tasks::ExecutionId, workspace::tasks::Pending, workspace::tasks::PendingKind,
    workspace::tasks::State, workspace::tasks::Subscription, workspace::tasks::Tasks,
};

pub(in crate::editor) struct Execution {
    tasks: Rc<Tasks>,
    subscription: Subscription,
    sequence: Option<u64>,
    note: bool,
    trial: bool,
}

impl Execution {
    pub(in crate::editor) fn running(&self) -> bool {
        matches!(
            self.tasks.observe(self.subscription.id()),
            Some(State::Running)
        )
    }
    pub(super) fn pending(&self) -> bool {
        matches!(
            self.tasks.observe(self.subscription.id()),
            Some(State::PendingSave(_))
        )
    }
    fn save(&self) -> Result<Pending, Error> {
        self.tasks
            .pending()
            .into_iter()
            .find(|p| p.kind() == PendingKind::Save(self.subscription.id()))
            .ok_or(Error::Stale)
    }
}

pub struct Watch {
    pub(in crate::editor) id: ExecutionId,
    pub(in crate::editor) wakeups: async_channel::Receiver<()>,
}
impl Watch {
    /// Expansion can replace a window. Resolve the current presentation by
    /// document and execution identity after each wakeup.
    pub async fn observe(self, token: u64) {
        while self.wakeups.recv().await.is_ok() {
            let changed = WINDOWS.with_borrow_mut(|all| {
                let pad = all.get_mut(&token)?;
                pad.editor.observing(self.id).then(|| pad.sync_execution())
            });
            match changed {
                Some(true) => windows::refresh(token),
                Some(false) => (),
                None => break,
            }
        }
    }
}

impl Editor {
    pub(in crate::editor) fn observing(&self, id: ExecutionId) -> bool {
        self.draft
            .as_ref()
            .and_then(|d| d.execution.as_ref())
            .is_some_and(|e| e.subscription.id() == id)
    }

    pub(in crate::editor) fn sync_execution(&mut self, note_saved: &mut bool) -> bool {
        let Some(draft) = self.draft.as_mut() else {
            return false;
        };
        let Some(execution) = draft.execution.as_mut() else {
            return false;
        };
        let Ok(snapshot) = execution.subscription.snapshot() else {
            return false;
        };
        if execution.sequence == Some(snapshot.sequence) {
            return false;
        }
        execution.sequence = Some(snapshot.sequence);
        let english = self.catalog.english;
        let note = execution.note;
        self.issue.clear();
        if !note && let Some(results) = snapshot.ready {
            draft.output = results
                .single()
                .and_then(|item| item.text())
                .map(str::to_owned);
            if draft.output.is_some() {
                draft.produced = results.select(&[0]).ok();
            } else {
                self.issue = Error::Invalid.message(english);
            }
        }
        match snapshot.state {
            State::Running => return true,
            State::PendingSave(error) => {
                self.issue = error.message(english);
                return true;
            }
            State::Complete(results) if note => {
                *note_saved = results
                    .items()
                    .iter()
                    .any(|item| item.retention() == crate::content::Retention::Library);
            }
            State::Complete(_) => (),
            State::Delivered | State::HandedOff => {
                self.issue = crate::workspace::tasks::Error::Invalid.message(english)
            }
            State::Cancelled => self.issue = crate::script::Error::Stopped.message(english),
            State::CommittedUnavailable(error) | State::Failed(error) => {
                self.issue = error.message(english);
                if !note && !execution.trial {
                    // A deliberate retry references this completed execution.
                    draft.revision = Uuid::new_v4();
                    return true;
                }
            }
        }
        draft.execution.take();
        draft.revision = Uuid::new_v4();
        true
    }

    fn follow(
        &mut self,
        tasks: &Rc<Tasks>,
        result: Result<Subscription, Error>,
        note: bool,
        trial: bool,
    ) -> Option<Watch> {
        let draft = self.draft.as_mut()?;
        let subscription = match result {
            Ok(subscription) => subscription,
            Err(error) => {
                self.issue = error.message(self.catalog.english);
                return None;
            }
        };
        self.issue.clear();
        let watch = Watch {
            id: subscription.id(),
            wakeups: subscription.wakeups(),
        };
        draft.execution = Some(Execution {
            subscription,
            sequence: None,
            tasks: tasks.clone(),
            note,
            trial,
        });
        Some(watch)
    }

    /// The main editor always tests the current draft. A pad can also invoke
    /// the saved operation directly on its original selection.
    pub(in crate::editor) fn run_script(
        &mut self,
        tasks: &Rc<Tasks>,
        input: Option<&Selection>,
        intent: Option<Uuid>,
        args: Values,
    ) -> Option<Watch> {
        let draft = self.draft.as_mut()?;
        if draft.running() {
            return None;
        }
        draft.invalidate();
        let Body::Script { code, enabled } = &draft.entry.body else {
            return None;
        };
        let c = &self.catalog;
        if draft.stale(c) {
            self.issue = c.stale(true).into();
            return None;
        }
        if code
            .trim_matches(|ch: char| ch.is_whitespace() || ch == '\u{200b}')
            .is_empty()
        {
            self.issue = c
                .text(
                    "请先选择脚本或填写 JavaScript 正文。",
                    "Select a script or enter JavaScript first.",
                )
                .into();
            return None;
        }
        if !enabled {
            self.issue = c.text("脚本已停用。", "Script disabled.").into();
            return None;
        }
        draft.arguments = args;
        if let Err(error) = script::arguments(draft.entry.fields(), &draft.arguments) {
            self.issue = c.field_issue(error, draft.entry.fields());
            return None;
        }
        let private = input.is_none() || draft.original.is_none() || draft.dirty();
        let result = (|| {
            let selection = input
                .or(draft.input_selection.as_ref())
                .cloned()
                .unwrap_or_else(|| tasks.temporary(draft.input.as_str(), Origin::Authored));
            if selection.single().and_then(|it| it.text()) != Some(&draft.input) {
                return Err(Error::Stale);
            }
            let intent = intent.unwrap_or_else(Uuid::new_v4);
            let caps = script_capabilities();
            let choice = if private {
                let trial = Trial {
                    instance: draft.instance,
                    revision: draft.revision,
                    baseline: draft.original.as_ref().and_then(Entry::operation_revision),
                    intent,
                };
                let definition = draft.entry.definition("").ok_or(Error::Invalid)?;
                tasks.trial(trial, definition, &selection, &caps)?
            } else {
                let revision = draft.entry.operation_revision().ok_or(Error::Invalid)?;
                tasks
                    .available(&selection, &caps)
                    .into_iter()
                    .find(|c| {
                        c.offer.id == OperationId::Script(draft.entry.id)
                            && c.offer.revision == revision
                    })
                    .ok_or(Error::Stale)?
            };
            tasks.dispatch(intent, &choice, selection, draft.arguments.clone(), &caps)
        })();
        self.follow(tasks, result, false, private)
    }
}

impl Pad {
    pub(super) fn sync_execution(&mut self) -> bool {
        self.editor.sync_execution(&mut self.note_saved)
    }

    pub(super) fn pending_save(&self) -> bool {
        self.editor
            .draft
            .as_ref()
            .and_then(|d| d.execution.as_ref())
            .is_some_and(Execution::pending)
    }

    pub(super) fn discard_save(&mut self) -> Option<()> {
        let draft = self.editor.draft.as_mut()?;
        let execution = draft.execution.as_ref()?;
        execution.tasks.abandon(execution.save().ok()?).ok()?;
        draft.execution.take();
        draft.revision = Uuid::new_v4();
        self.editor.issue.clear();
        Some(())
    }

    pub(super) fn retry_save(&mut self) {
        let Some(active) = self
            .editor
            .draft
            .as_ref()
            .and_then(|d| d.execution.as_ref())
        else {
            return;
        };
        match active
            .save()
            .and_then(|pending| active.tasks.retry(pending))
        {
            Ok(_) => self.editor.issue.clear(),
            Err(error) => self.editor.issue = error.message(self.editor.catalog.english),
        }
    }

    pub(super) fn retry(&mut self) {
        let Some(draft) = &mut self.editor.draft else {
            return;
        };
        let Some(execution) = &draft.execution else {
            let args = draft.arguments.clone();
            self.run(args);
            return;
        };
        let tasks = execution.tasks.clone();
        let result = tasks.rerun_dispatch(
            execution.subscription.id(),
            Uuid::new_v4(),
            &script_capabilities(),
        );
        if result.is_ok() {
            draft.revision = Uuid::new_v4();
        }
        self.waiting = self.editor.follow(&tasks, result, false, false);
    }

    pub(super) fn run(&mut self, args: Values) {
        let (Some(input), Some(session)) = (&self.input, &self.session) else {
            return;
        };
        if !self.composing {
            self.waiting =
                self.editor
                    .run_script(&session.tasks, Some(input), self.intent.take(), args);
        }
    }

    pub(super) fn result_selection(&self) -> Option<Selection> {
        let draft = self.editor.draft.as_ref()?;
        if draft.stale(&self.editor.catalog) {
            return None;
        }
        draft.produced.clone()
    }

    pub(super) fn save_note(&mut self) -> Option<()> {
        let selection = self.result_selection()?;
        let tasks = &self.session.as_ref()?.tasks;
        let caps = script_capabilities();
        let choice = tasks
            .available(&selection, &caps)
            .into_iter()
            .find(|c| c.offer.id == OperationId::Builtin(Builtin::SaveNote))?;
        let result = tasks.dispatch(Uuid::new_v4(), &choice, selection, Values::new(), &caps);
        self.waiting = self.editor.follow(tasks, result, true, false);
        Some(())
    }

    pub(super) fn apply_output(&mut self, revision: &str) -> Option<()> {
        let selection = self.result_selection()?;
        self.editor.output("use", revision);
        self.original.get_or_insert(self.input.clone()?);
        self.input = Some(selection);
        self.full_input = false;
        self.publish_input = true;
        Some(())
    }
}

pub(super) fn script_capabilities() -> crate::operations::Capabilities {
    crate::operations::Capabilities {
        scripts: true,
        library: true,
        ..Default::default()
    }
}
