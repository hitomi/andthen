//! Two independent asynchronous boundaries: the editor freezes pixels, then
//! hands one immutable document to its output. Only tickets cross an await.
//! Ports may reenter the job. A stale reply can never advance a later phase.
pub mod delivery;
pub mod edit;
pub(crate) mod first;
pub mod recognition;
pub mod region;
pub mod scene;
use andthen_core::graphics::output::{Action, Output};
use std::cell::Cell;

#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Copy,
    Choose,
    CheckSource,
    Png,
    Verify,
    Save,
    Pin,
    Ai,
    Notice,
    Success,
    Error,
    CopyError,
    WindowError,
    WindowCopiedError,
    ExportedError,
    SendError,
    Sent,
    Cancelled,
    Prepare,
    Suspend,
    Deliver,
    Remember,
    Release,
    RetainFocus,
    Close,
    PinClose,
    Recover,
    Report,
    PinError,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Idle,
    Waiting(Operation, u64),
    ChoosingAI,
    Complete(bool),
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Run,
    Ready,
    Failed,
    Submit,
    Abandon,
}
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Response {
    Reject,
    Ok,
    Pending,
}

pub trait Host {
    fn call(&self, op: Operation, ticket: u64) -> Response;
}

pub struct Shot {
    region: Option<(std::rc::Weak<crate::preferences::Profile>, region::Region)>,
    editor: bool,
    output: Output,
    stage: Cell<Stage>,
    generation: Cell<u64>,
    copied: Cell<bool>,
}

