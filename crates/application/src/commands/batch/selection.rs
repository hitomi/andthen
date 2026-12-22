//! Freeze the order and action menu together. Neither source bodies nor
//! executable definitions leave the application for a native round trip.
mod review;
use super::{
    BatchSession, Command, Event, Frozen, Notice, Reply, Session, Sheet, delivery,
    export::Exporter, inspect,
};

use crate::{
    pages::{
        Card, Library,
        catalog::{Adapter, KINDS},
    },
    workspace::DesktopWorkspace,
};
use andthen_core::browse::{BatchIssue, andthen_batch_check, batch::Row};
use andthen_storage::live::Live;
use serde::Deserialize;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
};
use uuid::Uuid;

struct Open {
    id: Uuid,
    mode: String,
    en: bool,
}

#[derive(Deserialize)]
struct Content {
    title: String,
    text: String,
    tags: Vec<String>,
    source: Option<String>,
}

pub struct Record {
    pub id: String,
    pub title: String,
    pub tag: String,
    pub text: String,
    pub problem: String,
}
pub struct View {
    pub confirmation: Option<Uuid>,
    pub targets: HashMap<String, String>,
    pub blocked: bool,
    pub ineligible: Vec<String>,
    pub records: Option<Vec<Record>>,
    pub busy: bool,
    pub revision: String,
    pub saved: String,
    pub message: String,
    pub complete: HashMap<String, String>,
    pub errors: HashMap<String, String>,
}

pub(super) struct Selection {
    owner: Weak<Live>,
    cards: Vec<Arc<Card>>,
    records: Option<Vec<Record>>,
    en: bool,
    pending: Option<Reply>,
    save: Option<(String, crate::notes::Save)>,
    review: Option<review::Review>,
    merge: Option<Merge>,
    path: Option<PathBuf>,
    folder: Option<(u64, u64)>,
    tags: Vec<String>,
    cancelled: Arc<AtomicBool>,
    previous: usize,
    successful: Option<Arc<Exporter>>,
    completed: Option<&'static str>,
    menu: Option<crate::editor::menu::Projection>,
}
struct Merge {
    events: Vec<Option<Uuid>>,
    result: Option<(String, crate::content::Selection)>,
}

impl Drop for Selection {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release)
    }
}
fn label(en: bool, cn: &str, us: &str) -> String {
    if en { us } else { cn }.to_owned()
}

