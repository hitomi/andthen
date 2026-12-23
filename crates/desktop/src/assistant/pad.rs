//! The assistant reads a live Rust draft. Jobs report to whichever window
//! owns that draft when the result arrives.
use super::*;
use andthen_application::editor::pad;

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
        self.choices = state.choices;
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
        self.definitions = state.definitions;
        self.fields = state.fields;
        Some(())
    }
}
