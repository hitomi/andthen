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
    source: crate::capture::scene::WeakLease,
    source_revision: u64,
    pub(super) process: Option<fn(Selection, Transfer)>,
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
        let mut process = None;
        let (action, template) = match destination {
            Destination::Process(open) => {
                process = Some(open);
                (Action::Save, None)
            }
            Destination::DoubleClick => {
                scene.read().desktop_selection()?;
                let mode = DesktopWorkspace::application()?
                    .preferences
                    .get()
                    .map(|profile| profile.with_capture(|capture| capture.double_click))
                    .unwrap_or_default();
                (edit.double_click(mode, revision)?, None)
            }
            Destination::Command(command) => (edit.requested(command)?, None),
            Destination::Template(selection) => (Action::Ai, Some(selection)),
        };
        if edit
            .publication
            .initial
            .borrow()
            .as_ref()
            .is_some_and(|initial| initial.generation != owner)
        {
            return None;
        }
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
        let mut shot = shot;
        if process.is_some() {
            shot.output.retain_focus = true;
            shot.region = None;
        }
        let commit = Self {
            owner,
            source: scene.downgrade(),
            source_revision: scene.read().revision(),
            process,
            template,
            // All attempts to submit this frozen capture share one receipt.
            // Library edits and live window frames have their own lineage.
            publication: (process.is_none()
                && matches!(
                    action,
                    Action::Ai | Action::Pin | Action::Copy | Action::PinAndCopy | Action::Save
                )
                && edit.publication.first.is_none()
                && edit.publication.owner.is_none()
                && edit.publication.input.borrow().is_none()
                && edit.publication.revision.borrow().is_none()
                && edit
                    .publication
                    .initial
                    .borrow()
                    .as_ref()
                    .is_none_or(|initial| initial.revision == revision))
            .then(|| {
                edit.publication
                    .initial
                    .borrow()
                    .as_ref()
                    .map_or_else(Uuid::new_v4, |initial| initial.publication)
            }),
            copy: Action::decode(plan.action)?.output().copy_after.then(issue),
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

    pub(super) fn active(&self) -> bool {
        DesktopWorkspace::generation() == Some(self.owner)
            && self.edit.accepts(self.plan.ticket)
            && self.source.upgrade().is_some_and(|source| {
                let scene = source.read();
                scene.edit().is_some_and(|edit| self.edit.same_edit(edit))
                    && scene.revision() == self.source_revision
            })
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
        } else if status == PRESENT_ERROR {
            self.edit.settle(self.plan.ticket);
            self.edit.notify(super::Notice::ResultWindow);
        } else {
            let (outcome, notice) = match op {
                CopyError if status == super::WRITE_UNKNOWN => {
                    (Outcome::CopyUnknown, super::Notice::Unknown)
                }
                BothError if status == super::WRITE_UNKNOWN => (
                    Outcome::PinFailedCopyUnknown,
                    super::Notice::UnknownWithPinFailure,
                ),
                BothError => (Outcome::BothFailed, super::Notice::Both),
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
            matches!(op, CopyError | PinError | BothError),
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
        Action::decode(self.plan.action).is_some_and(|a| a.output().verify_receipt)
            || self
                .edit
                .publication
                .initial
                .borrow()
                .as_ref()
                .is_some_and(|initial| self.publication == Some(initial.publication))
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
    let photo = if action.output().verify_receipt {
        commit.edit.retry_image()
    } else if commit.reuses_frame() {
        commit
            .edit
            .publication
            .initial
            .borrow()
            .as_ref()
            .map(|initial| initial.photo.clone())
    } else {
        payload
            .and_then(|value| PreparedPin::from_capture(value, author.id, commit.desktop_selection))
    };
    let Some(photo) = photo else {
        commit.finish(Operation::Error, INVALID);
        return;
    };
    if let Some(publication) = commit.publication
        && action != Action::Ai
    {
        let mut first = commit.edit.publication.initial.borrow_mut();
        let frame = first.get_or_insert_with(|| Initial {
            revision,
            publication,
            title: title.clone(),
            source: author.source.clone(),
            photo: photo.clone(),
            generation: commit.owner,
        });
        author.source = frame.source.clone();
    }
    commit.raster = Some(photo.clone());
    commit.english = english;
    commit.next(true, false, false);
    if let Some(open) = commit.process {
        Transfer::open(commit, photo, open);
        return;
    }
    let title = commit
        .edit
        .publication
        .initial
        .borrow()
        .as_ref()
        .filter(|initial| commit.publication == Some(initial.publication))
        .map_or(title, |initial| initial.title.clone());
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

/// The receiving window owns this ticket until its controls have painted.
/// Dropping the ticket before that point restores the source editor.
pub struct Transfer(RefCell<Option<Commit>>);
impl Transfer {
    fn open(commit: Commit, photo: PreparedPin, open: fn(Selection, Transfer)) {
        let timeline = &commit.edit.publication;
        let input = timeline.input.borrow().clone();
        let origin = timeline.origin;
        let transfer = Self(RefCell::new(Some(commit)));
        let Some(app) = DesktopWorkspace::application() else {
            return;
        };
        let (Ok(reader), Some(runtime)) = (app.tasks.reader(), crate::workspace::jobs::runtime())
        else {
            return;
        };
        crate::workspace::jobs::task(async move {
            let selected = runtime
                .spawn_blocking(move || {
                    let pixels = photo.composite().clone();
                    let markup = photo.markup().cloned();
                    if let Some(source) = input {
                        let original = reader.rendered(&source)?;
                        if original.pixels == pixels && original.markup == markup {
                            return Ok(source);
                        }
                    }
                    reader.temporary_image(pixels, markup, origin)
                })
                .await;
            if let Ok(Ok(input)) = selected
                && input.valid()
                && transfer.current()
            {
                open(input, transfer);
            }
            Ok(())
        });
    }
    pub fn current(&self) -> bool {
        self.0.borrow().as_ref().is_some_and(|commit| {
            commit.active()
                && commit
                    .edit
                    .publication
                    .input
                    .borrow()
                    .as_ref()
                    .is_none_or(Selection::valid)
        })
    }
    pub fn accept(&self) {
        if self.current()
            && let Some(commit) = self.0.take()
        {
            commit.finish(Operation::Success, 0);
        }
    }
}
impl Drop for Transfer {
    fn drop(&mut self) {
        if let Some(commit) = self.0.take() {
            let operation = if commit.active() {
                Operation::Error
            } else {
                Operation::Cancelled
            };
            commit.finish(operation, PRESENT_ERROR);
        }
    }
}

#[cfg(test)]
mod tests;