impl Selection {
    fn freeze(req: Open, lib: &Library, store: &Arc<Live>) -> Option<Sheet> {
        let Open { id, mode, en } = req;
        let check = match mode.as_str() {
            "tag" => 0,
            "merge" => 1,
            "export" | "ai" => 2,
            _ => return None,
        };
        let frame = lib.frame()?;
        let cards = lib
            .chosen_ids()?
            .into_iter()
            .map(|key| frame.lookup(Uuid::from_bytes(key)).cloned())
            .collect::<Option<Vec<_>>>()?;
        if cards
            .iter()
            .any(|c| c.kind == "note" && lib.drafts().note(Uuid::from_bytes(c.key)).is_some())
        {
            return None;
        }
        let merge = (check == 1).then(|| Merge {
            events: cards.iter().map(|c| lib.copy_id(c)).collect(),
            result: None,
        });
        let mut rows = Vec::with_capacity(cards.len());
        let mut records = Vec::with_capacity(cards.len());
        let mut review = (check == 2).then(|| review::Review {
            invalid: vec![true; cards.len()],
            ..Default::default()
        });
        for card in &cards {
            let key = Uuid::from_bytes(card.key);
            let body: Content = serde_json::from_slice(&card.payload.body).ok()?;
            let kind = KINDS.iter().position(|s| *s == card.kind)? as i32;
            let image = card.payload.image.as_deref();
            let problem = match andthen_batch_check(
                check,
                kind,
                image.is_some(),
                image.is_some_and(|s| !s.is_empty()),
                !body.text.is_empty(),
                card.files,
            ) {
                BatchIssue::Ready => String::new(),
                BatchIssue::NoTags => label(en, "录屏不支持标签", "Recordings do not support tags"),
                BatchIssue::NoText => label(en, "没有可合并的纯文本", "No plain text to merge"),
                BatchIssue::NoImage => label(en, "不是图片记录", "Not an image"),
            };
            let source = if let Some(copy) = lib.selected_copy(&key) {
                copy.app.clone()
            } else if let Some(bytes) = &card.payload.copy {
                #[derive(Deserialize)]
                struct Copy {
                    app: Option<String>,
                }
                serde_json::from_slice::<Copy>(bytes).ok()?.app
            } else {
                body.source
            };
            let title = if !body.title.is_empty() {
                body.title
            } else if !body.text.is_empty() {
                body.text.chars().take(56).collect()
            } else if image.is_some() {
                label(en, "图片", "Image")
            } else {
                label(en, "无标题", "Untitled")
            };
            let text = if check == 1 { body.text } else { String::new() };
            let position = if let Some(review) = &mut review {
                let id = if review.keys.contains(&key) {
                    Uuid::new_v4()
                } else {
                    key
                };
                review.intents.push(Uuid::new_v4());
                review.keys.push(id);
                review.events.push(lib.selected_copy(&key).map(|c| c.event));
                id
            } else {
                key
            };
            rows.push(Row {
                id: position,
                invalid: !problem.is_empty(),
                source,
                text: text.clone(),
            });
            records.push(Record {
                id: review::key(position),
                title,
                text,
                problem,
                tag: if check == 0 {
                    body.tags.join(" · ")
                } else {
                    String::new()
                },
            });
        }
        let mut sheet = Sheet::new(Session::new(Frozen {
            id,
            mode,
            total: rows.len(),
            rows,
        })?);
        sheet.selection = Some(Self {
            owner: Arc::downgrade(store),
            cards,
            records: Some(records),
            en,
            pending: None,
            save: None,
            review,
            merge,
            path: None,
            folder: None,
            previous: 0,
            successful: None,
            tags: vec![],
            cancelled: Arc::default(),
            completed: None,
            menu: (check == 1).then(|| crate::editor::menu::Projection::preview_for(1, None)),
        });
        Some(sheet)
    }
    fn unchanged(&self) -> bool {
        let Some(app) = DesktopWorkspace::application() else {
            return false;
        };
        let Some(frame) = app.library.frame() else {
            return false;
        };
        let events = match (&self.review, &self.merge) {
            (Some(review), _) => &review.events,
            (_, Some(merge)) => &merge.events,
            _ => return true,
        };
        let Some(ids) = app.library.chosen_ids() else {
            return false;
        };
        ids.into_iter().eq(self.cards.iter().map(|card| card.key))
            && self.cards.iter().zip(events).all(|(card, &event)| {
                let key = Uuid::from_bytes(card.key);
                frame.lookup(key).is_some_and(|current| {
                    app.library.batch_version(current) == card.version
                        && current.payload.image == card.payload.image
                        && current.payload.markup == card.payload.markup
                        && (if self.merge.is_some() {
                            app.library.copy_id(current)
                        } else {
                            app.library.selected_copy(&key).map(|item| item.event)
                        }) == event
                        && (card.kind != "note" || app.library.drafts().note(key).is_none())
                })
            })
    }
    fn current(&self) -> Option<Arc<Live>> {
        let store = DesktopWorkspace::store()?;
        self.owner.ptr_eq(&Arc::downgrade(&store)).then_some(store)
    }
    fn merge_current(&self, revision: &str, retry_save: bool) -> bool {
        if !self.unchanged() {
            return false;
        }
        // A previously admitted save may be reconciled without starting
        // another merge, even when that save itself advanced the library.
        if retry_save && self.save.as_ref().is_some_and(|(r, _)| r == revision) {
            return true;
        }
        let Some(app) = DesktopWorkspace::application() else {
            return false;
        };
        app.store()
            .is_some_and(|store| app.library.visible_revision() == Some(store.revision()))
    }

    fn merged(&mut self, reply: &mut Reply) -> Option<crate::content::Selection> {
        let app = DesktopWorkspace::application()?;
        let merge = self.merge.as_mut()?;
        // Core bound this sheet revision to the exact ordered rows and
        // separator. All consumers borrow one immutable result for it.
        if let Some((revision, result)) = &merge.result
            && revision == &reply.revision
        {
            return app.tasks.bind(result.clone()).ok();
        }
        let result = app.tasks.temporary(
            std::mem::take(&mut reply.text),
            crate::content::Origin::Operation,
        );
        merge.result = Some((reply.revision.clone(), result.clone()));
        Some(result)
    }

