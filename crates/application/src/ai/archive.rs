//! Durable chats and validated background reads for the library.
//! Completed rows are immutable and shared by the session, wire request
//! and any in-flight progress write. No image payload belongs in a transcript.

use super::{TurnId, chat::Message, session::Reference, session::Session};
use crate::{
    content::ContentRef, content::Reader, content::Selection, workspace::DesktopWorkspace,
};
use andthen_storage::content::TurnRecovery;
use andthen_storage::documents::{Catalog, ChatTurn, ChatWrite};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;
use uuid::Uuid;

const DAMAGED: i32 = -2;
pub(super) const EPOCH: f64 = 978_307_200.;
pub(super) const FREE: &str = "00000000-0000-4000-8000-000000000000";

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Image {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) id: Option<String>,
    pub(super) title: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Prompt {
    pub(super) before: String,
    pub(super) images: Vec<Image>,
    pub(super) after: String,
}
impl Prompt {
    fn display(&self, english: bool) -> String {
        let n = self.images.len();
        let image = match n {
            0 => String::new(),
            _ if english => format!("[Images · {n}]"),
            _ => format!("〔{n} 张图片〕"),
        };
        format!("{}{image}{}", self.before, self.after)
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Debug)]
pub(super) enum Status {
    #[serde(rename = "生成中")]
    Running,
    #[serde(rename = "已完成")]
    Complete,
    #[serde(rename = "已停止")]
    Stopped,
    #[serde(rename = "失败")]
    Failed,
    #[serde(rename = "已中断")]
    Interrupted,
}
impl Status {
    fn label(&self) -> &'static str {
        match self {
            Self::Running => "生成中",
            Self::Complete => "已完成",
            Self::Stopped => "已停止",
            Self::Failed => "失败",
            Self::Interrupted => "已中断",
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Turn {
    #[serde(skip)]
    pub(super) recovery: Option<TurnRecovery>,
    #[serde(skip)]
    pub(super) inputs: Option<andthen_core::content::Selection>,
    #[serde(default)]
    pub(super) definition: u64,
    pub(super) id: String,
    pub(super) created: f64,
    pub(super) target: Value,
    pub(super) prompt: Prompt,
    pub(super) context: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) retry_of: Option<String>,
    pub(super) status: Status,
    pub(super) answer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) failure: Option<String>,
    pub(super) sources: Vec<String>,
}
impl Turn {
    fn project(&self, session: &Session, id: TurnId, time: String, english: bool) {
        let running = self.status == Status::Running && self.recovery.is_none();
        let complete = self.status == Status::Complete;
        let issue = if let Some(recovery) = self.recovery {
            match (recovery, english) {
                (TurnRecovery::Snapshot, true) => "Unfinished at backup time. Preview only.",
                (TurnRecovery::Snapshot, false) => "备份时尚未完成，仅供预览。",
                (_, true) => "Interrupted. Authorize saving to use this answer.",
                (_, false) => "接收已中断。请重新授权保存后使用回答。",
            }
            .to_owned()
        } else if running || complete {
            String::new()
        } else {
            self.failure.clone().unwrap_or_else(|| {
                match (&self.status, english) {
                    (Status::Stopped, true) => "Stopped",
                    (Status::Failed, true) => "Failed",
                    (Status::Interrupted, true) => "Interrupted",
                    _ => self.status.label(),
                }
                .to_owned()
            })
        };
        session.transcript.access().push(
            Reference {
                id,
                running,
                complete,
                has_answer: self.recovery.is_none() && !self.answer.trim().is_empty(),
            },
            Message {
                id: self.id.clone(),
                prompt: self.prompt.display(english),
                model: self.label(english).expect("validated model"),
                model_id: self.target["model"]["id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                time,
                issue,
                running,
                complete,
                retry: self.retry_of.is_some(),
                image_count: self.prompt.images.len(),
            },
            self.answer.clone(),
        );
    }
    fn label(&self, english: bool) -> Result<String, i32> {
        let service = self.target["service"].as_str().ok_or(DAMAGED)?;
        let name = self.target["model"]["name"].as_str().ok_or(DAMAGED)?;
        let direct = match (self.target["directAnswer"].as_bool(), english) {
            (Some(true), true) => " · Direct Answer",
            (Some(true), false) => " · 直接回答",
            _ => "",
        };
        Ok(format!("{service} · {name}{direct}"))
    }
}

#[derive(Deserialize)]
struct Disk {
    id: String,
    origin: String,
    template: Value,
    turns: Vec<Turn>,
    #[serde(default)]
    display_time: String,
}
#[derive(Serialize)]
struct Stored<'a> {
    id: &'a str,
    origin: &'a str,
    template: &'a Value,
    turns: Vec<&'a Turn>,
}

