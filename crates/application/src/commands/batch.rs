//! One library sheet owns a single frozen operation. Native tasks return
//! receipts to that sheet, never to whichever list is currently visible.
//! Result dictionaries are only serialized on publish, not for every write.
mod delivery;
mod export;
pub(crate) use export::Exporter;
mod inspect;
mod selection;
pub use selection::Record;

use andthen_core::browse::batch::{Command, Frozen, Reply, Session, allows_close};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// The application owns page tickets. Only the reader that actually finished
/// a page may advance the destructive sheet past its busy state.
#[derive(Default)]
pub struct BatchSession(std::cell::RefCell<Option<Sheet>>);
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Page {
    id: Uuid,
    ticket: u64,
    pub start: usize,
    pub end: usize,
}

impl BatchSession {
    pub fn can_close(&self) -> bool {
        self.0
            .borrow()
            .as_ref()
            .is_none_or(|sheet| allows_close(sheet.core.mode(), sheet.status.busy))
    }

    pub fn status(&self, id: &str) -> Option<(bool, bool, Option<Page>)> {
        let current = self.0.borrow();
        let sheet = current.as_ref()?;
        (Uuid::parse_str(id).ok()? == sheet.core.id()).then_some((
            sheet.status.busy,
            sheet.status.more,
            sheet.page,
        ))
    }

    pub fn finish_page(&self, page: Page, ok: bool) -> Option<bool> {
        let mut current = self.0.borrow_mut();
        let sheet = current.as_mut()?;
        if sheet.page != Some(page) {
            return None;
        }
        let command = Command {
            id: page.id,
            ticket: page.ticket,
            op: "page".into(),
            ok,
            ..Default::default()
        };
        let reply = sheet.core.dispatch(command)?;
        sheet.track(&reply);
        Some(reply.more)
    }
}

pub(super) struct Sheet {
    selection: Option<selection::Selection>,
    page: Option<Page>,
    core: Session,
    dirty: bool,
    status: Status,
    notice_ticket: Option<u64>,
}

#[derive(Default, Serialize)]
struct Status {
    busy: bool,
    more: bool,
    revision: String,
    saved: String,
    complete: HashMap<String, String>,
    errors: HashMap<String, String>,
    notice: Notice,
}

#[derive(Default, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Notice {
    #[default]
    None,
    Write {
        position: usize,
        count: usize,
    },
    Summary {
        done: usize,
        failed: usize,
        skipped: usize,
    },
    Saved,
    Message {
        text: String,
    },
}

#[derive(Deserialize)]
#[cfg(test)]
struct Open {
    source: Frozen,
}
#[cfg(test)]
#[derive(Deserialize)]
struct Sync {
    removal: Option<Removal>,
}
#[derive(Deserialize)]
struct Removal {
    id: Uuid,
    #[serde(default)]
    clear: bool,
    #[serde(default)]
    total: usize,
}
#[derive(Deserialize)]
struct Event {
    command: Command,
    message: Option<String>,
    issues: Option<HashMap<String, String>>,
    checked: Option<Vec<Uuid>>,
}

#[cfg(test)]
#[derive(Serialize)]
struct Snapshot<'a> {
    mode: &'a str,
    status: &'a Status,
    page: Option<Reply>,
}

#[cfg(test)]
fn encode<T: Serialize>(t: T) -> Option<Vec<u8>> {
    serde_json::to_vec(&t).ok()
}

impl Sheet {
    fn new(core: Session) -> Self {
        Self {
            core,
            selection: None,
            page: None,
            dirty: true,
            status: Status::default(),
            notice_ticket: None,
        }
    }

    fn begin(&mut self) -> Option<Reply> {
        let op = match self.core.mode() {
            "delete" | "clear" => "batch.more",
            "export" | "ai" => "batch.inspect",
            "merge" => return Some(Reply::new("menu")),
            "tag" => return Some(Reply::new("idle")),
            _ => return None,
        };
        let command = Command {
            id: self.core.id(),
            op: op.to_owned(),
            ..Default::default()
        };
        let reply = self.core.dispatch(command)?;
        self.track(&reply);
        Some(reply)
    }

    fn track(&mut self, reply: &Reply) {
        self.dirty = true;
        self.page = (reply.action == "page").then(|| Page {
            id: self.core.id(),
            ticket: reply.ticket,
            start: reply.start,
            end: reply.end,
        });
        self.status.busy = reply.busy;
        self.status.more = reply.more;
        self.status.revision.clone_from(&reply.revision);
        self.notice_ticket = matches!(reply.action, "copy" | "directory" | "follow" | "deliver")
            .then_some(reply.ticket);
    }