    fn schedule(&mut self, mut reply: Reply) -> Option<Effect> {
        let action = reply.action;
        let ticket = reply.ticket;
        if action == "save" {
            self.merged(&mut reply)?;
        }
        if matches!(action, "inspect" | "write" | "save") {
            if !reply.tags.is_empty() {
                self.tags.clone_from(&reply.tags)
            }
            self.pending = Some(reply);
            return effect("work", ticket);
        }
        if action == "copy" {
            return Some(Effect {
                copy: Some(self.merged(&mut reply)?),
                ..Default::default()
            });
        }
        effect(action, ticket)
    }
}
#[derive(Default)]
pub struct Effect {
    pub reload: bool,
    pub copy: Option<crate::content::Selection>,
    pub manage: bool,
    pub review: Option<crate::removal::Decision>,
    pub choose: Option<u64>,
    pub directory: Option<PathBuf>,
    pub closed: bool,
}

fn effect(action: &str, ticket: u64) -> Option<Effect> {
    Some(Effect {
        reload: action == "refresh",
        closed: action == "close",
        choose: (action == "choose").then_some(ticket),
        ..Default::default()
    })
}

impl BatchSession {
    /// Dequeued in the application context so the selected order cannot drift
    /// between resolving a browser command and freezing its source records.
    pub fn prepare(&self, mode: crate::BrowserBatch, en: bool) -> Option<(String, bool)> {
        use crate::BrowserBatch::*;
        let mut state = self.0.borrow_mut();
        if state.as_ref().is_some_and(|s| s.status.busy) {
            return None;
        }
        let app = DesktopWorkspace::application()?;
        let mode = match mode {
            Tag => "tag",
            Merge => "merge",
            Export => "export",
            Ai => "ai",
        };
        let id = Uuid::new_v4();
        let mut sheet = Selection::freeze(
            Open {
                id,
                mode: mode.into(),
                en,
            },
            &app.library,
            &app.store()?,
        )?;
        let plan = sheet.begin()?;
        let menu = plan.action == "menu";
        if matches!(plan.action, "inspect" | "write") {
            sheet.selection.as_mut()?.pending = Some(plan);
        }
        *state = Some(sheet);
        Some((id.to_string().to_ascii_uppercase(), menu))
    }

    pub fn perform(&self, op: &str, id: &str, value: String) -> Option<Effect> {
        if !op.starts_with("batch.") {
            return None;
        }
        let command = Command {
            op: op.into(),
            id: id.parse().ok()?,
            value,
            ..Default::default()
        };
        let event = Event {
            command,
            message: None,
            issues: None,
            checked: None,
        };
        self.event(event)
    }

    pub fn close_window(&self) {
        self.0.borrow_mut().take();
    }

    /// The native picker can complete after cancellation, a sheet switch or
    /// even a workspace switch. The core consumes a matching ticket once.
    pub fn choose(&self, id: &str, ticket: u64, path: Option<PathBuf>) -> Option<()> {
        let mut state = self.0.borrow_mut();
        let sheet = state.as_mut()?;
        if sheet.core.id() != id.parse::<Uuid>().ok()? {
            return None;
        }
        sheet.selection.as_ref()?.current()?;
        let supplied = path.is_some();
        let folder = path.filter(|p| p.is_absolute()).and_then(|path| {
            let info = path.symlink_metadata().ok()?;
            if !info.is_dir() {
                return None;
            }
            #[cfg(unix)]
            let identity = {
                use std::os::unix::fs::MetadataExt;
                Some((info.dev(), info.ino()))
            };
            #[cfg(not(unix))]
            let identity = None;
            Some((path, identity))
        });
        let reply = sheet.apply(Event {
            command: Command {
                op: "choose".into(),
                id: sheet.core.id(),
                ticket,
                ok: folder.is_some(),
                ..Default::default()
            },
            message: None,
            issues: None,
            checked: None,
        })?;
        let sel = sheet.selection.as_mut()?;
        if let Some((path, stamp)) = folder {
            sel.previous = sheet.status.complete.len();
            sel.folder = stamp;
            sel.path = Some(path);
            let review = sel.review.as_mut()?;
            review.writer = None;
            review.targets.clear();
            review.confirmation = None;
        } else if supplied {
            sheet.status.notice = Notice::Message {
                text: label(
                    sel.en,
                    "导出目录无效，请重新选择。",
                    "Invalid export folder. Choose another folder.",
                ),
            };
        }
        sel.schedule(reply)?;
        Some(())
    }