#[derive(Clone)]
pub(super) struct Journal {
    pub(super) id: String,
    pub(super) origin: String,
    pub(super) template: Arc<Value>,
    pub(super) turns: Vec<Arc<Turn>>,
    pub(super) english: bool,
    pub(super) display_time: String,
}
fn matches(id: &str, key: TurnId) -> bool {
    Uuid::parse_str(id).is_ok_and(|v| *v.as_bytes() == key.bytes)
}
impl Journal {
    fn parse(json: &str, english: bool) -> Option<Self> {
        let disk: Disk = serde_json::from_str(json).ok()?;
        Uuid::parse_str(&disk.id).ok()?;
        disk.template["name"].as_str()?;
        disk.template["body"].as_str()?;
        Uuid::parse_str(disk.template["id"].as_str()?).ok()?;
        for row in &disk.turns {
            Uuid::parse_str(&row.id).ok()?;
            row.label(english).ok()?;
        }
        Some(Self {
            id: disk.id,
            display_time: disk.display_time,
            origin: disk.origin,
            template: Arc::new(disk.template),
            turns: disk.turns.into_iter().map(Arc::new).collect(),
            english,
        })
    }

    #[cfg(test)]
    pub(super) fn stage(
        session: &Session,
        turn: TurnId,
        json: &str,
        english: bool,
    ) -> Option<Self> {
        let mut next = Self::parse(json, english)?;
        if !matches(&next.id, session.id) || next.turns.len() != 1 {
            return None;
        }
        let row = next.turns.pop()?;
        if !matches(&row.id, turn)
            || row.status != Status::Running
            || !row.answer.is_empty()
            || row.prompt.images.iter().any(|im| im.id.is_none())
        {
            return None;
        }
        if let Some(prior) = session.journal.borrow().as_ref() {
            if prior.id != next.id || prior.turns.iter().any(|r| r.id == row.id) {
                return None;
            }
            let display_time = next.display_time;
            next = prior.clone();
            next.display_time = display_time;
        }
        if row.context.iter().any(|id| {
            !next
                .turns
                .iter()
                .any(|r| r.id == *id && r.status == Status::Complete)
        }) || row.retry_of.as_ref().is_some_and(|id| {
            !next
                .turns
                .iter()
                .any(|r| r.id == *id && r.status != Status::Running)
        }) {
            return None;
        }
        Uuid::parse_str(row.target["model"]["id"].as_str()?).ok()?;
        next.turns.push(row);
        Some(next)
    }

    pub(super) fn title(&self) -> Option<String> {
        let first = self.turns.first()?;
        let name = self.template["name"].as_str()?;
        let prompt = first.prompt.display(self.english);
        let subject = if self.template["id"] == FREE {
            prompt
                .trim()
                .split([
                    '\r', '\n', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
                ])
                .find(|s| !s.is_empty())
                .unwrap_or(&self.origin)
        } else {
            name
        };
        Some(subject.graphemes(true).take(42).collect())
    }

    pub(super) fn selected_model(&self) -> Option<Uuid> {
        self.turns
            .iter()
            .rev()
            .find(|row| row.retry_of.is_none())
            .and_then(|row| row.target["model"]["id"].as_str()?.parse().ok())
    }

    pub(super) fn publish(&self, s: &Session, id: TurnId) {
        let row = self.turns.last().expect("only a prepared row can publish");
        row.project(s, id, self.display_time.clone(), self.english);
    }

