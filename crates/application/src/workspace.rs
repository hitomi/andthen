//! Main-thread owner of service ordering, shutdown, and global activations.
//! A native port may pump a nested event loop. Only short transitions borrow
//! lifecycle state; never retain a borrow (or a port) across a host call.
mod activation;
pub use activation::ActivationError;
mod application;
mod catalog_session;
pub mod tasks;
pub use application::Application;
pub use catalog_session::CatalogSession;
mod desktop;
pub mod events;
pub mod jobs;
pub use desktop::DesktopWorkspace;

use andthen_core::input::shortcuts::workspace::{
    Command, Context, Exit,
    lifecycle::{ExitEvent, Feedback, Lifecycle, Service, ServiceEvent},
    plan,
};
use std::cell::{Cell, RefCell};

#[derive(Default)]
pub struct Workspace {
    lifecycle: RefCell<Lifecycle>,
    servicing: Cell<bool>,
    stop_requested: Cell<bool>,
    approved_exit: Cell<bool>,
    checking_exit: Cell<bool>,
    restart_pending: Cell<bool>,
    dispatching: Cell<bool>,
}

struct Gate<'a>(&'a Cell<bool>);
impl<'a> Gate<'a> {
    fn enter(flag: &'a Cell<bool>) -> Option<Self> {
        if flag.replace(true) {
            None
        } else {
            Some(Self(flag))
        }
    }
}
impl Drop for Gate<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

#[repr(i32)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Probe {
    Busy = Exit::Rejected as i32 + 1,
    Composing,
    Drafts,
}

/// Clipboard failures are reported through the same desktop exit port,
/// independently of the note flush stage that requests the barrier.
#[repr(i32)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClipboardDrain {
    Pending = Probe::Drafts as i32 + 1,
    Interrupted,
}

#[repr(i32)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Prepare {
    Capturing = Command::Follow as i32 + 1,
    Recording,
    RetryScreen,
    CloseThumbnail,
    ReadOrigin,
    CloseInput,
    CloseTips,
}

pub trait ExitPort {
    fn probe(&self, probe: Probe) -> bool;
    fn perform(&self, action: Exit) -> bool;
}

pub trait ActivationPort {
    /// A desktop can install an all-Rust input endpoint without AX callbacks.
    fn input(
        &self,
        _action: &str,
        _binding: Option<crate::preferences::tools::Shortcut>,
    ) -> Option<bool> {
        None
    }
    fn prepare(&self, action: Prepare) -> bool;
    fn execute(&self, command: Command) -> bool;
}

impl Workspace {
    fn stopping(&self) -> bool {
        self.approved_exit.get() || self.stop_requested.get() || self.lifecycle.borrow().stopping()
    }

    pub fn services(&self, start: bool, invoke: impl Fn(Service, bool) -> bool) {
        if self.lifecycle.borrow().stopping() || (start && self.approved_exit.get()) {
            return;
        }
        let Some(_gate) = Gate::enter(&self.servicing) else {
            // Finish the current binding before releasing it. Draining in a
            // nested callback could leave registrations installed afterwards.
            if !start {
                self.stop_requested.set(true);
            }
            return;
        };
        let mut event = if start {
            ServiceEvent::Start
        } else {
            ServiceEvent::Stop
        };
        let mut denied = false;
        loop {
            if self.stop_requested.replace(false) {
                event = ServiceEvent::Stop;
            }
            let action = self.lifecycle.borrow_mut().advance(event, denied);
            if action == Service::Done {
                return;
            }
            let reply = invoke(action, denied);
            if action == Service::CheckHistory {
                denied = reply;
            }
            event = ServiceEvent::Advance;
        }
    }

    fn exit(&self, event: ExitEvent, feedback: Feedback) -> Exit {
        self.lifecycle.borrow_mut().termination(event, feedback)
    }

    pub fn restart(&self, request: impl FnOnce()) {
        let Some(_gate) = Gate::enter(&self.restart_pending) else {
            return;
        };
        if self.stopping()
            || self.checking_exit.get()
            || self.exit(ExitEvent::RequestRestart, Feedback::default()) != Exit::Queued
        {
            return;
        }
        request();
        self.exit(ExitEvent::ReleaseRestart, Feedback::default());
    }