    fn event(&self, event: Event) -> Option<Effect> {
        let mut state = self.0.borrow_mut();
        if state.as_ref()?.selection.is_none() {
            let id = event.command.id;
            let reply = super::apply_review(&mut state, event)?;
            if matches!(reply.action, "delete" | "close") {
                return Some(Effect {
                    review: Some(crate::removal::Decision::new(id, reply.action == "delete")),
                    ..Default::default()
                });
            }
            return effect(reply.action, reply.ticket);
        }
        let sheet = state.as_mut()?;
        if event.command.id != sheet.core.id() {
            return None;
        }
        let sel = sheet.selection.as_mut()?;
        sel.current()?;
        match event.command.op.as_str() {
            "batch.finished" => {
                let action = sel.completed.take()?;
                let reply = effect(action, sheet.notice_ticket.unwrap_or_default());
                if action == "close" {
                    *state = None;
                }
                return reply;
            }
            op if op.starts_with("batch.") => (),
            _ => return None,
        }
        let stale = match event.command.op.as_str() {
            "batch.export" | "batch.confirm" | "batch.ai" => !sel.unchanged(),
            "batch.copy" | "batch.note" | "batch.follow" => {
                #[derive(Deserialize)]
                struct Preview {
                    revision: String,
                }
                let preview: Preview = serde_json::from_str(&event.command.value).ok()?;
                let stale = !sel.merge_current(&preview.revision, event.command.op == "batch.note");
                if stale {
                    sheet.status.revision = preview.revision;
                }
                stale
            }
            _ => false,
        };
        if stale {
            sheet.status.notice = Notice::Message {
                text: error(-202, sel.en),
            };
            if let Some(r) = &mut sel.review {
                r.approved = false;
                r.confirmation = None;
            }
            return Some(Effect::default());
        }
        if let Some(review) = &mut sel.review {
            if event.command.op == "batch.confirm" {
                review.authorize(&event.command.value, &sheet.status.revision)?;
            } else if matches!(event.command.op.as_str(), "batch.inspect" | "batch.export") {
                review.confirmation = None;
                if event.command.op == "batch.inspect" && review.attempted.is_empty() {
                    review.writer = None;
                    review.targets.clear();
                    sel.path = None;
                }
            }
        }
        #[derive(Deserialize)]
        struct Follow {
            command: String,
        }
        let choice = if event.command.op == "batch.follow" {
            Some(
                serde_json::from_str::<Follow>(&event.command.value)
                    .ok()?
                    .command,
            )
        } else {
            None
        };
        let confirming = event.command.op == "batch.confirm";
        let mut reply = sheet.apply(event)?;
        if confirming {
            let review = sheet.selection.as_mut()?.review.as_mut()?;
            review.confirming = true;
            review.confirmation = None;
        }
        if reply.action == "directory" {
            let selection = sheet.selection.as_ref()?;
            let path = selection
                .successful
                .as_ref()
                .and_then(|writer| writer.checked_directory().ok());
            if path.is_none() {
                sheet.status.notice = Notice::Message {
                    text: label(
                        selection.en,
                        "导出目录已变化，请重新选择。",
                        "Export folder changed. Choose it again.",
                    ),
                };
            }
            return Some(Effect {
                directory: path,
                ..Default::default()
            });
        }
        if reply.action == "follow" {
            let source = sheet.selection.as_mut()?;
            let (id, menu, en) = (sheet.core.id(), source.menu?, source.en);
            let content = source.merged(&mut reply)?;
            // Opening a pad or a conversation can re-enter the workspace.
            // Consume the ticket only after re-checking the sheet identity.
            drop(state);
            let launched = delivery::follow(menu, &choice?, content, en);
            let mut state = self.0.borrow_mut();
            let sheet = state.as_mut()?;
            if sheet.core.id() != id || sheet.notice_ticket != Some(reply.ticket) {
                return None;
            }
            if launched.is_some() {
                *state = None;
                return effect("close", reply.ticket);
            }
            sheet.notice_ticket = None;
            sheet.status.notice = Notice::Message {
                text: label(
                    en,
                    "后续操作已更改或无法打开，请重新选择。",
                    "The action changed or could not open. Choose it again.",
                ),
            };
            return Some(Effect::default());
        }
        if matches!(reply.action, "close" | "manage") {
            *state = None;
            let mut output = effect("close", reply.ticket)?;
            output.manage = reply.action == "manage";
            return Some(output);
        }
        sheet.selection.as_mut()?.schedule(reply)
    }
    pub fn menu(&self, id: &str) -> Option<crate::editor::menu::Projection> {
        let state = self.0.borrow();
        let sheet = state.as_ref()?;
        if Uuid::parse_str(id).ok()? != sheet.core.id() {
            return None;
        }
        sheet.selection.as_ref()?.menu
    }
    pub fn view(&self, id: &str) -> Option<View> {
        let mut state = self.0.borrow_mut();
        let sheet = state.as_mut()?;
        if sheet.core.id() != Uuid::parse_str(id).ok()? {
            return None;
        }
        let sel = sheet.selection.as_mut()?;
        let en = sel.en;
        let status = &sheet.status;
        let message = match &status.notice {
            Notice::None => String::new(),
            Notice::Message { text } => text.clone(),
            Notice::Write { position, count } => format!(
                "{} {position} / {count}",
                if en { "Processing" } else { "正在处理" }
            ),
            Notice::Summary {
                done,
                failed,
                skipped,
            } => {
                if en {
                    format!("{done} succeeded, {failed} failed, {skipped} skipped.")
                } else {
                    format!("成功 {done} 条，失败 {failed} 条，跳过 {skipped} 条。")
                }
            }
            Notice::Saved => label(en, "已保存为新笔记。", "Saved as a new note."),
        };
        let mut targets = HashMap::new();
        if let Some(review) = &sel.review
            && let Some(path) = &sel.path
        {
            for (&id, name) in &review.targets {
                targets.insert(review::key(id), path.join(name).display().to_string());
            }
        }
        Some(View {
            confirmation: sel.review.as_ref().and_then(|r| r.confirmation),
            targets,
            blocked: sel.review.as_ref().is_some_and(|r| !r.approved),
            ineligible: sel
                .review
                .iter()
                .flat_map(|r| r.keys.iter().zip(&r.invalid))
                .filter(|(_, invalid)| **invalid)
                .map(|(id, _)| review::key(*id))
                .collect(),
            records: sel.records.take(),
            busy: status.busy,
            revision: status.revision.clone(),
            saved: status.saved.clone(),
            message,
            complete: status.complete.clone(),
            errors: status.errors.clone(),
        })
    }
}