    pub(super) fn update(
        &mut self,
        turn: TurnId,
        status: Status,
        answer: &str,
        failure: Option<String>,
    ) -> bool {
        let Some(row) = self
            .turns
            .last_mut()
            .filter(|r| matches(&r.id, turn) && r.status == Status::Running)
        else {
            return false;
        };
        let row = Arc::make_mut(row);
        row.status = status;
        row.answer.clear();
        row.answer.push_str(answer);
        row.failure = failure;
        true
    }

    fn repair(&mut self) -> bool {
        let mut changed = false;
        for row in &mut self.turns {
            if row.status == Status::Running {
                let row = Arc::make_mut(row);
                row.status = Status::Interrupted;
                row.recovery = None;
                changed = true;
            }
        }
        changed
    }
    fn project(&self, previous: Option<&[u8]>) -> Result<ChatWrite<'_>, i32> {
        let first = self.turns.first().ok_or(DAMAGED)?;
        let last = self.turns.last().ok_or(DAMAGED)?;
        let name = self.template["name"].as_str().ok_or(DAMAGED)?;
        let body = self.template["body"].as_str().ok_or(DAMAGED)?;
        let mut item = if let Some(bytes) = previous {
            let item: Value = serde_json::from_slice(bytes).map_err(|_| DAMAGED)?;
            if item["kind"] != "conversation" || item["id"] != self.id {
                return Err(DAMAGED);
            }
            item
        } else {
            let title = self.title().ok_or(DAMAGED)?;
            json!({"id":self.id,"kind":"conversation","title":title,
                "created":first.created,"lastUsed":first.created,"favorite":false,"comment":"",
                "events":[],"filePaths":[],"tags":[],"version":1})
        };
        let mut references = Vec::new();
        let mut turns = Vec::with_capacity(self.turns.len());
        let mut fields = Vec::with_capacity(self.turns.len());
        for row in &self.turns {
            references.extend(row.prompt.images.iter().filter_map(|im| im.id.clone()));
            let parse = |s: &str| Uuid::parse_str(s).map_err(|_| DAMAGED);
            let id = parse(&row.id)?;
            fields.push(andthen_core::search::TurnFields {
                id,
                prompt: row.prompt.display(self.english),
                answer: (row.status != Status::Running && !row.answer.trim().is_empty())
                    .then(|| row.answer.clone()),
                failure: row.failure.clone(),
                model: row.label(self.english)?,
                status: row.status.label().to_owned(),
            });
            turns.push(ChatTurn {
                request: serde_json::to_vec(&(
                    row.definition,
                    &row.id,
                    row.created,
                    &row.target,
                    &row.prompt,
                    &row.context,
                    &row.retry_of,
                    &row.sources,
                ))
                .map_err(|_| DAMAGED)?,
                status: row.status.label(),
                id,
                definition: row.definition,
                time: row.created + EPOCH,
                finished: row.status != Status::Running,
                answer: &row.answer,
                inputs: row.inputs.as_ref(),
                context: row
                    .context
                    .iter()
                    .map(|s| parse(s))
                    .collect::<Result<_, _>>()?,
                retry_of: row.retry_of.as_deref().map(parse).transpose()?,
            });
        }
        item["turns"] = json!(fields);
        item["text"] = Value::String(String::new());
        item["source"] = Value::String(self.origin.clone());
        item["attachments"] = json!(references);
        item["searchTerms"] = json!([name, body, self.origin]);
        for key in ["imageID", "originalID"] {
            if let Some(id) = item[key].as_str() {
                references.push(id.to_owned());
            }
        }
        let metadata = Stored {
            id: &self.id,
            origin: &self.origin,
            template: &self.template,
            turns: self.turns.iter().map(AsRef::as_ref).collect(),
        };
        let body = serde_json::to_vec(&item).map_err(|_| DAMAGED)?;
        Ok(ChatWrite {
            turns,
            template: Uuid::parse_str(self.template["id"].as_str().ok_or(DAMAGED)?)
                .map_err(|_| DAMAGED)?,
            template_snapshot: serde_json::to_vec(self.template.as_ref()).map_err(|_| DAMAGED)?,
            fields: andthen_core::search::fields(&body)?,
            created: item["created"].as_f64().ok_or(DAMAGED)? + EPOCH,
            used: last.created + EPOCH,
            version: item["version"].as_i64().ok_or(DAMAGED)?,
            body,
            metadata: serde_json::to_vec(&metadata).map_err(|_| DAMAGED)?,
            references,
        })
    }
    /// If the writer lost its receipt, look up the exact immutable request
    /// and terminal fingerprint before changing the session or sending.
    pub(super) fn reconcile(
        &self,
        store: &andthen_storage::live::Live,
        result: Result<(), i32>,
    ) -> Result<bool, i32> {
        if result.is_ok() {
            return Ok(true);
        }
        store.repository(|repo| self.confirmed(&repo.catalog()))
    }
    pub(super) fn confirmed(&self, db: &Catalog<'_>) -> Result<bool, i32> {
        let record = self.project(None)?;
        db.turn_matches(&self.id, record.turns.last().ok_or(DAMAGED)?)
    }
    pub(super) fn save(&self, db: &Catalog<'_>, create: bool) -> Result<(), i32> {
        db.save_chat(&self.id, create, |previous| self.project(previous))
    }
}