    pub fn can_terminate(&self, host: &impl ExitPort) -> bool {
        let Some(_gate) = Gate::enter(&self.checking_exit) else {
            return false;
        };
        if self.stopping() {
            return false;
        }
        let busy = host.probe(Probe::Busy);
        let mut feedback = Feedback {
            busy,
            composing: !busy && host.probe(Probe::Composing),
            succeeded: true,
            has_drafts: false,
        };
        let mut action = self.exit(ExitEvent::Begin, feedback);
        if action == Exit::Rejected {
            return false;
        }
        let approved = loop {
            if self.stopping() {
                break false;
            }
            match action {
                Exit::Busy | Exit::Recover => {
                    host.perform(action);
                    break false;
                }
                Exit::Confirm
                | Exit::FlushNotes
                | Exit::FlushHistory
                | Exit::FlushPins
                | Exit::Restart => {
                    feedback.succeeded = host.perform(action);
                    if action == Exit::Confirm {
                        feedback.busy = host.probe(Probe::Busy);
                    }
                    if action == Exit::FlushNotes {
                        feedback.has_drafts = host.probe(Probe::Drafts);
                    }
                }
                Exit::Approve => {
                    break !host.probe(Probe::Busy)
                        && !host.probe(Probe::Composing)
                        && !host.probe(Probe::Drafts);
                }
                _ => break false,
            }
            action = self.exit(ExitEvent::Complete, feedback);
        };
        self.exit(ExitEvent::Finish, Feedback::default());
        approved
    }

    pub fn activate(
        &self,
        host: &impl ActivationPort,
        key: &str,
        bound: bool,
        editor: Option<&crate::editor::Session>,
    ) {
        let Some(_gate) = Gate::enter(&self.dispatching) else {
            return;
        };
        if self.stopping() || self.checking_exit.get() {
            return;
        }
        let mut context = Context {
            bound,
            ..Context::default()
        };
        let enabled = |script, id| editor.is_some_and(|e| e.enabled(script, id));
        let initial = plan(key, context, enabled);
        let command = match initial.command {
            Command::CheckScreen | Command::CheckControl => {
                let allowed = host.execute(initial.command);
                if self.stopping() {
                    return;
                }
                let access = if allowed { 1 } else { 2 };
                if initial.command == Command::CheckScreen {
                    context.screen = access;
                    if allowed {
                        context.capture = host.prepare(Prepare::Capturing);
                        context.recording = host.prepare(Prepare::Recording);
                    }
                } else {
                    context.control = access;
                }
                plan(key, context, enabled)
            }
            _ => initial,
        };
        for (needed, step) in [
            (command.retry_screen, Prepare::RetryScreen),
            (command.close_thumbnail, Prepare::CloseThumbnail),
            (
                matches!(command.command, Command::Capture | Command::Previous),
                Prepare::ReadOrigin,
            ),
            (command.close_input, Prepare::CloseInput),
            (command.close_tips, Prepare::CloseTips),
        ] {
            if self.stopping() {
                return;
            }
            if needed {
                host.prepare(step);
            }
        }
        if !self.stopping() && command.command != Command::Ignore {
            host.execute(command.command);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_stop_interrupts_start_and_releases_every_binding_once() {
        let workspace = Workspace::default();
        let steps = RefCell::new(vec![]);
        workspace.services(true, |step, _| {
            steps.borrow_mut().push(step);
            if step == Service::BindKeys {
                workspace.services(false, |_, _| panic!("must finish binding before teardown"));
            }
            true
        });
        workspace.services(false, |_, _| panic!("double shutdown"));
        workspace.services(true, |_, _| panic!("restart during shutdown"));
        let steps = steps.borrow();
        assert!(!steps.contains(&Service::StartInput));
        assert_eq!(
            steps.iter().filter(|s| **s == Service::ReleaseKeys).count(),
            1
        );
        assert_eq!(steps.last(), Some(&Service::Unsubscribe));
    }

    #[test]
    fn access_check_drives_history_pause_and_notification() {
        for denied in [false, true] {
            let workspace = Workspace::default();
            let mut steps = vec![];
            let log = RefCell::new(&mut steps);
            workspace.services(true, |step, blocked| {
                log.borrow_mut().push(step);
                if step == Service::ReportStartup {
                    assert_eq!(blocked, denied);
                }
                denied
            });
            assert_eq!(steps.contains(&Service::PauseHistory), denied);
            assert_eq!(steps.last(), Some(&Service::ReportStartup));
        }
    }

    struct Editor<'a> {
        workspace: &'a Workspace,
        calls: RefCell<Vec<Exit>>,
        drafts: Cell<bool>,
    }
    impl ExitPort for Editor<'_> {
        fn probe(&self, p: Probe) -> bool {
            p == Probe::Drafts && self.drafts.get()
        }
        fn perform(&self, action: Exit) -> bool {
            self.calls.borrow_mut().push(action);
            if action == Exit::Confirm {
                assert!(!self.workspace.can_terminate(self));
                self.workspace.restart(|| panic!("nested restart"));
            }
            action != Exit::Restart
        }
    }