struct Export {
    writer: Arc<Exporter>,
    key: Uuid,
    name: String,
    batch: Result<crate::delivery::Batch, i32>,
}
pub struct Work {
    id: Uuid,
    plan: Reply,
    store: Arc<Live>,
    cards: Vec<Arc<Card>>,
    en: bool,
    cancelled: Arc<AtomicBool>,
    inspect: Option<review::Inspection>,
    write: Option<Export>,
    tags: Vec<String>,
}
pub struct Completion {
    event: Event,
    cancelled: Arc<AtomicBool>,
    checked: Option<review::Checked>,
    release: Option<crate::workspace::tasks::ExecutionId>,
    unknown: Option<usize>,
}

impl Work {
    pub fn execute(mut self) -> Option<Completion> {
        if self.cancelled.load(Ordering::Acquire) {
            return None;
        }
        let command = Command {
            id: self.id,
            ticket: self.plan.ticket,
            op: self.plan.action.to_owned(),
            ..Default::default()
        };
        let mut event = Event {
            command,
            message: None,
            issues: None,
            checked: None,
        };
        let mut checked = None;
        let mut release = None;
        let mut unknown = None;
        let result = match self.plan.action {
            "inspect" => self
                .inspect
                .as_ref()?
                .execute(&self, &mut event)
                .map(|inspection| {
                    checked = Some(inspection);
                    None
                }),
            "write" => {
                let card = self.cards.first()?;
                if let Some(Export {
                    writer,
                    key,
                    name,
                    batch,
                }) = self.write.take()
                {
                    event.command.row = Some(key);
                    let result = batch.and_then(|batch| {
                        release = Some(batch.id());
                        writer.deliver(&self.store, card, &name, batch, &self.cancelled)
                    });
                    if result == Err(super::export::UNKNOWN) {
                        unknown = Some(self.plan.index);
                    }
                    result.map(|name| Some(label(self.en, "已导出 · ", "Exported · ") + &name))
                } else {
                    let key = Uuid::from_bytes(card.key);
                    event.command.row = Some(key);
                    crate::inspector::append_tags(&self.store, key, self.tags)
                        .map(|()| Some(label(self.en, "标签已添加", "Tags added")))
                }
            }
            _ => return None,
        };
        match result {
            Ok(msg) => {
                event.command.ok = true;
                event.message = msg
            }
            Err(status) => event.message = Some(error(status, self.en)),
        }
        Some(Completion {
            event,
            cancelled: self.cancelled,
            checked,
            release,
            unknown,
        })
    }
}

