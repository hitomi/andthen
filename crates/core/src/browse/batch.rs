//! A batch is a frozen sheet, not the gallery's current selection. Only
//! immutable row indices are handed back to the native IO adapter. Accept a
//! receipt once, from the active attempt, for its exact expected item.
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

pub const SEPARATORS: [&str; 4] = ["\n\n", "\n", " ", ""];
pub fn tags(input: &str) -> Vec<String> {
    input
        .split([',', '，', '\n'])
        .map(|s| s.trim_matches(crate::whitespace))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn merged<'a>(text: impl Iterator<Item = &'a str>, separator: &str) -> String {
    text.collect::<Vec<_>>().join(separator)
}

pub fn allows_close(mode: &str, busy: bool) -> bool {
    !busy || matches!(mode, "delete" | "clear")
}

pub fn ready(mode: &str, count: usize, pending: usize, has_errors: bool, tags_ready: bool) -> bool {
    pending > 0
        && match mode {
            "merge" | "ai" => pending == count && !has_errors,
            "tag" => tags_ready,
            "export" => true,
            _ => false,
        }
}

pub struct Row {
    pub id: Uuid,
    pub invalid: bool,
    pub text: std::sync::Arc<str>,
}
pub struct Frozen {
    pub id: Uuid,
    pub mode: String,
    pub rows: Vec<Row>,
    pub total: usize,
}
#[derive(Clone, Default, Deserialize)]
pub struct Submission {
    pub ids: Vec<Uuid>,
    pub separator: String,
    pub tags: Vec<String>,
    pub revision: String,
    pub command: Option<String>,
    pub confirmation: Option<Uuid>,
}
#[derive(Default)]
pub struct Command {
    pub id: Uuid,
    pub op: String,
    pub submission: Option<Submission>,
    pub ticket: u64,
    pub row: Option<Uuid>,
    pub ok: bool,
}
#[derive(Default)]
pub struct Reply {
    pub action: &'static str,
    pub ticket: u64,
    pub revision: String,
    pub busy: bool,
    pub ordered: Vec<usize>,
    pub tags: Vec<String>,
    pub index: usize,
    pub position: usize,
    pub count: usize,
    pub done: usize,
    pub failed: usize,
    pub skipped: usize,
    pub start: usize,
    pub end: usize,
    pub more: bool,
}
impl Reply {
    pub fn new(action: &'static str) -> Self {
        Self {
            action,
            ..Default::default()
        }
    }
}

struct Writes {
    ordered: Vec<usize>,
    pending: Vec<usize>,
    tags: Vec<String>,
    initial: usize,
}

struct Attempt {
    plan: Writes,
    cursor: usize,
    failed: usize,
}
impl Attempt {
    fn step(&self) -> Reply {
        let total = self.plan.pending.len();
        if let Some(&index) = self.plan.pending.get(self.cursor) {
            Reply {
                index,
                position: self.cursor + 1,
                count: total,
                ..Reply::new("write")
            }
        } else {
            Reply {
                done: self.plan.initial + total - self.failed,
                failed: self.failed,
                skipped: self.plan.ordered.len() - self.plan.initial - total,
                ..Reply::new("summary")
            }
        }
    }
}
enum Phase {
    Idle,
    Reading(usize),
    Inspect {
        deliver: bool,
        ordered: Vec<usize>,
        confirm: Option<Attempt>,
    },
    Picking(Attempt),
    Writing(Attempt),
    Saving,
    Closed,
}

pub struct Session {
    frozen: Frozen,
    phase: Phase,
    completed: HashSet<Uuid>,
    submitted: Option<Vec<String>>,
    revision: String,
    layout: (Vec<usize>, String),
    saved: String,
    ticket: u64,
    loaded: usize,
    read_error: bool,
}

impl Session {
    pub fn id(&self) -> Uuid {
        self.frozen.id
    }

    pub fn mode(&self) -> &str {
        &self.frozen.mode
    }

    /// Materialize a validated layout only when the caller has no result
    /// for this revision yet.
    pub fn merged_text(&self, revision: &str) -> Option<String> {
        if self.mode() != "merge" || revision != self.revision || self.layout.0.is_empty() {
            return None;
        }
        let (order, separator) = &self.layout;
        Some(merged(
            order.iter().map(|&i| self.frozen.rows[i].text.as_ref()),
            separator,
        ))
    }

    pub fn inspecting(&self, checked: &[Uuid]) -> bool {
        let Phase::Inspect { ordered, .. } = &self.phase else {
            return false;
        };
        ordered
            .iter()
            .map(|&i| self.frozen.rows[i].id)
            .eq(checked.iter().copied())
    }

