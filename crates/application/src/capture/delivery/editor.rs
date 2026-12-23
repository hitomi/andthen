//! The editor freezes its revision and destination before rendering.
//! A superseded completion cannot close a newer editor or overwrite its receipt.
use super::*;
use crate::capture::{
    edit::{Edit, Plan},
    scene::Lease,
};
use andthen_core::graphics::output::Outcome;

pub(crate) struct Commit {
    owner: u64,
    source: crate::capture::scene::WeakLease,
    destination: Destination,
    publication: Option<Uuid>,
    pub(super) copy: Option<CopyIntent>,
    pub(super) edit: Edit,
    plan: Plan,
    pub(super) revision: i64,
    frontmost: Option<String>,
    pub(super) desktop_selection: Option<andthen_core::Rect>,
    region: Option<crate::capture::region::Region>,
    present: Presentation,
}

impl Commit {
    pub fn begin(
        scene: &Lease,
        destination: impl Into<Destination>,
        present: Presentation,
        issue: fn() -> CopyIntent,
    ) -> Option<Self> {
        let owner = DesktopWorkspace::generation()?;
        let mut edit = scene.read().edit().cloned()?;
        let destination = destination.into();
        if matches!(destination, Destination::DoubleClick) {
            scene.read().desktop_selection()?;
        }
        let revision = scene.read().revision() as i64;
        let action = edit.requested(&destination, revision)?;
        let publication = {
            let timeline = &edit.publication;
            let initial = timeline.initial.borrow();
            if initial
                .as_ref()
                .is_some_and(|first| first.generation != owner)
            {
                return None;
            }
            // Only a new screenshot owns a first publication. A changed draft
            // must reconcile an earlier write before it can edit that result.
            let fresh = timeline.first.is_none()
                && timeline.owner.is_none()
                && timeline.revision.borrow().is_none()
                && !matches!(action, Action::Process | Action::ExportOnly);
            match initial.as_ref() {
                Some(first) => (fresh && first.revision == revision).then_some(first.publication),
                None => fresh.then(Uuid::new_v4),
            }
        };
        let plan = edit.begin(action, revision)?;
        let copy = plan.action.copies().then(issue);
        let snapshot = scene.read();
        Some(Self {
            owner,
            source: scene.downgrade(),
            destination,
            publication,
            copy,
            edit,
            plan,
            revision,
            frontmost: snapshot.capture_origin(),
            desktop_selection: snapshot.desktop_selection(),
            region: snapshot.region(),
            present,
        })
    }

    pub(super) fn owns_submission(&self) -> bool {
        DesktopWorkspace::generation() == Some(self.owner) && self.edit.accepts(self.plan.ticket)
    }
    pub(super) fn active(&self) -> bool {
        self.owns_submission()
            && self.source.upgrade().is_some_and(|source| {
                let scene = source.read();
                scene.edit().is_some_and(|edit| self.edit.same_edit(edit))
                    && scene.revision() as i64 == self.revision
            })
    }
    pub(super) fn action(&self) -> Action {
        self.plan.action
    }
    pub fn reuses_frame(&self) -> bool {
        self.action().retry()
            || self
                .edit
                .publication
                .initial
                .borrow()
                .as_ref()
                .is_some_and(|first| self.publication == Some(first.publication))
    }

    #[cfg(test)]
    pub(crate) fn capture_identity(&self) -> (Uuid, Uuid) {
        (self.edit.publication.id, self.publication.unwrap())
    }

    pub(super) fn freeze_first(&self, photo: &Arc<Picture>, title: &str, source: Option<String>) {
        if let Some(publication) = self.publication {
            self.edit
                .publication
                .initial
                .borrow_mut()
                .get_or_insert_with(|| Initial {
                    revision: self.revision,
                    publication,
                    title: title.to_owned(),
                    source,
                    photo: photo.clone(),
                    generation: self.owner,
                });
        }
    }