fn error(code: i32, en: bool) -> String {
    match code {
        -201 | -1 => label(en, "记录已删除", "Record deleted"),
        -202 => label(
            en,
            "所选记录已变化，请重新选择后再处理。",
            "The selection changed. Select the records again.",
        ),
        -203 => label(
            en,
            "导出目录已变化，请重新选择。",
            "Export folder changed. Choose it again.",
        ),
        -206 => label(
            en,
            "写入结果未知，请核对目标。不会重试。",
            "Write outcome unknown. Check the destination. No retry.",
        ),
        -207 => label(en, "目标文件已存在。", "The target file already exists."),
        -204 => label(en, "无法写入文件。", "Cannot write the file."),
        -205 => label(
            en,
            "同名文件过多，请更换目录。",
            "Too many file name conflicts. Choose another folder.",
        ),
        _ => format!(
            "{} ({code})",
            label(
                en,
                "处理失败，请重试。",
                "Could not complete this operation. Try again."
            )
        ),
    }
}

impl BatchSession {
    /// Submission and subscription stay on the workspace thread. Storage
    /// runs on the ordinary execution queue, independent of this sheet.
    pub fn take_save(&self, id: &str) -> Option<impl Future<Output = Completion> + use<>> {
        let app = DesktopWorkspace::application()?;
        let mut state = self.0.borrow_mut();
        let id = Uuid::parse_str(id).ok()?;
        let sel = state
            .as_mut()
            .filter(|s| s.core.id() == id)?
            .selection
            .as_mut()?;
        sel.current()?;
        sel.pending.as_ref().filter(|p| p.action == "save")?;
        let plan = sel.pending.take()?;
        let prior = sel.save.as_ref().filter(|(rev, _)| rev == &plan.revision);
        let result = crate::notes::Save::submit(&app, prior.map(|(_, s)| s), || {
            let (_, content) = sel
                .merge
                .as_ref()
                .and_then(|merge| merge.result.as_ref())
                .filter(|(revision, _)| revision == &plan.revision)
                .ok_or(crate::workspace::tasks::Error::Stale)?;
            app.tasks.bind(content.clone())
        });
        if let Ok(save) = &result {
            sel.save = Some((plan.revision, save.clone()));
        }
        let cancelled = sel.cancelled.clone();
        let en = sel.en;
        Some(async move {
            let result = match result {
                Ok(save) => save.receipt().await,
                Err(error) => Err(error),
            };
            Completion {
                event: Event {
                    command: Command {
                        id,
                        ticket: plan.ticket,
                        op: "save".into(),
                        ok: result.is_ok(),
                        ..Default::default()
                    },
                    message: result.err().map(|error| error.message(en)),
                    issues: None,
                    checked: None,
                },
                cancelled,
                checked: None,
                release: None,
                unknown: None,
            }
        })
    }