    /// The application supplies the catalog's per-position decisions only
    /// after validating the entire frozen selection.
    pub fn classify(&mut self, invalid: &[bool]) -> Option<()> {
        if !matches!(self.phase, Phase::Idle)
            || !matches!(self.mode(), "export" | "ai")
            || invalid.len() != self.frozen.rows.len()
        {
            return None;
        }
        for (row, &invalid) in self.frozen.rows.iter_mut().zip(invalid) {
            row.invalid = invalid;
        }
        Some(())
    }

    pub fn removal(id: Uuid, clear: bool, total: usize) -> Option<Self> {
        Self::new(Frozen {
            id,
            mode: if clear { "clear" } else { "delete" }.into(),
            rows: Vec::new(),
            total,
        })
    }

    pub fn new(frozen: Frozen) -> Option<Self> {
        let mut ids = HashSet::new();
        if frozen.total == 0 || !frozen.rows.iter().all(|r| ids.insert(r.id)) {
            return None;
        }
        match frozen.mode.as_str() {
            "clear" | "delete" if frozen.rows.is_empty() => (),
            "merge" | "tag" | "ai" | "export" if frozen.rows.len() == frozen.total => (),
            _ => return None,
        }
        Some(Self {
            frozen,
            phase: Phase::Idle,
            completed: HashSet::new(),
            submitted: None,
            revision: String::new(),
            layout: Default::default(),
            saved: String::new(),
            ticket: 0,
            loaded: 0,
            read_error: false,
        })
    }

