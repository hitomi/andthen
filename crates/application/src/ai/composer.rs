//! The chat editor lives with the owning conversation. A native launcher lends
//! seed text once and retains pixels only. GPUI edits the same object consumed
//! by preview, submission, rebind and draft recovery.
use super::{
    TurnId,
    archive::FREE,
    delivery::{Attachment, Clipboard, Input},
    service::Book,
    session::{Action, LibraryInput, Origin, Session},
};
use crate::{editor::Entry, workspace::DesktopWorkspace};
use andthen_core::{
    actions::{inputs, library},
    intelligence::{TemplateUsage, template_allowed, template_references, template_usage},
};
use serde::Deserialize;
use std::{collections::HashMap, rc::Rc};
use uuid::Uuid;

type Values = HashMap<String, String>;

#[derive(Deserialize)]
struct Seed {
    selected: Option<Uuid>,
    supplied: bool,
    #[serde(flatten)]
    input: Input,
}

pub(super) struct Editor {
    pub template: Entry,
    pub fields: Values,
    pub arguments: Values,
    pub awaiting: bool,
    pub revision: u64,
    pub material_revision: u64,
    pub epoch: u64,
    edited: bool,
    tip_allowed: bool,
    pub english: bool,
}

#[repr(C)]
#[derive(Default)]
pub struct State {
    revision: u64,
    material_revision: u64,
    count: usize,
    parameters: usize,
    free: bool,
    has_text: bool,
    has_ocr: bool,
    can_offer: bool,
    tip: bool,
    awaiting: bool,
    answer: bool,
    edited: bool,
    fields: bool,
    text: bool,
    field_text: bool,
    image_title: bool,
    found: bool,
    changed: bool,
    preferred_changed: bool,
    changed_target: bool,
    has_target: bool,
    available: bool,
}

pub(super) fn nonblank(s: &str) -> bool {
    s.chars().any(|c| !c.is_whitespace() && c != '\u{200b}')
}
fn available(book: &Book, id: Uuid) -> Option<Entry> {
    book.inventory(|entries, _| entries.iter().find(|e| e.enabled_as(id)).cloned())?
}

fn free(input: &LibraryInput) -> Entry {
    library::free(
        input.text.as_deref().is_some_and(nonblank),
        !input.rows.is_empty(),
    )
    .into()
}

impl Editor {
    fn new(template: Entry, english: bool) -> Self {
        Self {
            template,
            english,
            fields: HashMap::new(),
            arguments: HashMap::new(),
            awaiting: false,
            tip_allowed: false,
            revision: 0,
            material_revision: 0,
            epoch: Uuid::new_v4().as_u128() as u64,
            edited: false,
        }
    }