impl Session {
    pub(super) fn checkpoint(&self) -> Option<Journal> {
        let mut copy = self.journal.borrow().clone()?;
        if copy.turns.last()?.status == Status::Running {
            let t = self.transcript.access();
            let id = t.refs.last()?.id;
            if !copy.update(id, Status::Running, &t.rows.last()?.answer, None) {
                return None;
            }
        }
        Some(copy)
    }
}

pub(super) struct Restored {
    journal: Journal,
    answers: Vec<Option<Selection>>,
}

fn answer_reference(db: &Catalog<'_>, conversation: Uuid, turn: Uuid) -> Result<ContentRef, i32> {
    let key = db.finalization_key(turn)?.ok_or(DAMAGED)?;
    let receipt = db.read_receipt(key)?.ok_or(DAMAGED)?;
    let [answer] = receipt.outputs() else {
        return Err(DAMAGED);
    };
    if answer.id() != turn || db.conversation_for(*answer)? != Some(conversation) {
        return Err(DAMAGED);
    }
    Ok(*answer)
}

fn verified_answer(reader: &Reader, version: ContentRef, body: &str) -> Option<Selection> {
    let selected = reader.select(version, None, None).ok()?;
    (selected.single()?.text()? == body).then_some(selected)
}

impl Session {
    fn reader(store: &andthen_storage::live::Live) -> Option<Reader> {
        let app = DesktopWorkspace::application()?;
        if !std::ptr::eq(app.store()?.as_ref(), store) {
            return None;
        }
        app.tasks.reader().ok()
    }

    /// Saving changes future selections only. Already-issued fragments
    /// retain their temporary identity and revocation link.
    pub(super) fn committed_answer(&self, store: &andthen_storage::live::Live, journal: &Journal) {
        let Some(turn) = journal
            .turns
            .last()
            .filter(|t| t.status != Status::Running && !t.answer.trim().is_empty())
        else {
            return;
        };
        let Ok(id) = Uuid::parse_str(&turn.id) else {
            return;
        };
        let Some(reader) = Self::reader(store) else {
            return;
        };
        let conversation = Uuid::from_bytes(self.id.bytes);
        let Ok(reference) = store.read(|db, _| answer_reference(&db, conversation, id)) else {
            return;
        };
        // The committed turn already includes the exact answer. Only a
        // restored archive needs to load and compare the stored text.
        use crate::content::{Origin, Retention, Revision};
        let answer = Revision::text(
            reference,
            Origin::Operation,
            Retention::Library,
            turn.answer.as_str(),
        );
        let Ok(content) = reader.content.certified(answer.select()) else {
            return;
        };
        if let Some(row) = self
            .transcript
            .access()
            .rows
            .last_mut()
            .filter(|r| !r.running && r.id == turn.id)
        {
            row.content = Some(content);
        }
    }

    pub fn reopen(
        &self,
        store: &andthen_storage::live::Live,
        english: bool,
        format: impl FnMut(f64) -> String,
    ) -> bool {
        Self::read_archive(
            store,
            Uuid::from_bytes(self.id.bytes),
            english,
            Self::reader(store).as_ref(),
        )
        .is_some_and(|journal| self.install(journal, format))
    }

