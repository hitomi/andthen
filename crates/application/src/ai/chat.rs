//! Each GPUI snapshot shares immutable answers and attachment buffers with its session.
mod draft;
mod editor;
pub(super) use editor::tip_fields;
pub(super) mod media;

use super::{
    TurnId,
    session::{Reference, Session},
};
use std::{
    ops::Deref,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
};
use uuid::Uuid;

pub(super) type Notes =
    std::collections::HashMap<(Uuid, Option<std::ops::Range<usize>>), crate::notes::Save>;

fn uuid(id: TurnId) -> String {
    Uuid::from_bytes(id.bytes)
        .hyphenated()
        .encode_upper(&mut Uuid::encode_buffer())
        .to_owned()
}

/// Resolve the displayed turn, not a caller-supplied answer. Rendered text
/// can repeat, so a selection must come with the exact Markdown byte range.
pub fn selection(
    epoch: u64,
    id: &str,
    turn: &str,
    displayed: &Arc<String>,
    range: Option<std::ops::Range<usize>>,
) -> Option<crate::content::Selection> {
    use crate::workspace::DesktopWorkspace;
    let app = DesktopWorkspace::application()?;
    let session = app.conversations.get(TurnId {
        bytes: Uuid::parse_str(id).ok()?.into_bytes(),
    })?;
    if session.editor.borrow().as_ref()?.epoch != epoch {
        return None;
    }
    let key = Uuid::parse_str(turn).ok()?;
    let transcript = session.transcript.access();
    let index = transcript
        .refs
        .iter()
        .position(|r| r.id.bytes == *key.as_bytes())?;
    let row = transcript.rows.get(index)?;
    if row.running || !Arc::ptr_eq(displayed, &row.answer) {
        return None;
    }
    let input = row.content.as_ref()?;
    if !app.tasks.owns(input) {
        return None;
    }
    Some(match range {
        Some(range) => input.single()?.clone().fragment(range).ok()?.into(),
        None => input.clone(),
    })
}

/// A tip and an expanded window may be showing the same answer. Retry the
/// original write when either one saves the same passage again.
pub fn save_note(
    id: &str,
    turn: &str,
    input: crate::content::Selection,
) -> Result<crate::notes::Save, crate::workspace::tasks::Error> {
    use crate::workspace::{DesktopWorkspace, tasks::Error};
    let app = DesktopWorkspace::application().ok_or(Error::Retired)?;
    let session = app
        .conversations
        .get(TurnId {
            bytes: Uuid::parse_str(id)
                .map_err(|_| Error::Invalid)?
                .into_bytes(),
        })
        .ok_or(Error::Stale)?;
    let turn = Uuid::parse_str(turn).map_err(|_| Error::Invalid)?;
    let key = (turn, input.single().ok_or(Error::Invalid)?.range());
    let mut notes = session.notes.borrow_mut();
    let save = crate::notes::Save::submit(&app.tasks, notes.get(&key), || Ok(input))?;
    notes.insert(key, save.clone());
    Ok(save)
}

#[derive(Clone)]
pub struct Choice {
    pub id: String,
    pub label: String,
}
pub struct Field {
    pub id: String,
    pub label: String,
    pub value: String,
    pub options: Vec<Choice>,
}
#[derive(Clone)]
pub struct Picture {
    pub key: u64,
    pub title: String,
    pub png: Option<Arc<[u8]>>,
}
#[derive(Default)]
pub struct Pictures(pub(super) Vec<Picture>);

#[derive(Clone)]
pub struct Message {
    pub id: String,
    pub prompt: String,
    pub model: String,
    pub model_id: String,
    pub time: String,
    pub issue: String,
    pub running: bool,
    pub complete: bool,
    pub retry: bool,
    pub(super) image_count: usize,
}
#[derive(Clone)]
pub struct Turn {
    pub(super) message: Arc<Message>,
    pub answer: Arc<String>,
    // Set once the stream owner freezes a terminal answer or an archive
    // read verifies the exact committed output. A preview never has one.
    pub(super) content: Option<crate::content::Selection>,
    pub excluded: bool,
    pub images: Vec<Picture>,
}
impl Deref for Turn {
    type Target = Message;
    fn deref(&self) -> &Message {
        &self.message
    }
}