    fn plan(&self, op: &str, submission: &Submission) -> Option<Writes> {
        let rows = &self.frozen.rows;
        if !SEPARATORS.contains(&submission.separator.as_str()) || submission.ids.len() > rows.len()
        {
            return None;
        }
        // Session creation checked that row IDs are unique. Taking each
        // position once rejects both repeated IDs and IDs from another sheet.
        let mut positions: HashMap<_, _> = rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.id, i))
            .collect();
        let mut ordered = Vec::with_capacity(submission.ids.len());
        let mut pending = Vec::new();
        let mut initial = 0;
        for id in &submission.ids {
            let index = positions.remove(id)?;
            ordered.push(index);
            if self.completed.contains(id) {
                initial += 1;
            } else if !rows[index].invalid {
                pending.push(index);
            }
        }
        let tags: Vec<_> = submission
            .tags
            .iter()
            .map(|s| s.trim_matches(crate::whitespace))
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        let full = !pending.is_empty() && pending.len() == ordered.len();
        match (self.mode(), op) {
            ("tag", "batch.tag")
                if !pending.is_empty()
                    && !tags.is_empty()
                    && self.submitted.as_ref().is_none_or(|s| s == &tags) => {}
            ("export", "batch.export" | "batch.confirm") if !pending.is_empty() => (),
            ("export", "batch.directory") | ("export" | "ai", "batch.inspect") => (),
            ("ai", "batch.ai")
            | ("merge", "batch.copy" | "batch.note" | "batch.follow" | "batch.manage")
                if full => {}
            _ => return None,
        }
        Some(Writes {
            ordered,
            pending,
            tags,
            initial,
        })
    }

    fn begin(&mut self, c: Command) -> Option<Reply> {
        let mode = self.frozen.mode.as_str();
        if matches!(mode, "delete" | "clear") {
            return match c.op.as_str() {
                "batch.more" if self.loaded < self.frozen.total => {
                    let end = (self.loaded + 60).min(self.frozen.total);
                    self.phase = Phase::Reading(end);
                    Some(Reply {
                        start: self.loaded,
                        end,
                        ..Reply::new("page")
                    })
                }
                "batch.delete" if !self.read_error && self.loaded > 0 => {
                    self.phase = Phase::Closed;
                    Some(Reply::new("delete"))
                }
                _ => None,
            };
        }
        let rows = &self.frozen.rows;
        let submission = match c.submission {
            Some(submission) => submission,
            None if c.op == "batch.inspect" => Submission {
                ids: rows.iter().map(|r| r.id).collect(),
                revision: "0".into(),
                ..Default::default()
            },
            None => return None,
        };
        let revision = submission.revision.parse::<u64>().ok()?;
        if revision.to_string() != submission.revision
            || revision < self.revision.parse::<u64>().unwrap_or(0)
        {
            return None;
        }
        let plan = self.plan(&c.op, &submission)?;
        // The preview revision names an exact order and separator. Tag text
        // can still change in place until a write succeeds.
        let layout = (plan.ordered.clone(), submission.separator);
        if self.revision == submission.revision && self.layout != layout {
            return None;
        }
        let reply = match c.op.as_str() {
            "batch.confirm" => {
                let ordered = plan.ordered.clone();
                self.phase = Phase::Inspect {
                    deliver: false,
                    ordered: ordered.clone(),
                    confirm: Some(Attempt {
                        plan,
                        cursor: 0,
                        failed: 0,
                    }),
                };
                Reply {
                    ordered,
                    ..Reply::new("inspect")
                }
            }
            "batch.tag" | "batch.export" => {
                let tags = plan.tags.clone();
                let attempt = Attempt {
                    plan,
                    cursor: 0,
                    failed: 0,
                };
                let mut action = if mode == "tag" {
                    let next = attempt.step();
                    self.phase = Phase::Writing(attempt);
                    next
                } else {
                    self.phase = Phase::Picking(attempt);
                    Reply::new("choose")
                };
                action.tags = tags;
                action
            }
            "batch.inspect" | "batch.ai" => {
                let ai = c.op == "batch.ai";
                self.phase = Phase::Inspect {
                    deliver: ai,
                    confirm: None,
                    ordered: plan.ordered.clone(),
                };
                Reply {
                    ordered: plan.ordered,
                    ..Reply::new("inspect")
                }
            }
            "batch.directory" if !self.completed.is_empty() => Reply::new("directory"),
            "batch.manage" => Reply::new("manage"),
            "batch.copy" | "batch.note" | "batch.follow" => {
                let mut result = match c.op.as_str() {
                    "batch.note" if self.saved != submission.revision => {
                        self.phase = Phase::Saving;
                        Reply::new("save")
                    }
                    "batch.copy" => Reply::new("copy"),
                    "batch.follow" if submission.command.is_some() => Reply::new("follow"),
                    _ => return None,
                };
                result.ordered = plan.ordered;
                result
            }
            _ => return None,
        };
        self.revision = submission.revision;
        self.layout = layout;
        Some(reply)
    }

    fn receipt(&mut self, c: Command) -> Option<Reply> {
        if c.ticket == 0 || self.ticket != c.ticket {
            return None;
        }
        let mut result = Reply::new("idle");
        match &mut self.phase {
            Phase::Reading(end) if c.op == "page" => {
                if c.ok {
                    self.loaded = *end;
                }
                self.read_error = !c.ok;
                result.more = self.loaded < self.frozen.total;
            }
            Phase::Inspect {
                deliver,
                ordered,
                confirm,
            } if c.op == "inspect" => {
                if c.ok
                    && let Some(attempt) = confirm.take()
                {
                    result = attempt.step();
                    self.phase = Phase::Writing(attempt);
                    return Some(result);
                }
                if *deliver && c.ok {
                    result.action = "deliver";
                    result.ordered = std::mem::take(ordered);
                }
            }
            Phase::Saving if c.op == "save" => {
                if c.ok {
                    self.saved = self.revision.clone();
                    result.action = "saved";
                }
            }
            Phase::Picking(_) if c.op == "choose" => {
                if c.ok {
                    let Phase::Picking(attempt) = std::mem::replace(&mut self.phase, Phase::Idle)
                    else {
                        return None;
                    };
                    let ordered = attempt.plan.ordered;
                    self.phase = Phase::Inspect {
                        deliver: false,
                        ordered: ordered.clone(),
                        confirm: None,
                    };
                    return Some(Reply {
                        ordered,
                        ..Reply::new("inspect")
                    });
                }
            }
            Phase::Writing(attempt) if c.op == "write" => {
                let &index = attempt.plan.pending.get(attempt.cursor)?;
                let id = self.frozen.rows[index].id;
                if c.row != Some(id) {
                    return None;
                }
                if c.ok {
                    self.completed.insert(id);
                    if self.frozen.mode == "tag" && self.submitted.is_none() {
                        self.submitted = Some(attempt.plan.tags.clone());
                    }
                } else {
                    attempt.failed += 1;
                }
                attempt.cursor += 1;
                result = attempt.step();
                if result.action == "write" {
                    return Some(result);
                }
            }
            _ => return None,
        }
        self.phase = Phase::Idle;
        Some(result)
    }
    pub fn dispatch(&mut self, c: Command) -> Option<Reply> {
        if c.id != self.frozen.id || matches!(self.phase, Phase::Closed) {
            return None;
        }
        let busy = !matches!(self.phase, Phase::Idle);
        let mut reply = if c.op == "batch.cancel" {
            if !allows_close(&self.frozen.mode, busy) {
                return None;
            }
            self.phase = Phase::Closed;
            Reply::new("close")
        } else if busy {
            self.receipt(c)?
        } else {
            let reply = self.begin(c)?;
            self.ticket = self.ticket.wrapping_add(1).max(1);
            reply
        };
        reply.ticket = self.ticket;
        reply.revision = self.revision.clone();
        reply.busy = !matches!(self.phase, Phase::Closed | Phase::Idle);
        Some(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn sheet(mode: &str) -> Session {
        let rows = (1..=2)
            .map(|n| Row {
                id: id(n),
                text: format!("项{n}\0").into(),
                invalid: false,
            })
            .collect();
        Session::new(Frozen {
            id: id(9),
            mode: mode.into(),
            rows,
            total: 2,
        })
        .unwrap()
    }

    fn submit(op: &str, order: impl Into<Vec<Uuid>>) -> Command {
        Command {
            id: id(9),
            op: op.into(),
            submission: Some(Submission {
                ids: order.into(),
                separator: "\n".into(),
                tags: vec!["甲".into()],
                revision: "1".into(),
                ..Default::default()
            }),
            ..Command::default()
        }
    }

    fn receipt(plan: &Reply, op: &str, row: Option<Uuid>, ok: bool) -> Command {
        Command {
            id: id(9),
            op: op.into(),
            ticket: plan.ticket,
            row,
            ok,
            ..Command::default()
        }
    }

    #[test]
    fn retry_uses_only_frozen_pending_rows_and_original_tags() {
        let frozen = || Frozen {
            id: id(9),
            mode: "tag".into(),
            rows: (1..=4)
                .map(|n| Row {
                    id: id(n),
                    text: "".into(),
                    invalid: n == 3,
                })
                .collect(),
            total: 4,
        };
        let mut duplicate = frozen();
        duplicate.rows[3].id = id(1);
        assert!(Session::new(duplicate).is_none());
        let mut batch = Session::new(frozen()).unwrap();
        let tag = |ids, revision: &str, name: &str| {
            let mut cmd = submit("batch.tag", ids);
            let input = cmd.submission.as_mut().unwrap();
            input.revision = revision.into();
            input.separator.clear();
            input.tags = vec![" ".into(), name.into()];
            cmd
        };
        let start = tag(vec![id(1), id(2), id(3), id(4)], "1", " 海岸 ");
        let mut next = batch.dispatch(start).unwrap();
        assert_eq!(next.tags, ["海岸"]);
        for (index, ok) in [(0, true), (1, true), (3, false)] {
            assert_eq!((next.action, next.index), ("write", index));
            let row = batch.frozen.rows[index].id;
            next = batch
                .dispatch(receipt(&next, "write", Some(row), ok))
                .unwrap();
        }
        assert_eq!((next.done, next.failed, next.skipped), (2, 1, 1));
        let retry = |name| tag(vec![id(4), id(3), id(1)], "2", name);
        assert!(batch.dispatch(retry("不同标签")).is_none());
        assert!(
            batch
                .dispatch(tag(vec![id(4), id(4)], "2", "海岸"))
                .is_none()
        );
        assert!(batch.dispatch(tag(vec![id(6)], "2", "海岸")).is_none());
        let write = batch.dispatch(retry("海岸")).unwrap();
        assert_eq!(batch.layout.0, [3, 2, 0]);
        assert_eq!((write.index, write.count), (3, 1));
        assert_eq!(write.tags, ["海岸"]);
        let end = batch
            .dispatch(receipt(&write, "write", Some(id(4)), true))
            .unwrap();
        assert_eq!((end.done, end.failed, end.skipped), (2, 0, 1));
        assert!(batch.dispatch(retry("海岸")).is_none());
    }

    #[test]
    fn export_confirmation_rechecks_classification_and_order_before_writing() {
        let mut batch = sheet("export");
        let order = [id(2), id(1)];
        let choose = batch.dispatch(submit("batch.export", order)).unwrap();
        let inspect = batch
            .dispatch(receipt(&choose, "choose", None, true))
            .unwrap();
        assert!(batch.inspecting(&order));
        assert!(batch.classify(&[true, false]).is_none());
        batch
            .dispatch(receipt(&inspect, "inspect", None, true))
            .unwrap();
        let confirm = || {
            let mut cmd = submit("batch.confirm", order);
            cmd.submission.as_mut().unwrap().confirmation = Some(id(10));
            cmd
        };
        batch.classify(&[true, true]).unwrap();
        assert!(batch.dispatch(confirm()).is_none());
        batch.classify(&[true, false]).unwrap();
        assert!(
            batch
                .dispatch(submit("batch.confirm", [id(1), id(2)]))
                .is_none()
        );
        let check = batch.dispatch(confirm()).unwrap();
        assert_eq!(check.ordered, [1, 0]);
        let write = batch
            .dispatch(receipt(&check, "inspect", None, true))
            .unwrap();
        assert_eq!((write.action, write.index, write.count), ("write", 1, 1));
        let end = batch
            .dispatch(receipt(&write, "write", Some(id(2)), true))
            .unwrap();
        assert_eq!((end.done, end.skipped), (1, 1));
        assert!(batch.dispatch(confirm()).is_none());
    }

    #[test]
    fn duplicate_receipts_and_late_completions_cannot_advance_a_retry() {
        let mut batch = sheet("tag");
        let start = || submit("batch.tag", [id(1), id(2)]);
        let a = batch.dispatch(start()).unwrap();
        assert!(
            batch
                .dispatch(receipt(&a, "write", Some(id(2)), true))
                .is_none()
        );
        let b = batch
            .dispatch(receipt(&a, "write", Some(id(1)), true))
            .unwrap();
        assert!(
            batch
                .dispatch(receipt(&a, "write", Some(id(1)), true))
                .is_none()
        );
        let end = batch
            .dispatch(receipt(&b, "write", Some(id(2)), false))
            .unwrap();
        assert_eq!((end.done, end.failed, end.skipped), (1, 1, 0));
        let mut changed = start();
        changed.submission.as_mut().unwrap().tags[0] = "乙".into();
        assert!(batch.dispatch(changed).is_none());
        let retry = batch.dispatch(start()).unwrap();
        assert_eq!((retry.count, retry.index), (1, 1));
        assert!(
            batch
                .dispatch(receipt(&b, "write", Some(id(2)), true))
                .is_none()
        );
        let end = batch
            .dispatch(receipt(&retry, "write", Some(id(2)), true))
            .unwrap();
        assert_eq!((end.done, end.failed), (2, 0));
    }

    #[test]
    fn input_and_sources_keep_the_preview_order_and_save_once() {
        let mut batch = sheet("merge");
        let plan = batch
            .dispatch(submit("batch.note", [id(2), id(1)]))
            .unwrap();
        assert_eq!(
            batch.merged_text(&plan.revision).as_deref(),
            Some("项2\0\n项1\0")
        );
        assert!(batch.merged_text("999").is_none());
        assert_eq!(
            plan.ordered
                .iter()
                .map(|&i| batch.frozen.rows[i].id)
                .collect::<Vec<_>>(),
            [id(2), id(1)]
        );
        assert!(
            batch
                .dispatch(submit("batch.cancel", [id(1), id(2)]))
                .is_none()
        );
        batch.dispatch(receipt(&plan, "save", None, true)).unwrap();
        assert!(
            batch
                .dispatch(submit("batch.note", [id(2), id(1)]))
                .is_none()
        );
        assert!(
            batch
                .dispatch(submit("batch.copy", [id(1), id(2)]))
                .is_none()
        );
    }

    #[test]
    fn failed_page_must_be_retried_and_a_late_page_cannot_reopen_a_cancelled_sheet() {
        let mut batch = Session::new(Frozen {
            id: id(9),
            mode: "delete".into(),
            rows: vec![],
            total: 61,
        })
        .unwrap();
        let cmd = |op| submit(op, [id(1), id(2)]);
        let first = batch.dispatch(cmd("batch.more")).unwrap();
        assert_eq!((first.start, first.end), (0, 60));
        batch.dispatch(receipt(&first, "page", None, true)).unwrap();
        let second = batch.dispatch(cmd("batch.more")).unwrap();
        assert_eq!((second.start, second.end), (60, 61));
        batch
            .dispatch(receipt(&second, "page", None, false))
            .unwrap();
        assert!(batch.dispatch(cmd("batch.delete")).is_none());
        let retry = batch.dispatch(cmd("batch.more")).unwrap();
        assert_eq!(retry.start, 60);
        batch.dispatch(cmd("batch.cancel")).unwrap();
        assert!(
            batch
                .dispatch(receipt(&retry, "page", None, true))
                .is_none()
        );
    }
}