    pub(super) fn read_archive(
        store: &andthen_storage::live::Live,
        id: Uuid,
        english: bool,
        reader: Option<&Reader>,
    ) -> Option<Restored> {
        let conversation = id;
        let id = id.to_string().to_ascii_uppercase();
        let result = store.read(|catalog, _| {
            let mut data = None;
            catalog.browse(std::slice::from_ref(&id), false, |_, row| {
                #[derive(Deserialize)]
                struct Identity {
                    kind: String,
                    id: String,
                }
                let key: Identity = serde_json::from_slice(row.body).map_err(|_| DAMAGED)?;
                if key.kind != "conversation" || key.id != id {
                    return Err(DAMAGED);
                }
                data = row
                    .metadata
                    .and_then(|bytes| std::str::from_utf8(bytes).ok())
                    .and_then(|source| Journal::parse(source, english))
                    .filter(|j| j.id == id && !j.turns.is_empty());
                Ok(())
            })?;
            let mut journal = data.ok_or(DAMAGED)?;
            let versions = {
                let record = journal.project(None)?;
                let mut seen = std::collections::HashSet::new();
                record
                    .turns
                    .iter()
                    .enumerate()
                    .map(|(pos, turn)| {
                        if !seen.insert(turn.id)
                            || !catalog.turn_matches(&id, turn)?
                            || (!turn.finished && pos + 1 != record.turns.len())
                        {
                            return Err(DAMAGED);
                        }
                        if !turn.finished || turn.answer.trim().is_empty() {
                            Ok(None)
                        } else {
                            answer_reference(&catalog, conversation, turn.id).map(Some)
                        }
                    })
                    .collect::<Result<Vec<_>, i32>>()?
            };
            if let Some(last) = journal
                .turns
                .last_mut()
                .filter(|last| last.status == Status::Running)
            {
                let id = Uuid::parse_str(&last.id).map_err(|_| DAMAGED)?;
                let recovery = catalog.turn_recovery(id)?;
                if matches!(recovery, TurnRecovery::Deleted | TurnRecovery::Finished) {
                    return Err(DAMAGED);
                }
                Arc::make_mut(last).recovery = Some(recovery);
            }
            Ok((journal, versions))
        });
        let (journal, versions) = result.ok()?;
        // Reader takes its own storage lease. Do not nest it inside the
        // archive transaction or defer these reads to a button callback.
        let answers = versions
            .into_iter()
            .zip(&journal.turns)
            .map(|(version, row)| match (reader, version) {
                (Some(reader), Some(version)) => {
                    verified_answer(reader, version, &row.answer).map(Some)
                }
                _ => Some(None),
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Restored { journal, answers })
    }

    pub(super) fn install(
        &self,
        restored: Restored,
        mut format: impl FnMut(f64) -> String,
    ) -> bool {
        let Restored {
            journal: data,
            answers,
        } = restored;
        // Do not hold application state across a platform formatter callback.
        let times = data
            .turns
            .iter()
            .map(|row| format(row.created))
            .collect::<Vec<_>>();
        if self.journal.borrow().is_some() || self.running.borrow().is_some() {
            return false;
        }
        for (row, time) in data.turns.iter().zip(times) {
            let id = Uuid::parse_str(&row.id).expect("validated turn");
            row.project(
                self,
                TurnId {
                    bytes: *id.as_bytes(),
                },
                time,
                data.english,
            );
        }
        for (row, answer) in self.transcript.access().rows.iter_mut().zip(answers) {
            row.content = answer;
        }
        self.target.set(data.selected_model());
        *self.journal.borrow_mut() = Some(data);
        true
    }
}
mod recovery;
pub(super) use recovery::Recovery;
pub(crate) use recovery::recover_workspace;
pub use recovery::{Interruption, Reason};

impl Session {
    pub(super) fn recovery(&self) -> Option<TurnRecovery> {
        self.journal.borrow().as_ref()?.turns.last()?.recovery
    }