    fn apply(&mut self, event: Event) -> Option<Reply> {
        let Event {
            mut command,
            message,
            issues,
            checked,
            ..
        } = event;
        if command.op == "notice" {
            if command.id != self.core.id() || self.notice_ticket != Some(command.ticket) {
                return None;
            }
            self.status.notice = Notice::Message { text: message? };
            self.notice_ticket = None;
            self.dirty = true;
            return Some(Reply::new("idle"));
        }
        if command.op == "inspect" {
            command.ok = if let Some(ids) = checked {
                if !self.core.inspecting(&ids) {
                    return None;
                }
                issues.as_ref()?.is_empty() && message.is_none()
            } else {
                // A transport failure can end the busy state but never
                // authorize delivery of an unchecked image.
                message.as_ref()?;
                false
            };
        }
        let inspection = command.op == "inspect";
        let write = command.op == "write";
        let row = command.row;
        let ok = command.ok;
        let reply = self.core.dispatch(command)?;
        self.track(&reply);
        if inspection {
            self.status.errors = issues.unwrap_or_default();
        }
        let mut notice = Notice::None;
        if write {
            // Session accepted this exact row on the current write attempt.
            let id = row?.to_string().to_ascii_uppercase();
            if ok {
                self.status.errors.remove(&id);
                self.status.complete.insert(id, message.unwrap_or_default());
            } else {
                self.status.errors.insert(id, message.unwrap_or_default());
            }
        } else if let Some(text) = message {
            notice = Notice::Message { text };
        }
        self.status.notice = match reply.action {
            "write" => Notice::Write {
                position: reply.position,
                count: reply.count,
            },
            "summary" => Notice::Summary {
                done: reply.done,
                failed: reply.failed,
                skipped: reply.skipped,
            },
            "saved" => {
                self.status.saved.clone_from(&reply.revision);
                Notice::Saved
            }
            _ => notice,
        };
        Some(reply)
    }
}

/// A pending picker, write or inspection receipt may never be retired by a
/// pending deletion. The next refresh reconciles once that operation finishes.
fn sync_review(sheet: &mut Option<Sheet>, removal: Option<Removal>) -> Option<Option<Reply>> {
    if let Some(r) = removal {
        if sheet
            .as_ref()
            .is_none_or(|s| s.core.id() != r.id && allows_close(s.core.mode(), s.status.busy))
        {
            let mut next = Sheet::new(Session::removal(r.id, r.clear, r.total)?);
            let page = next.begin()?;
            *sheet = Some(next);
            return Some(Some(page));
        }
    } else if sheet
        .as_ref()
        .is_some_and(|s| matches!(s.core.mode(), "clear" | "delete"))
    {
        *sheet = None;
    }
    Some(None)
}

impl BatchSession {
    /// Read the workspace ticket and the active sheet together. Only native
    /// picker and menu resources are retained by the window adapter.
    pub fn current(&self, removals: &crate::removal::Removals) -> Option<(String, String, bool)> {
        let removal = removals.pending_review().and_then(|id| {
            let (total, clear) = removals.identity(id)?;
            Some(Removal { id, total, clear })
        });
        let mut state = self.0.borrow_mut();
        sync_review(&mut state, removal)?;
        let sheet = state.as_ref()?;
        Some((
            sheet.core.id().to_string().to_ascii_uppercase(),
            sheet.core.mode().to_owned(),
            sheet.core.mode() == "export" && !sheet.status.complete.is_empty(),
        ))
    }
}

fn apply_review(sheet: &mut Option<Sheet>, event: Event) -> Option<Reply> {
    let reply = sheet.as_mut()?.apply(event)?;
    if matches!(reply.action, "close" | "delete" | "manage") {
        *sheet = None;
    }
    Some(reply)
}