    fn id(&self) -> Uuid {
        self.template.prompt().expect("prompt editor").0
    }
    pub(super) fn free(&self) -> bool {
        self.id().to_string() == FREE
    }
    fn replace(&mut self, target: Entry) {
        if self.template != target {
            if self
                .template
                .prompt()
                .map(|(id, _, body, parameters)| (id, body, parameters))
                != target
                    .prompt()
                    .map(|(id, _, body, parameters)| (id, body, parameters))
            {
                self.arguments.clear();
            }
            self.template = target;
            self.revision = self.revision.wrapping_add(1);
        }
    }
    pub(super) fn title(&self, en: bool) -> String {
        if self.free() {
            return if en { "New Chat" } else { "新对话" }.to_owned();
        }
        let (_, name, _, _) = self.template.prompt().expect("prompt editor");
        if en
            && library::builtin_prompts()
                .into_iter()
                .any(|p| Entry::from(p) == self.template)
        {
            crate::editor::menu::stock_title(name)
        } else {
            name
        }
        .to_owned()
    }
    fn usage(
        &self,
        book: &Book,
        next: &Entry,
        b: &LibraryInput,
        ocr: bool,
    ) -> Option<TemplateUsage> {
        let (_, _, body, fields) = next.prompt()?;
        let parameters = book.inventory(|_, language| {
            let language = self
                .fields
                .get("language")
                .filter(|_| template_references(body, "language"))
                .map_or(language, String::as_str);
            inputs(body, fields.to_vec(), Some(language))
        })?;
        let defaults = Values::new();
        let arguments = if next == &self.template {
            &self.arguments
        } else {
            &defaults
        };
        template_usage(
            body,
            &parameters,
            self.has_text(b),
            b.rows.len(),
            ocr,
            arguments,
        )
        .ok()
    }
    fn has_text(&self, b: &LibraryInput) -> bool {
        b.text
            .as_deref()
            .or_else(|| self.fields.get("text").map(String::as_str))
            .is_some_and(nonblank)
    }
    fn allows(&self, book: &Book, next: &Entry, b: &LibraryInput, tip: bool) -> bool {
        let ocr = b.ocr.as_deref().map(nonblank);
        if tip {
            return self
                .usage(book, next, b, ocr == Some(true))
                .is_some_and(|usage| usage.text_tool());
        }
        let Some((_, _, body, fields)) = next.prompt() else {
            return false;
        };
        book.inventory(|_, language| {
            let parameters = inputs(body, fields.to_vec(), Some(language));
            let available = if b.can_recognize() { Some(true) } else { ocr };
            template_allowed(body, &parameters, self.has_text(b), b.rows.len(), available)
        })
        .unwrap_or(false)
    }
    fn can_offer(&self, b: &LibraryInput) -> bool {
        self.tip_allowed && b.rows.is_empty() && b.text.as_deref().is_some_and(nonblank)
    }
}

pub(super) struct CaptureRequirements {
    pub needs_input: bool,
    pub recognize: bool,
}

impl Session {
    // A fresh capture may not have been recognized yet. Resolve the selected
    // parameters as if OCR succeeded before deciding whether to send pixels.
    pub(super) fn capture_requirements(&self, book: &Book) -> Option<CaptureRequirements> {
        let batch = self.batch.borrow();
        let source = batch.as_ref()?;
        let editor = self.editor.borrow();
        let editor = editor.as_ref()?;
        let usage = editor.usage(book, &editor.template, source, true)?;
        let needs_input = usage.contains("input")
            || (usage.contains("text") && !editor.has_text(source))
            || (usage.contains("app") && !source.app.as_deref().is_some_and(nonblank))
            || (usage.contains("url") && !source.url.as_deref().is_some_and(nonblank));
        let recognize = !source.ocr.as_deref().is_some_and(nonblank)
            && (usage.contains("ocr")
                || (template_references(editor.template.prompt()?.2, "ocr")
                    && usage.contains("image")
                        != editor
                            .usage(book, &editor.template, source, false)?
                            .contains("image")));
        Some(CaptureRequirements {
            needs_input,
            recognize,
        })
    }

    /// Archived requests retain their own template. A deleted or modified
    /// menu entry must never change the replay prompt or the chosen model.
    pub(super) fn resume_editor(&self, english: bool) -> Option<()> {
        let journal = self.journal.borrow();
        let data = journal.as_ref()?;
        let template: Entry = serde_json::from_value(data.template.as_ref().clone()).ok()?;
        template.prompt()?;
        self.editor.replace(Some(Editor::new(template, english)));
        Some(())
    }
    pub(super) fn prepare(
        &self,
        english: bool,
        selected: Option<Uuid>,
        arguments: Option<Values>,
        offer_actions: bool,
        editable: bool,
    ) -> Option<super::directory::Opening> {
        use andthen_core::intelligence::launch::{Prompt, andthen_ai_launch};
        let book = Book::desktop()?;
        let supplied = arguments.is_some();
        let found = self.compose(
            &book,
            Seed {
                selected,
                supplied,
                input: Input {
                    english,
                    arguments: arguments.unwrap_or_default(),
                    ..Default::default()
                },
            },
        )?;
        let state = self.state(&book, false);
        let shortcut = selected.is_some()
            && !editable
            && self
                .document
                .borrow()
                .as_ref()
                .is_some_and(|d| d.captures());
        if shortcut && !found {
            return None;
        }
        let editable = if shortcut {
            self.capture_requirements(&book)?.needs_input
        } else {
            editable
        };
        let choices =
            if offer_actions && selected.is_none() && !editable && state.can_offer && !state.answer
            {
                crate::editor::menu::Projection::text_actions(english)
            } else {
                vec![]
            };
        let plan = andthen_ai_launch(Prompt {
            selected: selected.is_some() && !editable,
            free: state.free,
            tip_capable: !editable && (state.tip || shortcut),
            offer_choices: !choices.is_empty(),
            has_fields: state.awaiting,
            supplied,
        });
        if plan.run {
            self.requested.set(Some(super::runner::Requested {
                settings: book.revision(),
                editor: state.revision,
                model: self.target.get(),
            }));
        }
        Some(super::directory::Opening {
            id: Uuid::from_bytes(self.id.bytes)
                .to_string()
                .to_ascii_uppercase(),
            tip: plan.tip,
            choices,
        })
    }

