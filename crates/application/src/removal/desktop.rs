//! A GPUI confirmation is a one-shot capability issued only by the
//! matching review sheet. No row list or token is accepted from the host.
use super::*;
use crate::{input::ClipboardFrame, workspace::DesktopWorkspace};
use std::rc::Rc;
use uuid::Uuid;

pub struct Decision {
    ticket: Uuid,
    approved: bool,
}

impl Decision {
    pub(crate) fn new(ticket: Uuid, approved: bool) -> Self {
        Self { ticket, approved }
    }
}

/// Short-lived invalidation set. Check only mounted clipboard frames.
pub struct Removed(Rc<live::Frozen>);

impl Removed {
    pub fn includes_frame(&self, token: u64) -> bool {
        ClipboardFrame::get(token)
            .is_some_and(|item| !item.ephemeral && self.0.members.contains(&item.id))
    }
}

pub enum Applied {
    Project,
    Changed(Removed),
    Failed(Issue),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Issue {
    Empty,
    Busy,
    Unsaved,
    Pin,
    Changed,
    Failed,
}

impl Issue {
    pub fn message(&self, en: bool) -> &'static str {
        let label = |zh: &'static str, english: &'static str| if en { english } else { zh };
        match self {
            Issue::Empty => label(
                "此分类没有可删除的记录。",
                "There are no records in this category.",
            ),
            Issue::Busy => label("请先停止正在生成的回答。", "Stop the active reply first."),
            Issue::Pin => label(
                "未能保存关联贴窗，已取消删除。",
                "Could not preserve linked pins. Deletion cancelled.",
            ),
            Issue::Unsaved => label(
                "笔记尚未保存，草稿已保留。请先处理保存冲突。",
                "The note has unsaved changes. Resolve the conflict before deleting.",
            ),
            Issue::Changed => label(
                "待删除的记录已发生变化，请重新核对。",
                "The records changed. Review them again before deleting.",
            ),
            Issue::Failed => label(
                "删除失败，请检查资料库并重试。",
                "Could not delete the records. Check your library and try again.",
            ),
        }
    }
}

impl Removals {
    pub fn request(&self, category: Option<&str>) -> Applied {
        let scope = match category {
            None => 0,
            Some(name) => match crate::pages::catalog::KINDS.iter().position(|&v| v == name) {
                Some(i) if i > 0 => i as i32,
                _ => return Applied::Failed(Issue::Failed),
            },
        };
        self.submit(scope, Uuid::nil())
    }

    pub fn decide(&self, decision: Decision) -> Applied {
        if !decision.approved {
            self.cancel(decision.ticket.into_bytes());
            return Applied::Project;
        }
        self.submit(-1, decision.ticket)
    }

    pub fn close_review(&self) {
        if let Some(id) = self.pending_review() {
            self.cancel(id.into_bytes());
        }
    }

    fn submit(&self, scope: i32, ticket: Uuid) -> Applied {
        let Some(app) = DesktopWorkspace::application() else {
            return Applied::Project;
        };
        let mut issue = Issue::Failed;
        let mut retired = None;
        let observed = self
            .pending
            .borrow()
            .as_ref()
            .and_then(|p| p.frozen.clone());
        let outcome = self.drive(
            scope,
            ticket.into_bytes(),
            app.library.drafts(),
            &mut |step, _| {
                let mut reply = Reply::default();
                match step {
                    Step::Summary => {
                        if let Some(frozen) = self.active.borrow().as_ref() {
                            reply.flag = app
                                .paste
                                .borrow()
                                .upgrade()
                                .is_some_and(|queue| queue.affected(&frozen.members, false));
                        }
                    }
                    Step::Present | Step::PresentQueue => reply.token = Uuid::new_v4().into_bytes(),
                    Step::Blocked => issue = Issue::Unsaved,
                    Step::PreservePins => issue = Issue::Pin,
                    Step::Navigation => {
                        if let Some(frozen) = self.active.borrow().clone() {
                            if let Some(queue) = app.paste.borrow().upgrade() {
                                queue.affected(&frozen.members, true);
                            }
                            let keys = frozen
                                .members
                                .iter()
                                .copied()
                                .map(Uuid::from_bytes)
                                .collect::<Vec<_>>();
                            app.library.removed(&keys);
                            retired = Some(Removed(frozen));
                        }
                    }
                    _ => {}
                }
                reply
            },
        );
        match outcome {
            Receipt::Committed => retired.map_or(Applied::Project, Applied::Changed),
            Receipt::Empty => Applied::Failed(Issue::Empty),
            Receipt::Busy => Applied::Failed(Issue::Busy),
            Receipt::Failed if observed.is_some_and(|f| f.changed.get()) => {
                Applied::Failed(Issue::Changed)
            }
            Receipt::Failed => Applied::Failed(issue),
            Receipt::Prepared | Receipt::Stale => Applied::Project,
        }
    }
}
