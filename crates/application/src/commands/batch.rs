//! One library sheet owns a single frozen operation. Native tasks return
//! receipts to that sheet, never to whichever list is currently visible.
mod delivery;
mod export;
pub(crate) use export::Exporter;
mod inspect;
mod selection;
pub use selection::Record;

use andthen_core::browse::batch::{Command, Frozen, Reply, Session, allows_close};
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

struct Sheet {
    selection: Option<selection::Selection>,
    page: Option<Page>,
    core: Session,
    status: Status,
    follow_ticket: Option<u64>,
}

#[derive(Default)]
struct Status {
    busy: bool,
    more: bool,
    revision: String,
    saved: String,
    complete: HashMap<String, String>,
    errors: HashMap<String, String>,
    notice: Notice,
}

#[derive(Default)]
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

struct Removal {
    id: Uuid,
    clear: bool,
    total: usize,
}
#[derive(Default)]
struct Event {
    command: Command,
    message: Option<String>,
    issues: Option<HashMap<String, String>>,
    checked: Option<Vec<Uuid>>,
}

impl Sheet {
    fn new(core: Session) -> Self {
        Self {
            core,
            selection: None,
            page: None,
            status: Status::default(),
            follow_ticket: None,
        }
    }

    fn begin(&mut self) -> Option<Reply> {
        let op = match self.core.mode() {
            "delete" | "clear" => "batch.more",
            "export" | "ai" => "batch.inspect",
            "merge" | "tag" => return Some(Reply::new("idle")),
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
        self.page = (reply.action == "page").then(|| Page {
            id: self.core.id(),
            ticket: reply.ticket,
            start: reply.start,
            end: reply.end,
        });
        self.status.busy = reply.busy;
        self.status.more = reply.more;
        self.status.revision.clone_from(&reply.revision);
        self.follow_ticket = (reply.action == "follow").then_some(reply.ticket);
    }

    fn apply(&mut self, event: Event) -> Option<Reply> {
        let Event {
            mut command,
            message,
            issues,
            checked,
            ..
        } = event;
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
fn sync_review(sheet: &mut Option<Sheet>, removal: Option<Removal>) -> Option<()> {
    if let Some(r) = removal {
        if sheet
            .as_ref()
            .is_none_or(|s| s.core.id() != r.id && allows_close(s.core.mode(), s.status.busy))
        {
            let mut next = Sheet::new(Session::removal(r.id, r.clear, r.total)?);
            next.begin()?;
            *sheet = Some(next);
        }
    } else if sheet
        .as_ref()
        .is_some_and(|s| matches!(s.core.mode(), "clear" | "delete"))
    {
        *sheet = None;
    }
    Some(())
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
mod tests {
    use super::*;
    use andthen_core::browse::batch::{Row, Submission};
    const ID: Uuid = Uuid::from_u128(1);
    const A: &str = "AA000000-0000-0000-0000-000000000002";
    const B: &str = "BB000000-0000-0000-0000-000000000003";

    fn opened(mode: &str) -> (Sheet, Reply) {
        let rows = [(A, "甲"), (B, "乙")]
            .into_iter()
            .map(|(id, text)| Row {
                id: id.parse().unwrap(),
                text: text.into(),
                invalid: false,
            })
            .collect();
        let core = Session::new(Frozen {
            id: ID,
            mode: mode.into(),
            rows,
            total: 2,
        })
        .unwrap();
        let mut sheet = Sheet::new(core);
        let reply = sheet.begin().unwrap();
        (sheet, reply)
    }
    fn command(op: &str) -> Event {
        let submission = Submission {
            ids: vec![B.parse().unwrap(), A.parse().unwrap()],
            separator: "\n".into(),
            revision: "1".into(),
            tags: vec!["设计".into()],
            command: Some("0:2".into()),
            ..Default::default()
        };
        Event {
            command: Command {
                id: ID,
                op: op.into(),
                submission: Some(submission),
                ..Default::default()
            },
            ..Default::default()
        }
    }
    fn inspection(ticket: u64, checked: &[&str]) -> Event {
        Event {
            command: Command {
                id: ID,
                op: "inspect".into(),
                ticket,
                ..Default::default()
            },
            issues: Some(Default::default()),
            checked: Some(checked.iter().map(|id| id.parse().unwrap()).collect()),
            ..Default::default()
        }
    }

    #[test]
    fn tag_retry_publishes_only_accepted_receipts_by_record_id() {
        let (mut sheet, start) = opened("tag");
        assert_eq!(start.action, "idle");
        let first = sheet.apply(command("batch.tag")).unwrap();
        assert_eq!(first.index, 1);
        assert!(!allows_close(sheet.core.mode(), sheet.status.busy));
        assert!(matches!(
            sheet.status.notice,
            Notice::Write { position: 1, .. }
        ));
        let result = |ticket, id: &str, ok, message: &str| Event {
            command: Command {
                id: ID,
                op: "write".into(),
                ticket,
                row: Some(id.parse().unwrap()),
                ok,
                ..Default::default()
            },
            message: Some(message.into()),
            ..Default::default()
        };
        assert!(
            sheet
                .apply(result(first.ticket, A, true, "wrong"))
                .is_none()
        );
        sheet
            .apply(result(first.ticket, B, true, "已完成"))
            .unwrap();
        sheet.apply(result(first.ticket, A, false, "离线")).unwrap();
        assert_eq!(sheet.status.complete[B], "已完成");
        assert_eq!(sheet.status.errors[A], "离线");
        assert!(matches!(
            sheet.status.notice,
            Notice::Summary { failed: 1, .. }
        ));
        let retry = sheet.apply(command("batch.tag")).unwrap();
        assert_eq!(retry.count, 1);
        assert!(
            sheet
                .apply(result(first.ticket, A, true, "已完成"))
                .is_none()
        );
        sheet
            .apply(result(retry.ticket, A, true, "已完成"))
            .unwrap();
        assert!(sheet.status.errors.is_empty());
        assert!(matches!(
            sheet.status.notice,
            Notice::Summary { done: 2, .. }
        ));
    }

    #[test]
    fn only_the_complete_current_inspection_can_deliver_the_frozen_order() {
        let (mut sheet, start) = opened("ai");
        sheet.apply(inspection(start.ticket, &[A, B])).unwrap();
        let plan = sheet.apply(command("batch.ai")).unwrap();
        assert!(sheet.apply(inspection(start.ticket, &[B, A])).is_none());
        assert!(sheet.apply(inspection(plan.ticket, &[A, B])).is_none());
        assert!(sheet.apply(inspection(plan.ticket, &[B])).is_none());
        let output = sheet.apply(inspection(plan.ticket, &[B, A])).unwrap();
        assert_eq!(output.action, "deliver");
        assert_eq!(output.ordered, [1, 0]);
        assert!(sheet.apply(inspection(plan.ticket, &[B, A])).is_none());
    }

    #[test]
    fn inspection_defers_removal_and_cancel_discards_a_late_page() {
        let (sheet, start) = opened("export");
        assert_eq!(start.action, "inspect");
        let batch = BatchSession(std::cell::RefCell::new(Some(sheet)));
        let clear = || {
            sync_review(
                &mut batch.0.borrow_mut(),
                Some(Removal {
                    id: A.parse().unwrap(),
                    clear: true,
                    total: 63,
                }),
            )
            .unwrap()
        };
        clear();
        {
            let mut state = batch.0.borrow_mut();
            let sheet = state.as_mut().unwrap();
            assert_eq!(sheet.core.mode(), "export");
            sheet.apply(inspection(start.ticket, &[A, B])).unwrap();
        }
        clear();
        let page = batch.status(A).unwrap().2.unwrap();
        assert_eq!(page.end, 60);
        batch.perform("batch.cancel", A, String::new()).unwrap();
        assert_eq!(batch.finish_page(page, true), None);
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
        assert!(batch.perform("batch.delete", A, String::new()).is_none());
        assert!(action("batch.delete").unwrap().review.is_some());
        assert!(batch.status(B).is_none());
    }

    #[test]
    fn merge_is_bound_to_the_ordered_preview_and_reentrant_follow_ticket() {
        let (mut sheet, start) = opened("merge");
        assert_eq!(start.action, "idle");
        let follow = sheet.apply(command("batch.follow")).unwrap();
        assert_eq!(sheet.follow_ticket, Some(follow.ticket));
        let copy = sheet.apply(command("batch.copy")).unwrap();
        assert_eq!(
            sheet.core.merged_text(&copy.revision).as_deref(),
            Some("乙\n甲")
        );
        assert_eq!(copy.ordered, [1, 0]);
        assert_eq!(sheet.follow_ticket, None);
        let save = sheet.apply(command("batch.note")).unwrap();
        let receipt = |ticket| Event {
            command: Command {
                id: ID,
                op: "save".into(),
                ticket,
                ok: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(sheet.apply(receipt(copy.ticket)).is_none());
        sheet.apply(receipt(save.ticket)).unwrap();
        assert_eq!(sheet.status.saved, "1");
        assert!(sheet.apply(receipt(save.ticket)).is_none());
        assert!(sheet.apply(command("batch.note")).is_none());
    }
}
