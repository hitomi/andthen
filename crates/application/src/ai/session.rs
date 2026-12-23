//! Live, per-conversation state shared by library and floating chat. Commands
//! resolve stable turn identities before any native editor or I/O is touched.
use andthen_core::intelligence::{
    TurnId,
    request::{Call, Input, Transition, andthen_call_step},
};
use serde::Deserialize;
use std::collections::HashSet;

use std::{cell::RefCell, rc::Rc};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use super::delivery::{Attachment, Link, Material};

#[derive(Default, Clone, PartialEq, Eq)]
pub(crate) enum Origin {
    #[default]
    Library,
    Ocr,
    Answer,
    Clipboard,
    Native(String),
}

#[derive(Default)]
pub(crate) struct LibraryInput {
    pub shortcut: Option<(Uuid, Uuid, u64)>,
    pub selection: Option<crate::content::Selection>,
    pub text: Option<String>,
    pub app: Option<String>,
    pub url: Option<String>,
    pub ocr: Option<String>,
    /// A sealed document can supply a reader until its attachment list changes.
    pub live_reader: bool,
    pub origin: Origin,
    pub temporary: bool,
    pub source: Link,
    pub rows: Vec<Material>,
    pub sources: Vec<String>,
}

impl LibraryInput {
    pub(super) fn can_recognize(&self) -> bool {
        self.live_reader
            && matches!(self.rows.as_slice(), [one] if matches!(one.attachment, Some(Attachment::Native(0))))
    }

    pub(super) fn apply(&self, input: &mut super::delivery::Input) {
        input.selection.clone_from(&self.selection);
        input.images.clone_from(&self.rows);
        input.apps.clone_from(&self.sources);
        input.temporary = self.temporary;
        input.origin = match &self.origin {
            Origin::Library => "资料库",
            Origin::Ocr => "OCR",
            Origin::Answer => "回答",
            Origin::Clipboard => "剪贴板",
            Origin::Native(label) => label,
        }
        .to_owned();
        input.source.clone_from(&self.source);
        input.ocr.clone_from(&self.ocr);
        if self.text.is_some() || input.text.is_none() {
            input.text.clone_from(&self.text);
            input.app.clone_from(&self.app);
            input.url.clone_from(&self.url);
        } else if !self.rows.is_empty() {
            // Pasting supplemental text into an image question replaces the
            // active app/URL, while keeping the source image attribution.
            input.apps.extend(self.app.iter().cloned());
        }
    }

    // An explicitly selected OCR fragment belongs to the text selection,
    // independently of attachments added later or the window it came from.
    fn selected_ocr(&self) -> bool {
        self.selection.as_ref().is_some_and(|selection| {
            selection
                .items()
                .iter()
                .any(|item| item.representation() == crate::content::Representation::OcrText)
        })
    }

    // Keep source metadata on its own attachment, even while the user
    // reorders it alongside inline uploads. Only independent text stays
    // in the draft selection. Image bindings come from the final rows.
    pub(super) fn bind_images(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        if !self.selected_ocr()
            && let [row] = self.rows.as_mut_slice()
        {
            if self.text.is_none() {
                row.fields.app = self.app.take();
                row.fields.url = self.url.take();
            }
            row.fields.ocr = self.ocr.take();
        }
        self.changed_images();
    }

    pub(super) fn changed_images(&mut self) {
        self.live_reader = false;
        let single = match self.rows.as_slice() {
            [row] => Some(row),
            _ => None,
        };
        if !self.selected_ocr() {
            self.ocr = single.and_then(|row| row.fields.ocr.clone());
            self.source = single.map(|row| row.link.clone()).unwrap_or_default();
            if self.text.is_none() {
                self.app = single.and_then(|row| row.fields.app.clone());
                self.url = single.and_then(|row| row.fields.url.clone());
            }
        }
    }

