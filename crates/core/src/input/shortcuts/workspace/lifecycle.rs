//! One process launch, one workspace instance and one active recognition
//! presenter. Adapters run effects after each transition; they never hold a
//! Rust borrow while AppKit opens a modal loop or invokes another callback.
use super::{Command, Context, Exit, ExitContext, next_exit, plan};

#[repr(C)]
#[derive(Default)]
pub struct Launch {
    stage: u8,
    pub foreground: bool,
    pub temporary: bool,
    pub recheck: bool,
    pub retry: bool,
}

#[repr(C)]
#[derive(Default)]
pub struct Options {
    pub foreground: bool,
    pub relaunch: bool,
    pub recheck: bool,
    pub trial_folder: bool,
    pub asked: bool,
    pub history: bool,
}

#[derive(Clone, Copy)]
#[repr(u8)]
pub enum LaunchEvent {
    Start,
    Decline,
    Enable,
    Trial,
    Terminate,
}

#[derive(Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LaunchAction {
    Ignore,
    Ask,
    Open,
    RememberDecline,
    RememberEnable,
}

impl Launch {
    pub fn transition(
        &mut self,
        event: LaunchEvent,
        options: Options,
        pending: &str,
    ) -> LaunchAction {
        use LaunchAction::*;
        match (self.stage, event) {
            (_, LaunchEvent::Terminate) => {
                self.stage = 3;
                Ignore
            }
            (0, LaunchEvent::Start) => {
                self.foreground = options.foreground;
                self.temporary = options.relaunch && options.trial_folder;
                self.recheck = options.relaunch && options.recheck;
                let allowed = Context {
                    screen: 1,
                    ..Context::default()
                };
                self.retry = self.recheck
                    && matches!(
                        plan(pending, allowed, |_, _| false).command,
                        Command::Capture | Command::Previous | Command::Record
                    );
                if !self.temporary && self.foreground && !options.asked && !options.history {
                    self.stage = 1;
                    Ask
                } else {
                    self.stage = 2;
                    Open
                }
            }
            (1, LaunchEvent::Trial) => {
                self.stage = 2;
                self.temporary = true;
                Open
            }
            (1, choice @ (LaunchEvent::Decline | LaunchEvent::Enable)) => {
                self.stage = 2;
                if matches!(choice, LaunchEvent::Enable) {
                    RememberEnable
                } else {
                    RememberDecline
                }
            }
            _ => Ignore,
        }
    }
}

#[repr(C)]
#[derive(Default)]
pub struct Lifecycle {
    latest: u64,
    active: u64,
    exit: i32,
    services: u8,
    restarting: bool,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    Done,
    RestorePins,
    BindKeys,
    StartInput,
    WatchAccess,
    PauseHistory,
    StartClipboard,
    ReportStartup,
    CloseResult,
    DrainLibrary,
    CancelEditors,
    StopInput,
    ReleaseKeys,
    StopClipboard,
    CloseCatalog,
    SavePins,
    CloseDrafts,
    CancelAI,
    CancelScripts,
    Unsubscribe,
    CheckHistory,
    CancelReload,
    StopPlayback,
    UnbindActions,
    UnwatchAccess,
    NotifyAnswer,
}

#[repr(u8)]
#[derive(Clone, Copy)]
pub enum ServiceEvent {
    Start,
    Advance,
    Stop,
}

const STOPPING: u8 = 32;

impl Lifecycle {
    pub fn stopping(&self) -> bool {
        self.services >= STOPPING
    }

    pub fn advance(&mut self, event: ServiceEvent, denied: bool) -> Service {
        use Service::*;
        const START: &[Service] = &[
            RestorePins,
            BindKeys,
            StartInput,
            WatchAccess,
            CheckHistory,
            PauseHistory,
            StartClipboard,
            ReportStartup,
        ];
        const STOP: &[Service] = &[
            CloseResult,
            DrainLibrary,
            CancelReload,
            StopPlayback,
            CancelEditors,
            StopInput,
            UnbindActions,
            ReleaseKeys,
            StopClipboard,
            CloseCatalog,
            SavePins,
            CloseDrafts,
            CancelAI,
            CancelScripts,
            UnwatchAccess,
            Unsubscribe,
        ];
        // Constructed-but-never-started workspaces still own drafts and
        // observers. Once teardown starts no later startup may revive them.
        match event {
            ServiceEvent::Start if self.services == 0 => self.services = 1,
            ServiceEvent::Stop if self.services < STOPPING => {
                self.services = STOPPING;
                self.restarting = false;
                self.exit = 0;
            }
            ServiceEvent::Advance if self.services != 0 => {}
            _ => return Done,
        }
        let (sequence, start) = if self.services >= STOPPING {
            (STOP, STOPPING)
        } else {
            (START, 1)
        };
        while let Some(&next) = sequence.get(usize::from(self.services - start)) {
            self.services += 1;
            if next != PauseHistory || denied {
                return next;
            }
        }
        Done
    }
}