    fn compose(&self, book: &Book, mut seed: Seed) -> Option<bool> {
        if self.editor.borrow().is_some() || self.journal.borrow().is_some() {
            return None;
        }
        let mut existing = self.batch.borrow_mut();
        let source = existing.get_or_insert_with(|| {
            for (slot, row) in seed.input.images.iter_mut().enumerate() {
                row.attachment = Some(Attachment::Native(slot));
            }
            LibraryInput {
                shortcut: None,
                origin: Origin::Native(seed.input.origin),
                selection: seed.input.selection,
                text: seed.input.text,
                text_uses: seed.input.text_uses,
                app: seed.input.app,
                url: seed.input.url,
                ocr: seed.input.ocr,
                live_reader: false,
                source: seed.input.source,
                temporary: seed.input.temporary,
                rows: seed.input.images,
                sources: seed.input.apps,
            }
        });
        let selected = seed.selected.and_then(|id| available(book, id));
        let found = seed.selected.is_none() || selected.is_some();
        let template = selected.unwrap_or_else(|| free(source));
        let (id, _, body, fields) = template.prompt()?;
        let awaiting = !seed.supplied && !inputs(body, fields.to_vec(), None).is_empty();
        self.model_binding(book, id, true);
        self.editor.replace(Some(Editor {
            arguments: seed.input.arguments,
            awaiting,
            tip_allowed: !seed.input.capture && !seed.input.attached,
            ..Editor::new(template, seed.input.english)
        }));
        Some(found)
    }

    pub(super) fn populate(&self, input: &mut Input) -> Option<()> {
        let editor = self.editor.borrow();
        let e = editor.as_ref()?;
        input.template = serde_json::to_value(&e.template).ok()?;
        input.fields.clone_from(&e.fields);
        input.arguments.clone_from(&e.arguments);
        Some(())
    }

    fn state(&self, book: &Book, check: bool) -> State {
        let editor = self.editor.borrow();
        let Some(e) = editor.as_ref() else {
            return State::default();
        };
        let batch = self.batch.borrow();
        let empty = LibraryInput::default();
        let b = batch.as_ref().unwrap_or(&empty);
        let has_text = b.text.is_some();
        let text = b.text.as_deref().is_some_and(nonblank);
        let candidate = if check && !e.free() {
            available(book, e.id())
        } else {
            None
        };
        let binding = self.model_binding(book, e.id(), false);
        let d = self.draft.borrow();
        State {
            revision: e.revision,
            material_revision: e.material_revision,
            parameters: if e.awaiting {
                e.template
                    .prompt()
                    .map_or(0, |(_, _, body, p)| inputs(body, p.to_vec(), None).len())
            } else {
                0
            },
            free: e.free(),
            count: b.rows.len(),
            has_text,
            has_ocr: b.ocr.is_some(),
            text,
            tip: e.can_offer(b) && !e.free() && e.allows(book, &e.template, b, true),
            can_offer: e.can_offer(b),
            awaiting: e.awaiting,
            answer: b.origin == Origin::Answer,
            edited: nonblank(&d.question)
                || !e.arguments.is_empty()
                || e.fields.values().any(|s| nonblank(s))
                || e.edited && (text || !b.rows.is_empty()),
            fields: !e.fields.is_empty(),
            field_text: e.fields.get("text").is_some_and(|s| !s.is_empty()),
            image_title: b.rows.first().is_some_and(|row| !row.title.is_empty()),
            found: !check || e.free() || candidate.is_some(),
            changed: candidate.is_some_and(|candidate| candidate != e.template),
            preferred_changed: binding.preferred_changed,
            changed_target: binding.changed_target,
            has_target: binding.has_target,
            available: binding.available,
        }
    }