    // The native file picker keeps only inline bytes. Their slot is stable
    // when the user moves them across stored originals in the ordered draft.
    pub(crate) fn append(&mut self, titles: Vec<String>) {
        let next = self
            .rows
            .iter()
            .filter(|row| matches!(row.attachment, Some(Attachment::Native(_))))
            .count();
        self.rows.extend(
            titles
                .into_iter()
                .enumerate()
                .map(|(index, title)| Material {
                    title,
                    link: Link::default(),
                    inline: true,
                    id: None,
                    fields: Default::default(),
                    attachment: Some(Attachment::Native(next + index)),
                }),
        );
    }
    pub(super) fn edit(&mut self, command: &mut Command) {
        let mut removed = 0;
        if command.action == Action::Swap {
            self.rows.swap(command.index, command.other);
        } else if let Some(Attachment::Native(slot)) = self.rows.remove(command.index).attachment {
            removed = slot + 1;
            for row in &mut self.rows {
                if let Some(Attachment::Native(other)) = &mut row.attachment
                    && *other > slot
                {
                    *other -= 1;
                }
            }
        }
        // The edited draft is now the user's new ordered selection.
        let offset = self.selection.as_ref().map_or(0, |s| s.items().len());
        if let Some(selection) = self.selection.as_ref()
            && let Ok(rebound) = crate::content::Selection::new(selection.items().to_vec())
        {
            self.selection = Some(rebound);
        }
        for (slot, row) in self.rows.iter_mut().enumerate() {
            row.fields.position = Some(offset + slot);
        }
        self.changed_images();
        command.index = self.rows.len();
        command.other = removed;
    }
}

pub struct Session {
    pub(super) instance: Uuid,
    pub(super) unverified: RefCell<Option<(Uuid, super::archive::Journal)>>,
    pub(super) document: RefCell<Option<super::runner::document::Document>>,
    pub(super) requested: std::cell::Cell<Option<super::runner::Requested>>,
    pub(super) managed: std::cell::Cell<bool>,
    pub(super) editor: RefCell<Option<super::composer::Editor>>,
    pub(super) batch: RefCell<Option<LibraryInput>>,
    pub(super) id: TurnId,
    pub(super) target: std::cell::Cell<Option<Uuid>>,
    pub(super) preferred: std::cell::Cell<Option<Uuid>>,
    pub(super) transcript: super::chat::History,
    pub(super) notes: RefCell<super::chat::Notes>,
    pub(super) delivery: RefCell<Option<Rc<super::delivery::Driver>>>,
    pub(super) journal: RefCell<Option<super::archive::Journal>>,
    pub(super) running: RefCell<Option<Rc<super::run::Run>>>,
    pub(super) draft: RefCell<Draft>,
    pub(super) labels: RefCell<Option<super::directory::Labels>>,
}

impl Session {
    pub fn set_question(&self, value: &str) -> bool {
        self.draft.borrow_mut().set_question(value)
    }
    pub fn set_excluded(&self, ids: &[TurnId]) {
        let mut draft = self.draft.borrow_mut();
        draft.excluded.clear();
        draft.excluded.extend_from_slice(ids);
    }
    pub fn new(id: TurnId) -> Self {
        Self {
            instance: Uuid::new_v4(),
            unverified: RefCell::default(),
            id,
            document: Default::default(),
            requested: Default::default(),
            managed: Default::default(),
            editor: Default::default(),
            batch: Default::default(),
            target: Default::default(),
            preferred: Default::default(),
            transcript: Default::default(),
            notes: RefCell::default(),
            delivery: RefCell::default(),
            journal: RefCell::default(),
            running: RefCell::default(),
            draft: RefCell::new(Draft::new(id)),
            labels: RefCell::default(),
        }
    }
}