impl Shot {
    pub fn new(action: Action, editor: bool) -> Self {
        Self {
            editor,
            output: action.output(),
            region: None,
            stage: Cell::new(Stage::Idle),
            generation: Cell::new(0),
            copied: Cell::new(false),
        }
    }
    fn with_scene(action: Action, editor: bool, scene: Option<&scene::Scene>) -> Self {
        let mut job = Shot::new(action, editor);
        if let Some(area) = scene.and_then(scene::Scene::region)
            && let Some(app) = crate::workspace::DesktopWorkspace::application()
            && let Some(profile) = app.preferences.get()
        {
            job.region = Some((std::rc::Rc::downgrade(profile), area));
        }
        job
    }
    fn issue(&self, host: &impl Host, op: Operation) {
        let ticket = self.generation.get().wrapping_add(1).max(1);
        self.generation.set(ticket);
        self.stage.set(Stage::Waiting(op, ticket));
        match host.call(op, ticket) {
            Response::Pending => {}
            Response::Ok => self.drive(host, Event::Ready, ticket, false, false),
            Response::Reject => self.drive(host, Event::Failed, ticket, false, false),
        }
    }
    fn end(&self, host: &impl Host, op: Operation) {
        self.stage.set(Stage::Complete(op == Operation::Success));
        host.call(op, 0);
    }
    pub fn drive(
        &self,
        host: &impl Host,
        event: Event,
        ticket: u64,
        copy_failed: bool,
        cancelled: bool,
    ) {
        use Operation::*;
        let plan = self.output;
        let stage = self.stage.get();
        let success = event == Event::Ready;
        let op = match event {
            Event::Run if stage == Stage::Idle => {
                return if self.editor {
                    self.issue(host, Prepare)
                } else if plan.choose_ai {
                    self.stage.set(Stage::ChoosingAI);
                    if host.call(Ai, 0) == Response::Reject && self.stage.get() == Stage::ChoosingAI
                    {
                        self.end(host, Error);
                    }
                } else if plan.early_copy {
                    self.issue(host, Copy)
                } else if plan.write_png {
                    self.issue(host, Choose)
                } else if plan.verify_receipt {
                    self.issue(host, Verify)
                } else {
                    self.issue(host, Save)
                };
            }
            Event::Submit if plan.choose_ai && !self.editor => {
                match stage {
                    Stage::ChoosingAI => self.issue(host, Save),
                    Stage::Complete(true) => {
                        host.call(Sent, 0);
                    }
                    Stage::Complete(false) => {
                        host.call(Cancelled, 0);
                    }
                    _ => {} // Simultaneous send requests share one catalog write.
                }
                return;
            }
            Event::Abandon
                if plan.choose_ai && !self.editor && !matches!(stage, Stage::Complete(_)) =>
            {
                return self.end(host, Cancelled);
            }
            Event::Ready | Event::Failed => match stage {
                Stage::Waiting(op, id) if id == ticket => op,
                _ => return,
            },
            _ => return,
        };
        if self.editor {
            // The controller serializes active work. Retire this ticket before
            // any native effects (including closing or reopening panels).
            self.stage.set(Stage::Complete(success));
            if op == Prepare && success {
                if plan.suspend {
                    host.call(Suspend, 0);
                }
                self.issue(host, Deliver);
                return;
            }
            // A rescue export writes only the flattened pixels. Keep the editor
            // open and the original record untouched, even after a successful write.
            if success && plan.write_png && !plan.persist {
                host.call(Release, 0);
                host.call(Recover, 0);
                host.call(Notice, 0);
                return;
            }
            if success || (op == Deliver && copy_failed) {
                if let Some((profile, region)) = &self.region {
                    if let Some(profile) = profile.upgrade() {
                        // A failed preference write must not undo a delivered image.
                        if let Err(error) = profile.remember_region(region.clone()) {
                            eprintln!("Unable to save the last capture area ({:?})", error.kind());
                        }
                    }
                } else {
                    #[cfg(test)]
                    host.call(Remember, 0);
                }
            }
            host.call(Release, 0);
            if success {
                if plan.retain_focus {
                    host.call(RetainFocus, 0);
                }
                host.call(if plan.pin { PinClose } else { Close }, 0);
            } else {
                host.call(Recover, 0);
                if !cancelled {
                    host.call(Report, 0);
                }
            }
            return;
        }
        match op {
            Copy if plan.early_copy => {
                self.copied.set(success);
                self.issue(host, Save);
            }
            Copy => self.end(host, if success { Success } else { CopyError }),
            Pin if !success => self.end(host, PinError),
            Save if plan.choose_ai && !success => {
                self.stage.set(Stage::ChoosingAI);
                host.call(SendError, 0);
            }
            Save if !success => {
                let reason = if plan.early_copy {
                    if self.copied.get() {
                        WindowCopiedError
                    } else {
                        WindowError
                    }
                } else if plan.write_png {
                    ExportedError
                } else {
                    Error
                };
                self.end(host, reason);
            }
            _ if !success => self.end(host, Error),
            Choose if !plan.persist => self.issue(host, Png),
            Choose => self.issue(host, CheckSource),
            CheckSource => self.issue(host, Png),
            Png if !plan.persist => self.end(host, Success),
            Png => self.issue(host, Save),
            Verify if plan.pin => self.issue(host, Pin),
            Verify => self.issue(host, Copy),
            Save if plan.early_copy => self.end(
                host,
                if self.copied.get() {
                    Success
                } else {
                    CopyError
                },
            ),
            Save if plan.choose_ai => self.end(host, Success),
            Save if plan.copy_after => self.issue(host, Copy),
            Save if plan.pin => self.issue(host, Pin),
            Save => self.issue(host, Notice),
            Pin | Notice => self.end(host, Success),
            _ => self.end(host, Error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Operation::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        steps: RefCell<Vec<(Operation, u64)>>,
        fail: Option<Operation>,
    }
    impl Host for Fake {
        fn call(&self, op: Operation, ticket: u64) -> Response {
            self.steps.borrow_mut().push((op, ticket));
            if Some(op) == self.fail {
                Response::Reject
            } else if matches!(op, Prepare | Deliver | Png | Save) {
                Response::Pending
            } else {
                Response::Ok
            }
        }
    }
    impl Fake {
        fn actions(&self) -> Vec<Operation> {
            self.steps.borrow().iter().map(|v| v.0).collect()
        }
        fn ticket(&self) -> u64 {
            self.steps.borrow().last().unwrap().1
        }
        fn event(&self, job: &Shot, event: Event, ticket: u64) {
            job.drive(self, event, ticket, false, false);
        }
    }

    #[test]
    fn export_checks_revision_before_png_and_reports_partial_success() {
        let job = Shot::new(Action::Export, false);
        let host = Fake::default();
        host.event(&job, Event::Run, 0);
        assert_eq!(host.actions(), [Choose, CheckSource, Png]);
        let png = host.ticket();
        host.event(&job, Event::Ready, png);
        let saved = host.ticket();
        host.event(&job, Event::Ready, png);
        host.event(&job, Event::Failed, saved);
        host.event(&job, Event::Ready, saved);
        assert_eq!(
            host.actions(),
            [Choose, CheckSource, Png, Save, ExportedError]
        );
    }
    #[test]
    fn window_copies_first_retry_verifies_without_saving_twice() {
        let window = Shot::new(Action::WindowCopy, false);
        let host = Fake::default();
        host.event(&window, Event::Run, 0);
        host.event(&window, Event::Failed, host.ticket());
        assert_eq!(host.actions(), [Copy, Save, WindowCopiedError]);
        let retry = Shot::new(Action::RetryCopy, false);
        let failed = Fake {
            fail: Some(Copy),
            ..Fake::default()
        };
        failed.event(&retry, Event::Run, 0);
        assert_eq!(failed.actions(), [Verify, Copy, CopyError]);
    }
    #[test]
    fn failed_ai_presentation_releases_the_waiting_editor() {
        let job = Shot::new(Action::Ai, false);
        let host = Fake {
            fail: Some(Ai),
            ..Fake::default()
        };
        host.event(&job, Event::Run, 0);
        host.event(&job, Event::Abandon, 0);
        assert_eq!(host.actions(), [Ai, Error]);
    }

    #[test]
    fn concurrent_ai_requests_share_one_write_and_can_retry_when_storage_recovers() {
        let job = Shot::new(Action::Ai, false);
        let host = Fake::default();
        host.event(&job, Event::Run, 0);
        host.event(&job, Event::Submit, 0);
        let failed = host.ticket();
        host.event(&job, Event::Submit, 0);
        host.event(&job, Event::Failed, failed);
        host.event(&job, Event::Submit, 0);
        host.event(&job, Event::Ready, failed);
        host.event(&job, Event::Ready, host.ticket());
        host.event(&job, Event::Submit, 0);
        host.event(&job, Event::Abandon, 0);
        assert_eq!(host.actions(), [Ai, Save, SendError, Save, Success, Sent]);
    }

    #[test]
    fn abandoned_ai_never_delivers_an_inflight_save() {
        let job = Shot::new(Action::Ai, false);
        let host = Fake::default();
        host.event(&job, Event::Run, 0);
        host.event(&job, Event::Submit, 0);
        let pending = host.ticket();
        host.event(&job, Event::Abandon, 0);
        host.event(&job, Event::Ready, pending);
        host.event(&job, Event::Submit, 0);
        assert_eq!(host.actions(), [Ai, Save, Cancelled, Cancelled]);
    }

    #[test]
    fn editor_remembers_saved_region_before_failure_recovery() {
        let editor = Shot::new(Action::Copy, true);
        let host = Fake::default();
        host.event(&editor, Event::Run, 0);
        let freeze = host.ticket();
        host.event(&editor, Event::Ready, freeze);
        host.event(&editor, Event::Ready, freeze);
        editor.drive(&host, Event::Failed, host.ticket(), true, false);
        assert_eq!(
            host.actions(),
            [Prepare, Deliver, Remember, Release, Recover, Report]
        );
    }

    #[test]
    fn pin_and_cancel_route_focus_and_recovery_independently() {
        let pin = Shot::new(Action::Pin, true);
        let host = Fake::default();
        host.event(&pin, Event::Run, 0);
        host.event(&pin, Event::Ready, host.ticket());
        host.event(&pin, Event::Ready, host.ticket());
        assert_eq!(
            host.actions(),
            [Prepare, Deliver, Remember, Release, RetainFocus, PinClose]
        );
        let cancelled = Shot::new(Action::Export, true);
        let host = Fake::default();
        host.event(&cancelled, Event::Run, 0);
        host.event(&cancelled, Event::Ready, host.ticket());
        cancelled.drive(&host, Event::Failed, host.ticket(), false, true);
        assert_eq!(
            host.actions(),
            [Prepare, Suspend, Deliver, Release, Recover]
        );
    }
}