    /// Rebind only an idle draft. Completed conversations and in-flight
    /// submissions stay bound to their original service and prompt snapshots.
    pub(super) fn rebind(&self, book: &Book) -> bool {
        if self.journal.borrow().is_some() || self.running.borrow().is_some() {
            return true;
        }
        let state = self.state(book, true);
        if !state.found {
            return false;
        }
        if !state.changed && !state.preferred_changed && state.has_target && state.available {
            return true;
        }
        let id = self.editor.borrow().as_ref().map(Editor::id);
        id.is_some_and(|id| self.choose(book, id, false, true))
    }

    pub(super) fn images_changed(&self) {
        if let Some(e) = self.editor.borrow_mut().as_mut() {
            e.revision = e.revision.wrapping_add(1);
            e.material_revision = e.material_revision.wrapping_add(1);
            e.edited = true;
            if e.free()
                && let Some(b) = self.batch.borrow().as_ref()
            {
                e.replace(free(b));
            }
        }
    }

    pub(super) fn choose(&self, book: &Book, id: Uuid, tip: bool, rebind: bool) -> bool {
        if self.running.borrow().is_some() || self.journal.borrow().is_some() {
            return false;
        }
        let b = self.batch.borrow();
        let Some(b) = b.as_ref() else { return false };
        let Some(next) = (if id.to_string() == FREE {
            Some(free(b))
        } else {
            available(book, id)
        }) else {
            return false;
        };
        let Some((_, _, body, fields)) = next.prompt() else {
            return false;
        };
        let mut editor = self.editor.borrow_mut();
        let Some(e) = editor.as_mut() else {
            return false;
        };
        if tip {
            if !e.free() || !e.can_offer(b) || !next.pinned() || !e.allows(book, &next, b, true) {
                return false;
            }
        } else if !rebind && id.to_string() != FREE && !e.allows(book, &next, b, false) {
            return false;
        }
        e.awaiting =
            (tip || (rebind && e.awaiting)) && !inputs(body, fields.to_vec(), None).is_empty();
        e.replace(next);
        self.model_binding(book, id, true);
        true
    }

    pub(super) fn edit(&self, book: &Book, op: &str, value: &str) -> Option<&'static str> {
        if op == "chat.send" {
            if self.running.borrow().is_some() {
                return None;
            }
            if self.set_question(value)
                && let Some(editor) = self.editor.borrow_mut().as_mut()
            {
                editor.revision = editor.revision.wrapping_add(1);
            }
            return Some("chat.submit");
        }
        if op == "chat.model" {
            return self
                .select_model(book, value.parse().ok()?)
                .then_some("chat.modelChanged");
        }
        if op == "chat.template" {
            return self
                .choose(book, value.parse().ok()?, false, false)
                .then_some("chat.templateChanged");
        }
        let transcript = self.transcript.access();
        let facts = super::session::Facts {
            busy: self.running.borrow().is_some(),
            committed: self.journal.borrow().is_some(),
            ..Default::default()
        };
        let command = self
            .draft
            .borrow_mut()
            .command(self.id, facts, &transcript.refs, op, value);
        let mut editor = self.editor.borrow_mut();
        let e = editor.as_mut()?;
        match command.action {
            Action::Field => {
                e.fields.insert(command.key, command.text);
            }
            Action::Parameter => {
                let (_, _, body, p) = e.template.prompt()?;
                if !inputs(body, p.to_vec(), None)
                    .iter()
                    .any(|field| field.key == command.key)
                {
                    return None;
                }
                e.arguments.insert(command.key, command.text);
            }
            Action::None if command.changed => {}
            _ => return None,
        }
        e.revision = e.revision.wrapping_add(1);
        Some(if facts.committed {
            "chat.edited"
        } else {
            "chat.draftEdited"
        })
    }
}