pub(super) struct Draft {
    id: TurnId,
    pub question: String,
    pub excluded: Vec<TurnId>,
    pub call: Call,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Facts {
    pub busy: bool,
    pub unsaved: bool,
    pub committed: bool,
    pub reading: bool,
    pub capture: bool,
    pub material_text: bool,
    pub images: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Reference {
    pub id: TurnId,
    pub running: bool,
    pub complete: bool,
    pub has_answer: bool,
}

#[repr(u32)]
#[derive(Default, Debug, PartialEq, Eq, Clone, Copy)]
pub enum Action {
    #[default]
    None,
    Settings,
    Manage,
    Send,
    Stop,
    Save,
    Model,
    Template,
    Paste,
    Add,
    Remove,
    Swap,
    Parameter,
    Field,
    Retry,
}

#[derive(Default)]
pub struct Command {
    pub action: Action,
    pub changed: bool,
    pub refresh: bool,
    pub index: usize,
    pub other: usize,
    pub key: String,
    pub text: String,
}

#[derive(Deserialize)]
struct Pair {
    key: String,
    text: String,
}

impl Draft {
    pub fn new(id: TurnId) -> Self {
        Self {
            id,
            question: String::new(),
            excluded: Vec::new(),
            call: Call {
                id,
                stage: 0,
                revision: 0,
                retry: false,
            },
        }
    }
    pub fn step(&mut self, event: u32, input: Input) -> Transition {
        let transition = andthen_call_step(self.call, event, input);
        self.call = transition.state;
        transition
    }

    pub fn set_question(&mut self, text: &str) -> bool {
        if self.question == text {
            return false;
        }
        self.question.clear();
        self.question.push_str(text);
        true
    }

    pub fn command(
        &mut self,
        id: TurnId,
        facts: Facts,
        turns: &[Reference],
        op: &str,
        value: &str,
    ) -> Command {
        self.reduce(id, facts, turns, op, value).unwrap_or_default()
    }

    fn reduce(
        &mut self,
        id: TurnId,
        facts: Facts,
        turns: &[Reference],
        op: &str,
        value: &str,
    ) -> Option<Command> {
        if self.id != id {
            return None;
        }
        let mut result = Command::default();
        let can_submit = !facts.busy && !facts.unsaved && !facts.reading;
        let editable = !facts.committed && !facts.busy && !facts.reading;
        let image_edit = editable && !facts.capture;
        result.action = match op {
            "chat.settings" => Action::Settings,
            "chat.manage" => Action::Manage,
            "chat.question" => {
                result.changed = self.set_question(value);
                result.refresh = result.changed && !facts.committed;
                Action::None
            }
            "chat.send" if can_submit => {
                result.changed = self.set_question(value);
                Action::Send
            }
            "chat.stop" if facts.busy => Action::Stop,
            "chat.save" if facts.unsaved && !facts.busy && facts.committed => Action::Save,
            "chat.model" if !facts.busy && !facts.reading => {
                result.key = value.to_owned();
                Action::Model
            }
            "chat.template" if editable => {
                result.key = value.to_owned();
                Action::Template
            }
            "chat.paste" if image_edit && !facts.material_text => Action::Paste,
            "chat.images" if image_edit && value == "add" => Action::Add,
            "chat.images" if image_edit => {
                let pair: Pair = serde_json::from_str(value).ok()?;
                let i = pair.key.parse::<usize>().ok()?;
                if i >= facts.images {
                    return None;
                }
                result.index = i;
                result.refresh = true;
                match pair.text.as_str() {
                    "remove" => Action::Remove,
                    "up" if i > 0 => {
                        result.other = i - 1;
                        Action::Swap
                    }
                    "down" if i + 1 < facts.images => {
                        result.other = i + 1;
                        Action::Swap
                    }
                    _ => return None,
                }
            }
            "chat.field" if editable => {
                let pair: Pair = serde_json::from_str(value).ok()?;
                result.text = pair.text;
                result.refresh = true;
                match pair.key.strip_prefix("param.") {
                    Some(key) if !key.is_empty() => {
                        result.key = key.to_owned();
                        Action::Parameter
                    }
                    _ if matches!(pair.key.as_str(), "text" | "language" | "app" | "url") => {
                        result.key = pair.key;
                        Action::Field
                    }
                    _ => return None,
                }
            }
            "chat.retry" | "chat.context" if facts.committed => {
                let pair: Pair = serde_json::from_str(value).ok()?;
                let target = Uuid::parse_str(&pair.key).ok()?;
                let index = turns
                    .iter()
                    .position(|t| t.id.bytes == *target.as_bytes())?;
                let turn = turns[index];
                if turn.running {
                    return None;
                }
                result.index = index;
                result.text = pair.text;
                match op {
                    "chat.retry" if can_submit => {
                        result.key = target.to_string();
                        Action::Retry
                    }
                    "chat.context" if !facts.busy && turn.complete => {
                        if let Some(i) = self.excluded.iter().position(|&id| id == turn.id) {
                            self.excluded.swap_remove(i);
                        } else {
                            self.excluded.push(turn.id);
                        }
                        result.changed = true;
                        Action::None
                    }
                    _ => return None,
                }
            }
            _ => return None,
        };
        Some(result)
    }
}

#[derive(Default, Deserialize)]
pub struct Attribution {
    pub history: Vec<String>,
    pub material: Vec<String>,
    pub app: Option<String>,
    pub clipboard: Option<String>,
    pub replay: Option<Vec<String>>,
}
impl Attribution {
    pub fn sources(self) -> Vec<String> {
        // Preserve retry order, including duplicates. For a new request,
        // keep the first spelling of canonically equivalent source names.
        if let Some(snapshot) = self.replay {
            return snapshot;
        }
        let mut seen = HashSet::new();
        self.history
            .into_iter()
            .chain(self.material)
            .chain(self.app)
            .chain(self.clipboard)
            .filter(|name| seen.insert(name.nfc().collect::<String>()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn batch_order_is_independent_of_native_picker_slots() {
        let mut batch = LibraryInput {
            rows: vec![Material {
                title: "stored".into(),
                inline: false,
                id: Some("a".into()),
                link: Link::default(),
                fields: Default::default(),
                attachment: None,
            }],
            ..Default::default()
        };
        batch.append(vec!["A".into(), "B".into()]);
        let mut cmd = Command {
            action: Action::Swap,
            index: 0,
            other: 2,
            ..Command::default()
        };
        batch.edit(&mut cmd);
        assert_eq!((cmd.index, cmd.other), (3, 0));
        assert!(matches!(
            batch.rows[0].attachment,
            Some(Attachment::Native(1))
        ));
        let mut cmd = Command {
            action: Action::Remove,
            index: 1,
            ..Command::default()
        };
        batch.edit(&mut cmd);
        assert_eq!((cmd.index, cmd.other), (2, 1));
        assert!(matches!(
            batch.rows[0].attachment,
            Some(Attachment::Native(0))
        ));
        assert_eq!(batch.rows[0].title, "B");
        assert_eq!(batch.rows[1].title, "stored");
    }

    use super::*;

    fn id(i: u8) -> TurnId {
        TurnId { bytes: [i; 16] }
    }
    fn data(id: TurnId, text: &str) -> String {
        serde_json::json!({"key":Uuid::from_bytes(id.bytes).to_string(),"text":text}).to_string()
    }

    #[test]
    fn raw_question_edits_are_byte_exact_and_survive_stale_command_delivery() {
        let mut s = Draft::new(id(1));
        let facts = Facts::default();
        let ask = s.command(id(1), facts, &[], "chat.question", "汉字\0e\u{301}");
        assert!(ask.changed && ask.refresh);
        assert!(
            !s.command(id(1), facts, &[], "chat.question", "汉字\0e\u{301}")
                .changed
        );
        assert!(!s.command(id(2), facts, &[], "chat.send", "wrong").changed);
        assert_eq!(s.question, "汉字\0e\u{301}");
        let submitted = s.command(id(1), facts, &[], "chat.send", "汉字\0é");
        assert_eq!(submitted.action, Action::Send);
        assert!(submitted.changed);
        for busy in [
            Facts {
                busy: true,
                ..facts
            },
            Facts {
                unsaved: true,
                ..facts
            },
            Facts {
                reading: true,
                ..facts
            },
        ] {
            assert_eq!(
                s.command(id(1), busy, &[], "chat.send", "late").action,
                Action::None
            );
            assert_eq!(s.question, "汉字\0é");
        }
    }

    #[test]
    fn archived_turn_commands_use_identity_and_current_completion() {
        let mut s = Draft::new(id(1));
        let facts = Facts {
            committed: true,
            ..Facts::default()
        };
        let first = Reference {
            id: id(2),
            running: false,
            complete: true,
            has_answer: true,
        };
        let rows = [
            first,
            Reference {
                id: id(3),
                running: true,
                complete: false,
                ..first
            },
        ];
        let value = data(first.id, "节选");
        assert!(
            s.command(id(1), facts, &rows, "chat.context", &value)
                .changed
        );
        assert!(s.excluded == [first.id]);
        assert_eq!(
            s.command(id(1), facts, &rows, "chat.retry", &value).action,
            Action::Retry
        );
        assert_eq!(
            s.command(id(1), facts, &rows, "chat.pin", &value).action,
            Action::None
        );
        assert_eq!(
            s.command(id(1), facts, &rows, "chat.retry", &data(id(3), ""))
                .action,
            Action::None
        );
        assert_eq!(
            s.command(id(1), facts, &rows, "chat.copy", &data(id(4), ""))
                .action,
            Action::None
        );
        assert!(
            !s.command(
                id(1),
                Facts {
                    busy: true,
                    ..facts
                },
                &rows,
                "chat.context",
                &value
            )
            .changed
        );
        assert!(
            s.command(id(1), facts, &rows, "chat.context", &value)
                .changed
        );
        assert!(s.excluded.is_empty());
    }

    #[test]
    fn image_actions_are_checked_before_returning_native_indices() {
        let mut s = Draft::new(id(1));
        let facts = Facts {
            images: 2,
            ..Facts::default()
        };
        let msg = r#"{"key":"1","text":"up"}"#;
        let order = s.command(id(1), facts, &[], "chat.images", msg);
        assert_eq!(
            (order.action, order.index, order.other),
            (Action::Swap, 1, 0)
        );
        for blocked in [
            Facts { images: 1, ..facts },
            Facts {
                capture: true,
                ..facts
            },
            Facts {
                committed: true,
                ..facts
            },
        ] {
            assert_eq!(
                s.command(id(1), blocked, &[], "chat.images", msg).action,
                Action::None
            );
        }
        assert_eq!(
            s.command(
                id(1),
                facts,
                &[],
                "chat.field",
                r#"{"key":"param.test","text":"原文"}"#
            )
            .action,
            Action::Parameter
        );
        assert_eq!(
            s.command(
                id(1),
                facts,
                &[],
                "chat.field",
                r#"{"key":"clipboard","text":"原文"}"#
            )
            .action,
            Action::None
        );
    }

    #[test]
    fn source_names_compare_canonically_but_replay_preserves_the_recorded_sequence() {
        let labels = Attribution {
            history: vec!["e\u{301}".into()],
            material: vec!["é".into(), "文档".into()],
            app: Some("文档".into()),
            clipboard: Some("网页".into()),
            replay: None,
        };
        assert_eq!(labels.sources(), ["e\u{301}", "文档", "网页"]);
        let frozen = Attribution {
            history: vec!["new".into()],
            replay: Some(vec!["old".into(), "old".into()]),
            ..Default::default()
        };
        assert_eq!(frozen.sources(), ["old", "old"]);
    }
}