// Session and stream have independent native owners; their final releases
// need not be on the main actor. No lock is held across a host callback.
#[derive(Clone, Default)]
pub(super) struct History(Arc<Mutex<Transcript>>);

impl History {
    pub(super) fn access(&self) -> MutexGuard<'_, Transcript> {
        self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }
}

#[derive(Default)]
pub(super) struct Transcript {
    pub(super) refs: Vec<Reference>,
    pub(super) rows: Vec<Turn>,
}
impl Transcript {
    pub(super) fn push(&mut self, row: Reference, message: Message, answer: String) {
        self.refs.push(row);
        self.rows.push(Turn {
            message: Arc::new(message),
            answer: Arc::new(answer),
            content: None,
            excluded: false,
            images: Vec::new(),
        });
    }
    pub(super) fn append(&mut self, id: TurnId, text: &str) {
        if let Some(row) = self.refs.last_mut().filter(|r| r.id == id && r.running)
            && let Some(turn) = self.rows.last_mut()
        {
            row.has_answer |= !text.trim().is_empty();
            Arc::make_mut(&mut turn.answer).push_str(text);
        }
    }
    pub(super) fn finish(&mut self, id: TurnId, complete: bool, issue: String) {
        if let Some(row) = self.refs.last_mut().filter(|r| r.id == id && r.running)
            && let Some(turn) = self.rows.last_mut()
        {
            // A frame which observed a stream preview cannot select a new
            // terminal row even when the final packet had no extra bytes.
            Arc::make_mut(&mut turn.answer);
            row.running = false;
            row.complete = complete;
            let message = Arc::make_mut(&mut turn.message);
            message.running = false;
            message.complete = complete;
            message.issue = issue;
        }
    }
}

#[derive(Default)]
pub struct Chat {
    pub epoch: u64,
    pub id: String,
    pub title: String,
    pub model: String,
    pub model_id: String,
    pub question: String,
    pub issue: String,
    pub template: String,
    pub template_id: String,
    pub body: String,
    pub material: String,
    pub preview: String,
    pub draft: bool,
    pub can_ask: bool,
    pub expandable: bool,
    pub busy: bool,
    pub unsaved: bool,
    pub can_attach: bool,
    pub can_paste: bool,
    pub models: Vec<Choice>,
    pub templates: Vec<Choice>,
    pub fields: Vec<Field>,
    pub turns: Vec<Turn>,
    pub images: Vec<Picture>,
}
pub type Frame = Arc<Chat>;

impl Picture {
    pub(super) fn new(title: String, png: Option<Arc<[u8]>>) -> Self {
        static KEY: AtomicU64 = AtomicU64::new(1);
        Self {
            key: KEY.fetch_add(1, Ordering::Relaxed),
            title,
            png,
        }
    }
}
pub(super) fn live_frame(
    session: &Session,
    english: bool,
    busy: bool,
    unsaved: bool,
    issue: String,
    pictures: &[Picture],
) -> Frame {
    let journal = session.journal.borrow();
    let chat = Chat {
        id: uuid(session.id),
        title: journal.as_ref().and_then(|j| j.title()).unwrap_or_default(),
        question: session.draft.borrow().question.clone(),
        draft: journal.is_none(),
        can_attach: journal.is_none(),
        can_ask: journal.is_some() && session.recovery().is_none(),
        expandable: true,
        busy,
        unsaved,
        issue,
        ..Default::default()
    };
    project(session, chat, pictures, english)
}