#[repr(u8)]
#[derive(Clone, Copy)]
pub enum ExitEvent {
    RequestRestart,
    ReleaseRestart,
    Begin,
    Complete,
    Finish,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Feedback {
    pub busy: bool,
    pub composing: bool,
    pub succeeded: bool,
    pub has_drafts: bool,
}

impl Lifecycle {
    pub fn termination(&mut self, event: ExitEvent, feedback: Feedback) -> Exit {
        use ExitEvent::*;
        match event {
            RequestRestart if self.exit == 0 && !self.restarting && self.services < STOPPING => {
                self.restarting = true;
                return Exit::Queued;
            }
            ReleaseRestart => {
                self.restarting = false;
                return Exit::Blocked;
            }
            Begin if self.exit == 0 && self.services < STOPPING => self.exit = -1,
            Complete if self.exit > 0 => {}
            Finish => {
                self.exit = 0;
                self.restarting = false;
                return Exit::Blocked;
            }
            _ => return Exit::Rejected,
        }
        let next = next_exit(ExitContext {
            completed: self.exit,
            busy: feedback.busy,
            composing: feedback.composing,
            succeeded: feedback.succeeded,
            has_drafts: feedback.has_drafts,
            restarting: self.restarting,
        });
        // Keep terminal effects guarded until the host finishes notifying the
        // user. A nested quit must never consume the outer restart request.
        self.exit = if next == Exit::Blocked {
            -2
        } else {
            next as i32
        };
        if next == Exit::Restart {
            self.restarting = false;
        }
        next
    }
}

#[repr(u8)]
#[derive(Clone, Copy)]
pub enum ScanEvent {
    Open,
    AfterClose,
    Read,
    Act,
    Dismiss,
    Closed,
    Owns,
}

#[repr(u8)]
#[derive(Debug, PartialEq, Eq)]
pub enum ScanAction {
    Ignore,
    Replace,
    Present,
    Deliver,
    Close,
    Release,
}

#[repr(C)]
pub struct ScanStep {
    ticket: u64,
    action: ScanAction,
}

pub fn scan(
    state: &mut Lifecycle,
    event: ScanEvent,
    ticket: u64,
    visible: bool,
    valid: bool,
) -> ScanStep {
    use ScanAction::*;
    use ScanEvent::*;
    let owns = ticket != 0 && state.active == ticket;
    let action = match event {
        Closed if owns => {
            state.active = 0;
            Release
        }
        _ if state.services >= STOPPING => Ignore,
        Open | AfterClose if !valid => Ignore,
        Open if visible => Replace,
        AfterClose if visible || state.latest != ticket => Ignore,
        Open | AfterClose => {
            state.latest = state.latest.wrapping_add(1).max(1);
            state.active = state.latest;
            Present
        }
        Owns if owns => Deliver,
        Read | Act if owns && visible && valid => Deliver,
        Act | Dismiss if owns => Close,
        _ => Ignore,
    };
    ScanStep {
        ticket: state.latest,
        action,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trial_and_screen_action_are_restored_only_on_explicit_relaunch() {
        let start = |relaunch, key| {
            let mut state = Launch::default();
            let effect = state.transition(
                LaunchEvent::Start,
                Options {
                    foreground: true,
                    recheck: true,
                    trial_folder: true,
                    relaunch,
                    ..Options::default()
                },
                key,
            );
            (state, effect)
        };
        let (mut clean, decision) = start(false, "截图");
        assert_eq!(decision, LaunchAction::Ask);
        assert!(!clean.temporary && !clean.recheck && !clean.retry);
        assert_eq!(
            clean.transition(LaunchEvent::Trial, Options::default(), ""),
            LaunchAction::Open
        );
        assert!(clean.temporary);
        assert_eq!(
            clean.transition(LaunchEvent::Enable, Options::default(), ""),
            LaunchAction::Ignore
        );
        for key in ["截图", "截取上次区域", "录屏"] {
            let (state, decision) = start(true, key);
            assert_eq!(decision, LaunchAction::Open);
            assert!(state.temporary && state.retry && state.recheck);
        }
        assert!(!start(true, "专用复制").0.retry);
    }

    #[test]
    fn background_start_and_late_consent_never_enable_collection() {
        let mut background = Launch::default();
        assert_eq!(
            background.transition(LaunchEvent::Start, Options::default(), ""),
            LaunchAction::Open
        );
        assert!(!background.foreground);
        let mut pending = Launch::default();
        assert_eq!(
            pending.transition(
                LaunchEvent::Start,
                Options {
                    foreground: true,
                    ..Options::default()
                },
                ""
            ),
            LaunchAction::Ask
        );
        pending.transition(LaunchEvent::Terminate, Options::default(), "");
        assert_eq!(
            pending.transition(LaunchEvent::Enable, Options::default(), ""),
            LaunchAction::Ignore
        );
    }

    #[test]
    fn denied_clipboard_pauses_before_monitoring_and_services_stop_once() {
        use Service::*;
        use ServiceEvent::*;
        let mut state = Lifecycle::default();
        let mut sequence = |event| {
            let mut actions = Vec::new();
            let mut effect = state.advance(event, true);
            while effect != Done {
                actions.push(effect);
                effect = state.advance(Advance, true);
            }
            actions
        };
        assert_eq!(
            sequence(Start),
            [
                RestorePins,
                BindKeys,
                StartInput,
                WatchAccess,
                CheckHistory,
                PauseHistory,
                StartClipboard,
                ReportStartup
            ]
        );
        assert!(sequence(Start).is_empty());
        let teardown = sequence(Stop);
        assert_eq!(teardown.first(), Some(&CloseResult));
        assert_eq!(teardown.last(), Some(&Unsubscribe));
        assert_eq!(
            teardown
                .iter()
                .filter(|&&action| action == SavePins)
                .count(),
            1
        );
        assert!(sequence(Start).is_empty());
        assert!(sequence(Stop).is_empty());
    }

    #[test]
    fn modal_reentry_and_failed_launch_do_not_leak_a_restart() {
        use Exit::*;
        use ExitEvent::*;
        let mut state = Lifecycle::default();
        let success = Feedback {
            succeeded: true,
            ..Feedback::default()
        };
        assert_eq!(state.termination(RequestRestart, success), Queued);
        assert_eq!(state.termination(Begin, success), Confirm);
        assert_eq!(state.termination(Begin, success), Rejected);
        assert_eq!(state.termination(RequestRestart, success), Rejected);
        for step in [FlushNotes, FlushPins, FlushHistory, Restart] {
            assert_eq!(state.termination(Complete, success), step);
        }
        assert_eq!(state.termination(Complete, Feedback::default()), Blocked);
        state.termination(Finish, success);
        assert_eq!(state.termination(Begin, success), Confirm);
        for step in [FlushNotes, FlushPins, FlushHistory, Approve] {
            assert_eq!(state.termination(Complete, success), step);
        }
    }

    #[test]
    fn closing_a_result_can_install_a_newer_result_before_return() {
        use ScanAction::*;
        use ScanEvent::*;
        let mut state = Lifecycle::default();
        let mut event =
            |command, ticket, visible, valid| scan(&mut state, command, ticket, visible, valid);
        let first = event(Open, 0, false, true).ticket;
        assert_eq!(event(Open, 0, true, false).action, Ignore);
        let replacement = event(Open, 0, true, true);
        assert_eq!(replacement.action, Replace);
        assert_eq!(event(Closed, first, false, true).action, Release);
        let newest = event(Open, 0, false, true).ticket;
        assert_eq!(
            event(AfterClose, replacement.ticket, false, true).action,
            Ignore
        );
        assert_eq!(event(Dismiss, first, true, true).action, Ignore);
        assert_eq!(event(Act, first, true, true).action, Ignore);
        assert_eq!(event(Read, newest, true, true).action, Deliver);
        assert_eq!(event(Read, newest, true, false).action, Ignore);
        assert_eq!(event(Act, newest, true, false).action, Close);
    }
}