#[cfg(test)]
pub(super) fn step(sheet: &mut Option<Sheet>, op: &str, bytes: &[u8]) -> Option<Vec<u8>> {
    match op {
        #[cfg(test)]
        "batch.open" => {
            if sheet.as_ref().is_some_and(|s| s.status.busy) {
                return None;
            }
            let open: Open = serde_json::from_slice(bytes).ok()?;
            let mut next = Sheet::new(Session::new(open.source)?);
            if matches!(next.core.mode(), "clear" | "delete") {
                return None;
            }
            let start = next.begin()?;
            *sheet = Some(next);
            encode(start)
        }
        #[cfg(test)]
        "batch.sync" => {
            let Sync { removal } = serde_json::from_slice(bytes).ok()?;
            let page = sync_review(sheet, removal)?;
            let Some(active) = sheet.as_mut() else {
                return encode(Snapshot {
                    mode: "",
                    status: &Status::default(),
                    page: None,
                });
            };
            if !active.dirty {
                return None;
            }
            active.dirty = false;
            encode(Snapshot {
                mode: active.core.mode(),
                status: &active.status,
                page,
            })
        }
        "batch.step" => {
            let event: Event = serde_json::from_slice(bytes).ok()?;
            if event.command.op == "page"
                && crate::workspace::DesktopWorkspace::application().is_some()
            {
                return None;
            }
            encode(apply_review(sheet, event)?)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::LibraryPanels;
    use serde_json::{Value, json};
    const ID: &str = "CC000000-0000-0000-0000-000000000001";
    const A: &str = "AA000000-0000-0000-0000-000000000002";
    const B: &str = "BB000000-0000-0000-0000-000000000003";

    fn run(state: &mut LibraryPanels, req: Value) -> Option<Value> {
        serde_json::from_slice(&state.step(&serde_json::to_vec(&req).unwrap())?).ok()
    }
    fn open(mode: &str) -> Value {
        json!({"op":"batch.open","source":{"id":ID,"mode":mode,"total":2,"rows":[
            {"id":A,"text":"甲","invalid":false,"source":"one"},
            {"id":B,"text":"乙","invalid":false,"source":"two"}
        ]}})
    }
    fn command(op: &str) -> Value {
        let payload = json!({"ids":[B,A],"revision":"1","separator":"\n","tags":["设计"]});
        json!({"op":"batch.step","command":{"id":ID,"op":op,"value":payload.to_string()}})
    }
    fn sync() -> Value {
        json!({"op":"batch.sync"})
    }

    #[test]
    fn tag_retry_publishes_only_accepted_receipts_by_record_id() {
        let mut s = LibraryPanels::default();
        assert_eq!(run(&mut s, open("tag")).unwrap()["action"], "idle");
        let first = run(&mut s, command("batch.tag")).unwrap();
        assert_eq!(first["index"], 1);
        let ticket = &first["ticket"];
        assert!(run(&mut s, open("ai")).is_none());
        assert_eq!(
            run(&mut s, sync()).unwrap()["status"]["notice"]["position"],
            1
        );
        assert!(run(&mut s, sync()).is_none());
        let result = |id, ok, message: &str| {
            json!({"op":"batch.step","message":message,
            "command":{"op":"write","ticket":ticket,"row":id,"id":ID,"ok":ok}})
        };
        assert!(run(&mut s, result(A, true, "wrong")).is_none());
        run(&mut s, result(B, true, "已完成")).unwrap();
        run(&mut s, result(A, false, "离线")).unwrap();
        let view = run(&mut s, sync()).unwrap();
        assert_eq!(view["status"]["complete"][B], "已完成");
        assert_eq!(view["status"]["errors"][A], "离线");
        assert_eq!(view["status"]["notice"]["failed"], 1);
        let retry = run(&mut s, command("batch.tag")).unwrap();
        assert_eq!(retry["count"], 1);
        let mut ok = result(A, true, "已完成");
        assert!(run(&mut s, ok.clone()).is_none());
        ok["command"]["ticket"] = retry["ticket"].clone();
        run(&mut s, ok).unwrap();
        let view = run(&mut s, sync()).unwrap();
        assert_eq!(view["status"]["errors"], json!({}));
        assert_eq!(view["status"]["notice"]["done"], 2);
    }

    #[test]
    fn only_the_complete_current_inspection_can_deliver_the_frozen_order() {
        let mut state = LibraryPanels::default();
        let open = run(&mut state, open("ai")).unwrap();
        let receipt = |ticket: &Value, checked: Value| {
            json!({
                "op":"batch.step","issues":{},"checked":checked,
                "command":{"op":"inspect","ticket":ticket,"id":ID}
            })
        };
        run(&mut state, receipt(&open["ticket"], json!([A, B]))).unwrap();
        let plan = run(&mut state, command("batch.ai")).unwrap();
        assert!(run(&mut state, receipt(&open["ticket"], json!([B, A]))).is_none());
        assert!(run(&mut state, receipt(&plan["ticket"], json!([A, B]))).is_none());
        assert!(run(&mut state, receipt(&plan["ticket"], json!([B]))).is_none());
        let accepted = receipt(&plan["ticket"], json!([B, A]));
        let output = run(&mut state, accepted.clone()).unwrap();
        assert_eq!(output["action"], "deliver");
        assert_eq!(output["ordered"], json!([1, 0]));
        assert_eq!(output["sources"], json!(["two", "one"]));
        assert!(run(&mut state, accepted).is_none());
    }

    #[test]
    fn inspection_defers_removal_and_cancel_discards_a_late_page() {
        let mut s = LibraryPanels::default();
        let inspect = run(&mut s, open("export")).unwrap();
        assert_eq!(inspect["action"], "inspect");
        let clear = json!({"op":"batch.sync","removal":{"id":A,"clear":true,"total":63}});
        assert_eq!(run(&mut s, clear.clone()).unwrap()["mode"], "export");
        run(
            &mut s,
            json!({"op":"batch.step","issues":{},"checked":[A,B],"command":{"id":ID,
            "op":"inspect","ticket":inspect["ticket"]}}),
        )
        .unwrap();
        let next = run(&mut s, clear).unwrap();
        assert_eq!(next["mode"], "clear");
        assert_eq!(next["page"]["end"], 60);
        run(
            &mut s,
            json!({"op":"batch.step","command":{"id":A,"op":"batch.cancel"}}),
        )
        .unwrap();
        assert!(
            run(
                &mut s,
                json!({"op":"batch.step","command":{"id":A,"op":"page","ok":true,
            "ticket":next["page"]["ticket"]}})
            )
            .is_none()
        );
    }

    #[test]
    fn only_a_completed_reader_can_advance_the_current_review() {
        let batch = super::BatchSession::default();
        let open = |id: &str| {
            let removal = super::Removal {
                id: id.parse().unwrap(),
                clear: false,
                total: 61,
            };
            super::sync_review(&mut batch.0.borrow_mut(), Some(removal)).unwrap();
            batch.status(id).unwrap().2.unwrap()
        };
        let action = |op: &str| batch.perform(op, B, String::new());
        let old = open(A);
        let first = open(B);
        assert_eq!(batch.finish_page(old, true), None);
        assert!(action("batch.delete").is_none());
        assert_eq!(batch.finish_page(first, true), Some(true));
        assert_eq!(batch.finish_page(first, true), None);
        action("batch.more").unwrap();
        let next = batch.status(B).unwrap().2.unwrap();
        assert_eq!((next.start, next.end), (60, 61));
        assert_eq!(batch.finish_page(next, false), Some(true));
        assert!(action("batch.delete").is_none());
        action("batch.more").unwrap();
        let retry = batch.status(B).unwrap().2.unwrap();
        assert_eq!(batch.finish_page(retry, true), Some(false));
        action("batch.delete").unwrap();
        assert!(batch.status(B).is_none());
    }

    #[test]
    fn replacing_a_pending_removal_never_reuses_its_page_or_delete_target() {
        let mut s = LibraryPanels::default();
        let removal =
            |id: &str| json!({"op":"batch.sync","removal":{"id":id,"clear":false,"total":1}});
        let old = run(&mut s, removal(A)).unwrap();
        let new = run(&mut s, removal(B)).unwrap();
        let receipt = |id: &str, ticket: &Value| {
            json!({"op":"batch.step","command":{
            "id":id,"op":"page","ticket":ticket,"ok":true}})
        };
        assert!(run(&mut s, receipt(A, &old["page"]["ticket"])).is_none());
        run(&mut s, receipt(B, &new["page"]["ticket"])).unwrap();
        assert!(
            run(
                &mut s,
                json!({"op":"batch.step","command":{"id":A,"op":"batch.delete"}})
            )
            .is_none()
        );
        let delete = run(
            &mut s,
            json!({"op":"batch.step","command":{"id":B,"op":"batch.delete"}}),
        )
        .unwrap();
        assert_eq!(delete["action"], "delete");
    }

    #[test]
    fn merge_feedback_is_scoped_to_the_ordered_preview_and_single_use() {
        let mut s = LibraryPanels::default();
        assert_eq!(run(&mut s, open("merge")).unwrap()["action"], "menu");
        let copy = run(&mut s, command("batch.copy")).unwrap();
        assert_eq!(copy["text"], "乙\n甲");
        assert_eq!(copy["sources"], json!(["two", "one"]));
        let feedback = json!({"op":"batch.step","message":"Copied","command":{"id":ID,
            "ticket":copy["ticket"],"op":"notice"}});
        run(&mut s, feedback.clone()).unwrap();
        assert!(run(&mut s, feedback).is_none());
        let save = run(&mut s, command("batch.note")).unwrap();
        run(
            &mut s,
            json!({"op":"batch.step","command":{"id":ID,"op":"save","ok":true,
            "ticket":save["ticket"]}}),
        )
        .unwrap();
        assert_eq!(run(&mut s, sync()).unwrap()["status"]["saved"], "1");
        assert!(run(&mut s, command("batch.note")).is_none());
    }
}