pub(super) fn owner(id: &str) -> Option<Rc<Session>> {
    let key = Uuid::parse_str(id).ok()?;
    DesktopWorkspace::conversations()?.get(TurnId {
        bytes: key.into_bytes(),
    })
}

/// No field contents go through the platform event queue. A stale menu cannot
/// edit a replacement conversation with the same persisted UUID.
pub fn route(epoch: u64, id: &str, op: &str, value: &str) -> Option<&'static str> {
    let s = owner(id)?;
    if !s.editor.borrow().as_ref().is_some_and(|e| e.epoch == epoch) {
        return None;
    }
    s.edit(Book::desktop()?.as_ref(), op, value)
}

pub fn tip_values(id: &str, json: &str) -> bool {
    let Some(s) = owner(id) else { return false };
    if s.journal.borrow().is_some() || s.running.borrow().is_some() {
        return false;
    }
    let mut editor = s.editor.borrow_mut();
    let Some(e) = editor.as_mut().filter(|e| e.awaiting) else {
        return false;
    };
    let Ok(args) = serde_json::from_str::<Values>(json) else {
        return false;
    };
    e.arguments = args;
    e.revision = e.revision.wrapping_add(1);
    true
}

pub(super) enum Supplement<'a> {
    Paste(Clipboard),
    Ocr(&'a str),
}

