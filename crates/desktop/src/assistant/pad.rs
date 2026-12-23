//! The assistant reads a live Rust draft. Jobs report to whichever window
//! owns that draft when the result arrives.
use super::*;
pub(super) use crate::overlay::send;
use andthen_application::editor::pad;
use andthen_core::ParameterKind;

impl Snapshot {
    pub(super) fn project_script(
        &mut self,
        token: u64,
        owner: u64,
        cx: &mut Context<Assistant>,
    ) -> Option<()> {
        let state = pad::presentation(token, owner)?;
        if let Some(watch) = state.watch {
            cx.spawn(async move |_, _| watch.observe(token).await)
                .detach();
        }
        self.id = state.document;
        self.title = state.title;
        self.choosing = state.choosing;
        self.choices = state
            .choices
            .into_iter()
            .map(|(id, label, enabled)| Choice { id, label, enabled })
            .collect();
        self.issue = state.issue;
        self.busy = state.busy;
        self.unsaved = state.unsaved;
        self.note_saved = state.note_saved;
        self.expandable = true;
        self.saved = state.saved;
        self.dirty = state.dirty;
        self.pending = state.pending;
        self.enabled = state.enabled;
        self.restore = state.restore;
        self.input = state.input;
        self.trimmed = state.trimmed;
        self.name = state.name;
        self.code = state.code;
        self.inline = state.inline;
        self.shortened = state.shortened;
        self.reread = state.reread;
        self.retry = !state.reread
            && !state.unsaved
            && !state.busy
            && state.output.is_none()
            && !self.issue.is_empty()
            && state.fields.is_empty();
        if let Some(output) = state.output {
            self.output = state.revision.clone();
            self.actionable = true;
            self.answer = output;
        }
        self.script_state = Some(state.revision);
        self.definitions = state
            .definitions
            .into_iter()
            .map(|field| Definition {
                id: field.id.to_string(),
                key: field.key,
                label: field.label,
                kind: match field.kind {
                    ParameterKind::Choice => "choice",
                    ParameterKind::Toggle => "toggle",
                    ParameterKind::Text => "text",
                }
                .into(),
                options: field.options,
                default_value: field.default_value,
                default_source: field.default_source.map(|_| "targetLanguage".into()),
            })
            .collect();
        self.fields = state
            .fields
            .into_iter()
            .map(|f| Field {
                id: f.key,
                label: f.label,
                value: f.value,
                options: f
                    .options
                    .into_iter()
                    .map(|(id, label)| Choice {
                        id,
                        label,
                        enabled: true,
                    })
                    .collect(),
            })
            .collect();
        Some(())
    }
}