    pub fn take_work(&self, id: &str) -> Option<Work> {
        let mut state = self.0.borrow_mut();
        let sheet = state.as_mut()?;
        let id = Uuid::parse_str(id).ok()?;
        if sheet.core.id() != id {
            return None;
        }
        let sel = sheet.selection.as_mut()?;
        let store = sel.current()?;
        sel.pending.as_ref().filter(|p| p.action != "save")?;
        let plan = sel.pending.take()?;
        let cards = match plan.action {
            "inspect" => plan
                .ordered
                .iter()
                .map(|&i| sel.cards.get(i).cloned())
                .collect::<Option<_>>()?,
            "write" => vec![sel.cards.get(plan.index)?.clone()],
            _ => return None,
        };
        let inspect = if plan.action == "inspect" {
            Some(
                sel.review
                    .as_ref()?
                    .inspect(sel, &plan, &sheet.status.complete)?,
            )
        } else {
            None
        };
        let write = if plan.action == "write"
            && let Some(review) = &mut sel.review
        {
            let (key, name, batch) = review.start(&plan)?;
            Some(Export {
                writer: review.writer.clone()?,
                key,
                name,
                batch,
            })
        } else {
            None
        };
        Some(Work {
            id,
            plan,
            store,
            cards,
            en: sel.en,
            cancelled: sel.cancelled.clone(),
            inspect,
            write,
            tags: sel.tags.clone(),
        })
    }
    /// A worker cannot advance the replacement sheet, even after a store
    /// switch that loads the same record IDs under a new workspace.
    pub fn finish_work(&self, mut result: Completion) -> Option<bool> {
        let mut state = self.0.borrow_mut();
        let sheet = state.as_mut()?;
        let sel = sheet.selection.as_mut()?;
        if !Arc::ptr_eq(&sel.cancelled, &result.cancelled) {
            return None;
        }
        sel.current()?;
        if let Some(id) = result.release {
            DesktopWorkspace::application()?.tasks.release(id);
        }
        let mut draft = None;
        let current = sel.unchanged();
        if let Some(review) = &mut sel.review {
            if let Some(index) = result.unknown {
                review.unknown.insert(index);
                review.invalid[index] = true;
            }
            if result.event.command.op == "inspect" {
                if let Some(input) = result.checked.filter(|_| current).and_then(|checked| {
                    review.accept(
                        sheet.core.mode() == "ai",
                        checked,
                        &mut result.event,
                        &sheet.status.complete,
                    )
                }) {
                    draft = input;
                } else {
                    review.approved = false;
                    review.confirmation = None;
                    result.event.checked = None;
                    result
                        .event
                        .message
                        .get_or_insert_with(|| error(-202, sel.en));
                }
                review.confirming = false;
            }
        }
        let reply = sheet.apply(result.event)?;
        let sel = sheet.selection.as_mut()?;
        if reply.action == "write" {
            sel.pending = Some(reply);
            return Some(true);
        }
        if let Some(review) = &mut sel.review {
            sheet.core.classify(&review.invalid)?;
            if reply.action == "summary" && reply.failed > 0 {
                review.confirmation = Some(Uuid::new_v4());
            }
        }
        sel.completed = Some(match reply.action {
            "deliver" => {
                let cards = reply
                    .ordered
                    .iter()
                    .map(|&i| sel.cards.get(i).map(Arc::as_ref))
                    .collect::<Option<Vec<_>>>()?;
                if draft
                    .and_then(|selection| delivery::start(selection, &cards, sel.en))
                    .is_some_and(|ticket| crate::ai::presenter::open(ticket, None, None, true))
                {
                    "close"
                } else {
                    sheet.status.notice = Notice::Message {
                        text: label(sel.en, "无法创建对话。", "Could not open chat."),
                    };
                    "idle"
                }
            }
            "saved" | "summary" if sheet.core.mode() != "export" => "refresh",
            "summary" if sheet.status.complete.len() > sel.previous => {
                // A failed or cancelled retry must not replace the last successful folder.
                sel.successful = sel.review.as_ref()?.writer.clone();
                "idle"
            }
            _ => "idle",
        });
        Some(false)
    }
}