fn project(session: &Session, mut result: Chat, pictures: &[Picture], english: bool) -> Frame {
    if result.draft {
        result.images = pictures.to_vec();
    } else {
        let transcript = session.transcript.access();
        let mut previews = pictures.iter();
        result.turns = transcript
            .rows
            .iter()
            .zip(&transcript.refs)
            .map(|(turn, row)| {
                let mut turn = turn.clone();
                turn.excluded = session.draft.borrow().excluded.contains(&row.id);
                turn.images = previews.by_ref().take(turn.image_count).cloned().collect();
                turn
            })
            .collect();
    }
    if let Some(active) = session.editor.borrow().as_ref() {
        editor::apply(session, active, &mut result, english);
    }
    if let Some(last) = result.turns.last().filter(|t| t.running) {
        result.model_id.clone_from(&last.model_id);
        result.model.clone_from(&last.model);
    }
    models(session, &mut result, english);
    Arc::new(result)
}

fn models(session: &Session, result: &mut Chat, english: bool) {
    if let Some(book) = super::service::Book::desktop() {
        let current = session.target.get();
        for model in book.targets(english) {
            let id = model.id.to_string().to_ascii_uppercase();
            if result.model.is_empty() && current == Some(model.id) {
                result.model_id.clone_from(&id);
                result.model.clone_from(&model.label);
            }
            result.models.push(Choice {
                id,
                label: format!("{} · {}", model.label, model.capability),
            });
        }
    }
}

#[cfg(test)]
pub(super) fn opening(session: &Session, english: bool) -> Option<Frame> {
    session.editor.borrow().as_ref()?;
    Some(live_frame(
        session,
        english,
        false,
        false,
        String::new(),
        &[],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::{Op, Receipt, Stream, StreamEvent};

    #[test]
    fn stream_handoff_keeps_old_frames_and_only_finishes_the_claimed_turn() {
        let id = TurnId { bytes: [1; 16] };
        let current = TurnId { bytes: [2; 16] };
        let owner = Session::new(id);
        let pictures = [Picture::new(
            "图".into(),
            Some(Arc::from(b"image".as_slice())),
        )];
        owner.transcript.access().push(
            Reference {
                id: current,
                running: true,
                complete: false,
                has_answer: false,
            },
            Message {
                id: uuid(current),
                model_id: uuid(id),
                prompt: "语文\0问题".into(),
                model: "模型".into(),
                time: "11:11".into(),
                issue: String::new(),
                running: true,
                complete: false,
                retry: false,
                image_count: 1,
            },
            String::new(),
        );
        let snapshot = |s: &Session| {
            project(
                s,
                Chat {
                    busy: true,
                    ..Default::default()
                },
                &pictures,
                false,
            )
        };
        let mut stream = Stream::new(current, 0.);
        stream.transcript = owner.transcript.clone();
        let drive = |event, text: &str| {
            stream.drive(current, event, text, 0.1, |effect, _| {
                if matches!(effect, Op::Finalize(_)) {
                    owner
                        .transcript
                        .access()
                        .finish(current, true, String::new());
                }
                Receipt {
                    revision: 0,
                    current: true,
                    ok: true,
                    tip: false,
                }
            });
        };
        drive(StreamEvent::Delta, "中文");
        let first = snapshot(&owner);
        drive(StreamEvent::Delta, " answer");
        drive(StreamEvent::Complete, "");
        drive(StreamEvent::Delta, "late");
        drop(stream);
        let last = snapshot(&owner);
        assert_eq!(first.turns[0].answer.as_str(), "中文");
        assert_eq!(last.turns[0].answer.as_str(), "中文 answer");
        assert!(last.turns[0].complete && !last.turns[0].running);
        assert_eq!(last.turns[0].prompt, "语文\0问题");
        assert!(Arc::ptr_eq(
            first.turns[0].images[0].png.as_ref().unwrap(),
            last.turns[0].images[0].png.as_ref().unwrap()
        ));
        owner.draft.borrow_mut().excluded.push(current);
        assert!(snapshot(&owner).turns[0].excluded);
        assert!(!first.turns[0].excluded);
    }
}