    /// An uncertain registration must never start a transport. Once the
    /// original library is reachable, either release the untouched draft or
    /// finish that exact registered turn, using its existing finalization key.
    fn resolve_registration(
        &self,
        store: &andthen_storage::live::Live,
        grant: Option<impl FnOnce() -> bool>,
    ) -> Result<(), i32> {
        let (generation, pending) = self.unverified.borrow().clone().ok_or(DAMAGED)?;
        if generation != store.generation() {
            return Err(DAMAGED);
        }
        let row = pending.turns.last().ok_or(DAMAGED)?;
        let turn = Uuid::parse_str(&row.id).map_err(|_| DAMAGED)?;
        let mut terminal = pending.clone();
        if !terminal.repair() {
            return Err(DAMAGED);
        }
        let confirmed = store.publish_record(false, |repo| {
            let catalog = repo.catalog();
            catalog.chat_transaction(|| {
                match catalog.turn_recovery(turn)? {
                    TurnRecovery::Deleted => return Ok(false),
                    TurnRecovery::Finished if terminal.confirmed(&catalog)? => return Ok(true),
                    TurnRecovery::Resume | TurnRecovery::AwaitingAuthorization => {}
                    _ => return Err(DAMAGED),
                }
                if !pending.confirmed(&catalog)? {
                    return Err(DAMAGED);
                }
                if let Some(allowed) = grant {
                    if !allowed() {
                        return Err(DAMAGED);
                    }
                    catalog.authorize_turn(turn)?;
                }
                terminal.save(&catalog, false)?;
                Ok(true)
            })
        })?;
        if confirmed {
            let last = Arc::make_mut(terminal.turns.last_mut().ok_or(DAMAGED)?);
            last.inputs = None;
            terminal.publish(
                self,
                TurnId {
                    bytes: turn.into_bytes(),
                },
            );
            self.journal.replace(Some(terminal));
            self.batch.take();
        }
        self.unverified.take();
        Ok(())
    }

    /// A user-initiated save may grant this one pending finalization. It
    /// never reopens a transport, even if the original request was unsent.
    pub(super) fn authorize_save(
        &self,
        store: &andthen_storage::live::Live,
        allowed: impl FnOnce() -> bool,
    ) -> Result<(), i32> {
        if self.unverified.borrow().is_some() {
            return self.resolve_registration(store, Some(allowed));
        }
        let mut journal = self.checkpoint().ok_or(DAMAGED)?;
        let recovery = self.recovery();
        if recovery == Some(TurnRecovery::Snapshot) {
            return Err(DAMAGED);
        }
        let turn =
            Uuid::parse_str(&journal.turns.last().ok_or(DAMAGED)?.id).map_err(|_| DAMAGED)?;
        let interrupted = recovery.is_some();
        let checkpoint = interrupted.then(|| journal.clone());
        if interrupted {
            journal.repair();
        }
        store.publish_record(false, |repo| {
            let db = repo.catalog();
            db.chat_transaction(|| {
                if !allowed() {
                    return Err(DAMAGED);
                }
                if let Some(checkpoint) = checkpoint
                    && !checkpoint.confirmed(&db)?
                {
                    return Err(DAMAGED);
                }
                db.authorize_turn(turn)?;
                journal.save(&db, false)
            })
        })?;
        if interrupted {
            let mut t = self.transcript.access();
            if let Some(row) = t.refs.last_mut() {
                row.has_answer = !journal
                    .turns
                    .last()
                    .is_none_or(|r| r.answer.trim().is_empty());
            }
            if let Some(row) = t.rows.last_mut() {
                Arc::make_mut(&mut row.message).issue = if journal.english {
                    "Interrupted"
                } else {
                    "已中断"
                }
                .to_owned();
            }
            drop(t);
            *self.journal.borrow_mut() = Some(journal.clone());
        }
        self.committed_answer(store, &journal);
        Ok(())
    }