pub(super) fn install(s: &Session, value: Supplement<'_>) -> bool {
    if s.journal.borrow().is_some() || s.running.borrow().is_some() {
        return false;
    }
    let mut editor = s.editor.borrow_mut();
    let Some(e) = editor.as_mut() else {
        return false;
    };
    let mut batch = s.batch.borrow_mut();
    let Some(b) = batch.as_mut() else {
        return false;
    };
    match value {
        Supplement::Paste(clip)
            if b.text.is_none()
                && clip.authorized()
                && clip.text.as_deref().is_some_and(nonblank) =>
        {
            b.app = clip.app;
            b.url = None;
            b.text = clip.text;
            b.text_uses = clip.uses;
            for key in ["app", "url", "text"] {
                e.fields.remove(key);
            }
            e.edited = true;
            if e.free() {
                e.replace(free(b))
            }
        }
        Supplement::Ocr(text) if b.ocr.is_none() => {
            b.ocr = Some(text.to_owned());
            if let [image] = b.rows.as_mut_slice() {
                image.fields.ocr.clone_from(&b.ocr);
            }
            b.temporary = true;
        }
        _ => return false,
    }
    e.revision = e.revision.wrapping_add(1);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use andthen_storage::live::Live;
    use serde_json::json;

    fn fixture(run: impl FnOnce(&Book, &Session)) {
        let root = std::env::temp_dir().join(format!("andthen-compose-{}", Uuid::new_v4()));
        let store = Live::open(&root, false, 1 << 20).unwrap();
        let book = Book::open(store, &[]).unwrap();
        run(&book, &Session::new(TurnId { bytes: [7; 16] }));
        drop(book);
        std::fs::remove_dir_all(root).unwrap();
    }

    fn seed(selected: Option<Uuid>) -> Seed {
        serde_json::from_value(json!({
            "origin":"划词","text":"中文\u{0}e\u{301}","selected":selected,
            "supplied":false,"apps":[],"images":[],
            "arguments":{},"capture":false,"attached":false,"english":true
        }))
        .unwrap()
    }

    #[test]
    fn native_images_need_no_catalog_identity_or_template_snapshot() {
        fixture(|book, s| {
            let capture = serde_json::from_value(json!({
                "origin":"截图","supplied":false,"apps":[],"arguments":{},
                "images":[{"title":"选区","inline":true}],
                "capture":true,"attached":true,"english":false
            }))
            .unwrap();
            assert_eq!(s.compose(book, capture), Some(true));
            let state = s.state(book, true);
            assert!(state.free && !state.tip && state.count == 1);
            let input = s.batch.borrow();
            let image = &input.as_ref().unwrap().rows[0];
            assert!(matches!(&image.attachment, Some(Attachment::Native(0))));
            assert!(image.id.is_none() && image.link.record.is_none());
            assert_eq!(image.title, "选区");
        });
    }

    #[test]
    fn one_editor_owns_question_template_and_raw_parameter_values() {
        fixture(|book, s| {
            let key = library::builtin_prompts()[0].id;
            assert_eq!(s.compose(book, seed(None)), Some(true));
            assert!(s.state(book, false).free);
            assert!(s.choose(book, key, true, false));
            let state = s.state(book, false);
            assert!(state.awaiting && state.tip && !state.free);
            assert_eq!(state.parameters, 1);
            assert_eq!(s.compose(book, seed(None)), None);
            assert_eq!(
                s.edit(book, "chat.field", r#"{"key":"param.unknown","text":"x"}"#),
                None
            );
            let raw = "日语";
            let pair = json!({"key":"param.language","text":raw}).to_string();
            assert_eq!(s.edit(book, "chat.field", &pair), Some("chat.draftEdited"));
            assert_eq!(
                s.edit(book, "chat.question", "问题"),
                Some("chat.draftEdited")
            );
            assert_eq!(s.edit(book, "chat.send", "最终问题"), Some("chat.submit"));
            assert_eq!(s.draft.borrow().question, "最终问题");
            let mut input = Input::default();
            s.populate(&mut input).unwrap();
            assert_eq!(input.arguments["language"], raw);
            assert_eq!(input.template["id"], key.to_string());
            assert!(s.edit(book, "chat.template", FREE).is_some());
            s.populate(&mut input).unwrap();
            assert!(input.arguments.is_empty());
            assert_eq!(input.template["body"], "{{text}}\n{{input}}");
            assert_eq!(
                s.batch.borrow().as_ref().unwrap().text.as_deref(),
                Some("中文\u{0}e\u{301}")
            );
        });
    }

    #[test]
    fn offered_text_tool_rechecks_the_selected_parameter_branch() {
        fixture(|book, s| {
            let key = Uuid::new_v4();
            let entry = serde_json::from_value(json!({
                "id": key, "name": "Translate", "pinned": true,
                "body": "{% if param.mode == \"ask\" %}{{ input }}{% else %}{{ text }}{% endif %}",
                "parameters": [{
                    "id": Uuid::new_v4(), "label": "Mode", "key": "mode",
                    "kind": "choice", "options": ["auto", "ask"], "defaultValue": "auto"
                }]
            }))
            .unwrap();
            book.commit_actions(&book.templates().unwrap(), &[entry])
                .unwrap();
            let mut opening = seed(Some(key));
            opening.supplied = true;
            opening.input.arguments.insert("mode".into(), "ask".into());
            assert_eq!(s.compose(book, opening), Some(true));
            assert!(!s.state(book, false).tip);
            let pair = json!({"key":"param.mode","text":"auto"}).to_string();
            assert_eq!(s.edit(book, "chat.field", &pair), Some("chat.draftEdited"));
            assert!(s.state(book, false).tip);
        });
    }

    #[test]
    fn saved_sources_override_native_seed_and_invalid_template_never_auto_runs() {
        fixture(|book, s| {
            s.batch.replace(Some(LibraryInput {
                text: Some("a".into()),
                origin: Origin::Clipboard,
                ..Default::default()
            }));
            assert_eq!(s.compose(book, seed(Some(Uuid::new_v4()))), Some(false));
            let state = s.state(book, true);
            assert!(state.free && !state.tip && !state.awaiting);
            assert_eq!(
                s.batch.borrow().as_ref().unwrap().text.as_deref(),
                Some("a")
            );
            assert!(!s.choose(book, Uuid::new_v4(), true, false));
            assert!(s.state(book, true).free);
        });
    }
}