    pub(super) fn remember(&self) {
        if let Some(region) = &self.region
            && DesktopWorkspace::generation() == Some(self.owner)
            && let Some(app) = DesktopWorkspace::application()
            && let Some(profile) = app.preferences.get()
            && let Err(error) = profile.remember_region(region.clone())
        {
            eprintln!("Unable to save the last capture area ({:?})", error.kind());
        }
    }
    pub(super) fn success(&self) {
        if !self.edit.accepts(self.plan.ticket) {
            return;
        }
        self.edit.settle(self.plan.ticket);
        let action = self.action();
        (self.present)(Operation::Release);
        if action == Action::ExportOnly {
            self.edit.dismiss_receipt();
            self.edit.notify(Notice::ExportOnly);
            (self.present)(Operation::Recover);
            self.edit.present(Some(self.revision));
            return;
        }
        if action.pins() || matches!(action, Action::Ai | Action::Process) {
            (self.present)(Operation::RetainFocus);
        }
        (self.present)(if action.pins() {
            Operation::PinClose
        } else {
            Operation::Close
        });
    }
    pub(super) fn fail(&self, notice: Notice, photo: Option<Arc<Picture>>) {
        if !self.edit.accepts(self.plan.ticket) {
            return;
        }
        let outcome = match notice {
            Notice::Unsaved(CopyOutcome::Confirmed | CopyOutcome::Unknown | CopyOutcome::Sent) => {
                Outcome::KeepClipboard
            }
            Notice::Clipboard => Outcome::CopyFailed,
            Notice::Unknown => Outcome::CopyUnknown,
            Notice::Pin => Outcome::PinFailed,
            Notice::Both => Outcome::BothFailed,
            Notice::UnknownWithPinFailure => Outcome::PinFailedCopyUnknown,
            Notice::Exported => Outcome::Exported,
            Notice::Storage(STALE) => Outcome::StaleOrigin,
            Notice::ResultWindow => Outcome::Dismissed,
            _ => Outcome::Failed,
        };
        self.edit
            .report_commit(outcome, self.revision, self.plan.ticket, photo);
        self.edit.notify(notice);
        (self.present)(Operation::Release);
        (self.present)(Operation::Recover);
        self.edit.present(Some(self.revision));
    }
}

impl Drop for Commit {
    fn drop(&mut self) {
        // Also covers a cancelled chooser, discarded AI prompt or closed queue.
        if self.edit.accepts(self.plan.ticket) {
            self.edit.settle(self.plan.ticket);
            (self.present)(Operation::Release);
            (self.present)(Operation::Recover);
        }
    }
}

impl Commit {
    pub(crate) fn submit(
        self,
        english: bool,
        title: String,
        ports: Services,
        render: impl Future<Output = Option<Picture>> + 'static,
    ) {
        let Some(library) = DesktopWorkspace::library() else {
            return self.fail(Notice::Storage(STALE), None);
        };
        let lease = library.begin_transfer();
        jobs::task(async move {
            let _lease = lease;
            self.rendered(english, title, render.await, ports).await;
            Ok(())
        });
    }

    pub(crate) async fn rendered(
        mut self,
        english: bool,
        mut title: String,
        payload: Option<Picture>,
        ports: Services,
    ) {
        if !self.active() {
            return;
        }
        let action = self.action();
        let timeline = &self.edit.publication;
        let first = timeline
            .initial
            .borrow()
            .clone()
            .filter(|first| Some(first.publication) == self.publication);
        let photo = if action.retry() {
            self.edit.retry_image()
        } else if let Some(first) = &first {
            title = first.title.clone();
            self.frontmost = first.source.clone();
            Some(first.photo.clone())
        } else {
            payload.map(Arc::new)
        };
        let Some(photo) = photo.filter(|photo| {
            !photo.png.is_empty()
                && photo.png.len() <= 64 * 1024 * 1024
                && photo
                    .markup
                    .as_ref()
                    .is_none_or(|marks| marks.len() <= 16 * 1024 * 1024)
        }) else {
            self.fail(Notice::Render, None);
            return;
        };
        if let Destination::Process(open) = self.destination {
            Transfer::open(self, photo, open).await;
            return;
        }
        let author = DesktopWorkspace::store()
            .ok_or(STALE)
            .and_then(|live| Author::resolve(timeline, action, live, self.frontmost.take()));
        let mut author = match author {
            Ok(value) => value,
            Err(code) => return self.fail(Notice::Storage(code), None),
        };
        author.publication = self.publication;
        if matches!(action, Action::Ai | Action::Export | Action::ExportOnly) {
            (self.present)(Operation::Suspend);
        }
        if !self.active() {
            return;
        }
        let template = match &self.destination {
            Destination::Template(selection) => Some(selection.clone()),
            _ => None,
        };
        let capture = Rc::new(Capture {
            commit: self,
            author,
            photo,
            title,
            ports,
        });
        if action == Action::Ai {
            Prompt::open(capture, template, english);
        } else {
            capture.deliver().await;
        }
    }
}

/// The receiving window owns this ticket until its controls have painted.
/// Dropping the ticket before that point restores the source editor.
pub struct Transfer(RefCell<Option<Commit>>);
impl Transfer {
    async fn open(commit: Commit, photo: Arc<Picture>, open: fn(Selection, Transfer)) {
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
        let selected = runtime
            .spawn_blocking(move || reader.picture_input(&photo, input, origin))
            .await;
        if let Ok(Ok(input)) = selected
            && input.valid()
            && transfer.current()
        {
            open(input, transfer);
        }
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
            commit.success();
        }
    }
}
impl Drop for Transfer {
    fn drop(&mut self) {
        if let Some(commit) = self.0.take()
            && commit.active()
        {
            commit.fail(Notice::ResultWindow, None);
        }
    }
}

#[cfg(test)]
mod tests;