    #[test]
    fn cancelled_restart_never_falls_through_to_approval_or_later_ordinary_quit() {
        let workspace = Workspace::default();
        let host = Editor {
            workspace: &workspace,
            calls: RefCell::default(),
            drafts: Cell::new(false),
        };
        workspace.restart(|| assert!(!workspace.can_terminate(&host)));
        assert_eq!(host.calls.borrow().last(), Some(&Exit::Restart));
        host.drafts.set(true);
        assert!(!workspace.can_terminate(&host));
        assert_eq!(host.calls.borrow().last(), Some(&Exit::Recover));
        host.drafts.set(false);
        assert!(workspace.can_terminate(&host));
        assert_eq!(
            host.calls
                .borrow()
                .iter()
                .filter(|e| **e == Exit::Restart)
                .count(),
            1
        );
    }

    struct Shortcut<'a> {
        workspace: &'a Workspace,
        calls: RefCell<Vec<i32>>,
        allow: bool,
    }
    impl ActivationPort for Shortcut<'_> {
        fn prepare(&self, action: Prepare) -> bool {
            self.calls.borrow_mut().push(action as i32);
            false
        }
        fn execute(&self, command: Command) -> bool {
            self.calls.borrow_mut().push(command as i32);
            if command == Command::CheckScreen {
                self.workspace.activate(self, "专用复制", false, None);
            }
            self.allow
        }
    }

    #[test]
    fn permission_dialog_reentry_does_not_duplicate_or_dismiss_an_unapproved_capture() {
        let workspace = Workspace::default();
        let mut host = Shortcut {
            workspace: &workspace,
            calls: RefCell::default(),
            allow: false,
        };
        workspace.activate(&host, "截图", false, None);
        assert_eq!(
            host.calls.take(),
            [Command::CheckScreen as i32, Command::ScreenGuide as i32]
        );
        host.allow = true;
        workspace.activate(&host, "截图", false, None);
        assert_eq!(
            host.calls.take(),
            [
                Command::CheckScreen as i32,
                Prepare::Capturing as i32,
                Prepare::Recording as i32,
                Prepare::RetryScreen as i32,
                Prepare::ReadOrigin as i32,
                Prepare::CloseInput as i32,
                Prepare::CloseTips as i32,
                Command::Capture as i32
            ]
        );
    }
}

/// The shortcut clock starts with the OS event, before any UI dispatch.
pub const CAPTURE_BUDGET: std::time::Duration = std::time::Duration::from_millis(320);

pub fn timely(elapsed: std::time::Duration) -> bool {
    elapsed <= CAPTURE_BUDGET
}

#[test]
fn shortcut_deadline_includes_queue_time() {
    use std::time::Duration;
    assert!(timely(Duration::from_millis(320)));
    assert!(!timely(Duration::from_micros(320_001)));
}