    pub fn save(&self, store: &andthen_storage::live::Live) -> Result<(), i32> {
        if self.unverified.borrow().is_some() {
            return self.resolve_registration(store, None::<fn() -> bool>);
        }
        if self.recovery().is_some() {
            return Err(DAMAGED);
        }
        if let Some(job) = self.delivery.borrow().as_ref() {
            job.supersede();
        }
        let journal = self.checkpoint().ok_or(-2)?;
        store.publish_record(false, |repo| {
            let catalog = repo.catalog();
            catalog.chat_transaction(|| journal.save(&catalog, false))
        })?;
        self.committed_answer(store, &journal);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use andthen_storage::repository::Repository;
    use std::{fs, path::PathBuf};

    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn running_checkpoint_repair_keeps_labels_tags_and_turn_bytes() {
        let id = Uuid::new_v4().to_string().to_uppercase();
        let raw=json!({"id":id,"origin":"截图","template":{"id":FREE,"name":"自由提问","body":"{{input}}"},
            "turns":[{"id":Uuid::new_v4().to_string(),"created":3.,"target":{"service":"本地","model":{"name":"测试"}},
                "prompt":{"before":"第一行\n问","after":"","images":[]},"status":"生成中","answer":"第一段\0é",
                "context":[],"sources":["应用"]}]}).to_string();
        let mut journal = Journal::parse(&raw, false).unwrap();
        let original = journal.project(None).unwrap();
        let mut previous: Value = serde_json::from_slice(&original.body).unwrap();
        assert_eq!(previous["title"], "第一行");
        previous["comment"] = json!("保留");
        previous["favorite"] = json!(true);
        previous["tags"] = json!(["笔记"]);
        assert!(journal.repair());
        assert!(!journal.repair());
        let repaired = journal
            .project(Some(&serde_json::to_vec(&previous).unwrap()))
            .unwrap();
        let body: Value = serde_json::from_slice(&repaired.body).unwrap();
        assert_eq!(body["turns"][0]["prompt"], "第一行\n问");
        assert_eq!(body["turns"][0]["answer"], "第一段\0é");
        assert!(previous["turns"][0]["answer"].is_null());
        assert_eq!(body["favorite"], true);
        assert_eq!(body["tags"], json!(["笔记"]));
        let disk: Disk = serde_json::from_slice(&repaired.metadata).unwrap();
        assert_eq!(disk.turns[0].status, Status::Interrupted);
        assert_eq!(disk.turns[0].answer, "第一段\0é");
        assert_eq!(disk.turns[0].sources, ["应用"]);

        let temp = Temp(std::env::temp_dir().join(Uuid::new_v4().to_string()));
        let store = Repository::open(&temp.0).unwrap();
        let db = store.catalog();
        let matches = |needle| {
            let mut ids = Vec::new();
            db.matching_ids(needle, Some("conversation"), false, false, |id| {
                ids.push(id.to_owned());
                Ok(())
            })
            .unwrap();
            ids
        };
        let running = Journal::parse(&raw, false).unwrap();
        assert_eq!(running.save(&db, false), Err(-1));
        running.save(&db, true).unwrap();
        assert_eq!(matches(Status::Running.label()), std::slice::from_ref(&id));
        assert!(matches("第一段").is_empty());
        assert!(journal.save(&db, true).is_err());
        drop(store);
        let live = andthen_storage::live::Live::open(&temp.0, false, 1 << 20).unwrap();
        let app = crate::workspace::Application::new(live.clone());
        app.prepare_conversations(false);
        assert!(!app.editor().services().unwrap().recovery_failed());
        live.read(|db, _| {
            let matches = |needle| {
                let mut ids = Vec::new();
                db.matching_ids(needle, Some("conversation"), false, false, |id| {
                    ids.push(id.to_owned());
                    Ok(())
                })
                .unwrap();
                ids
            };
            assert!(matches(Status::Running.label()).is_empty());
            for needle in [Status::Interrupted.label(), "第一段", "自由提问", "截图"] {
                assert_eq!(matches(needle), std::slice::from_ref(&id));
            }
            db.browse(&[id], false, |_, row| {
                assert_eq!(row.metadata, Some(repaired.metadata.as_slice()));
                assert_eq!(row.used, 3. + EPOCH);
                Ok(())
            })
            .unwrap();
            Ok(())
        })
        .unwrap();
    }
}

#[cfg(test)]
mod results;
