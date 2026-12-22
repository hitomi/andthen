//! The same submission owns the requested document revision, the rendered
//! pixels and the final receipt. A native render is a one-shot capability:
//! consuming it either launches delivery or unwinds the editor. No second
//! action selection or destination callback runs after the await.
use super::*;
use crate::capture::{
    edit::{Edit, Plan},
    scene::Lease,
};
use andthen_core::graphics::output::Outcome;

pub struct Commit {
    owner: u64,
    pub(super) template: Option<crate::editor::menu::Selection>,
    publication: Option<Uuid>,
    pub(super) copy: Option<CopyIntent>,
    pub(super) edit: Edit,
    plan: Plan,
    revision: i64,
    shot: Shot,
    pending: Cell<u64>,
    raster: Option<PreparedPin>,
    frontmost: Option<String>,
    desktop_selection: Option<andthen_core::Rect>,
    pub(super) english: bool,
    present: Presentation,
}

impl Host for Commit {
    fn call(&self, op: Operation, ticket: u64) -> Response {
        use Operation::*;
        match op {
            Prepare | Deliver => {
                self.pending.set(ticket);
                return Response::Pending;
            }
            Remember => return Response::Ok,
            _ => (),
        }
        if matches!(op, Notice | Report) {
            if op == Notice {
                self.edit.notify(super::Notice::ExportOnly);
            }
            self.edit.present(Some(self.revision));
            return Response::Ok;
        }
        (self.present)(op);
        Response::Ok
    }
}
impl Commit {
    fn prepare(
        edit: &Edit,
        scene: &Lease,
        revision: i64,
        destination: Destination,
        present: Presentation,
        issue: fn() -> CopyIntent,
    ) -> Option<Self> {
        let owner = DesktopWorkspace::generation()?;
        let (action, template) = match destination {
            Destination::Command(command) => (edit.requested(command)?, None),
            Destination::Template(selection) => (Action::Ai, Some(selection)),
        };
        let mut edit = edit.clone();
        let plan = edit.begin(action, revision, revision)?;
        // The native suspend callback may re-enter this same scene.
        let (shot, frontmost, desktop_selection) = {
            let snapshot = scene.read();
            (
                Shot::with_scene(action, true, Some(&snapshot)),
                snapshot.capture_origin(),
                snapshot.desktop_selection(),
            )
        };
        let commit = Self {
            owner,
            template,
            // All attempts to submit this frozen capture share one receipt.
            // Library edits and live window frames have their own lineage.
            publication: (action == Action::Ai
                && edit.publication.first.is_none()
                && edit.publication.owner.is_none()
                && edit.publication.input.borrow().is_none()
                && edit.publication.revision.borrow().is_none())
            .then(Uuid::new_v4),
            copy: matches!(
                Action::decode(plan.action),
                Some(Action::Copy | Action::RetryCopy)
            )
            .then(issue),
            edit,
            plan,
            revision,
            shot,
            pending: Cell::new(0),
            raster: None,
            frontmost,
            desktop_selection,
            english: false,
            present,
        };
        commit.shot.drive(&commit, Event::Run, 0, false, false);
        Some(commit)
    }

    fn next(&self, success: bool, copied: bool, cancelled: bool) {
        self.shot.drive(
            self,
            if success { Event::Ready } else { Event::Failed },
            self.pending.take(),
            copied,
            cancelled,
        )
    }

    pub(super) fn finish(mut self, op: Operation, status: i32) {
        use Operation::*;
        // A newer submit owns the visible editor and its focus. Never clear
        // that lease or replace its receipt on a late callback.
        if !self.edit.accepts(self.plan.ticket) {
            return;
        }
        if matches!(op, Success | Cancelled) {
            self.edit.settle(self.plan.ticket);
            if op == Success && self.plan.action == Action::ExportOnly as u8 {
                self.edit.dismiss_receipt();
            }
        } else {
            let (outcome, notice) = match op {
                CopyError if status == super::WRITE_UNKNOWN => {
                    (Outcome::Failed, super::Notice::Unknown)
                }
                CopyError => (Outcome::CopyFailed, super::Notice::Clipboard),
                PinError => (Outcome::PinFailed, super::Notice::Pin),
                ExportedError => (Outcome::Exported, super::Notice::Exported),
                _ if status == STALE => (Outcome::StaleOrigin, super::Notice::Storage(status)),
                _ if status == INVALID && self.raster.is_none() => {
                    (Outcome::Failed, super::Notice::Render)
                }
                _ => (Outcome::Failed, super::Notice::Storage(status)),
            };
            self.edit.notify(notice);
            self.edit.report_commit(
                outcome,
                self.revision,
                self.plan.ticket,
                std::mem::take(&mut self.raster),
            );
        }
        self.next(
            op == Success,
            matches!(op, CopyError | PinError),
            op == Cancelled,
        );
    }
}

impl Commit {
    pub fn begin(
        scene: &Lease,
        destination: impl Into<Destination>,
        revision: i64,
        present: Box<dyn Fn(Operation)>,
        issue: fn() -> CopyIntent,
    ) -> Option<Self> {
        let edit = scene.read().edit().cloned()?;
        Self::prepare(&edit, scene, revision, destination.into(), present, issue)
    }

    pub fn reuses_frame(&self) -> bool {
        matches!(
            Action::decode(self.plan.action),
            Some(Action::RetryCopy | Action::RetryPin)
        )
    }
    #[cfg(test)]
    pub(crate) fn capture_identity(&self) -> (Uuid, Uuid) {
        (self.edit.publication.id, self.publication.unwrap())
    }
}

/// Consume a prepared revision once. A retry never asks a native canvas
/// to regenerate the frame from a mutable document.
pub fn rendered(
    mut commit: Commit,
    revision: i64,
    english: bool,
    title: String,
    payload: Option<&Rendered<'_>>,
    ports: Services,
) {
    if !commit.edit.accepts(commit.plan.ticket) {
        return;
    }
    if DesktopWorkspace::generation() != Some(commit.owner) || revision != commit.revision {
        commit.finish(Operation::Cancelled, INVALID);
        return;
    }
    let Some(action) = Action::decode(commit.plan.action) else {
        commit.finish(Operation::Error, INVALID);
        return;
    };
    let Some(live) = DesktopWorkspace::store() else {
        commit.finish(Operation::Error, STALE);
        return;
    };
    let mut author = match Author::resolve(
        &commit.edit.publication,
        action,
        live,
        commit.frontmost.take(),
    ) {
        Ok(value) => value,
        Err(code) => {
            commit.finish(Operation::Error, code);
            return;
        }
    };
    author.publication = commit.publication;
    let photo = if commit.reuses_frame() {
        commit.edit.retry_image()
    } else {
        payload
            .and_then(|value| PreparedPin::from_capture(value, author.id, commit.desktop_selection))
    };
    let Some(photo) = photo else {
        commit.finish(Operation::Error, INVALID);
        return;
    };
    commit.raster = Some(photo.clone());
    commit.english = english;
    commit.next(true, false, false);
    launch(
        action,
        author,
        Frame {
            photo,
            title,
            ports,
        },
        commit,
    );
}

#[cfg(test)]
mod tests;
