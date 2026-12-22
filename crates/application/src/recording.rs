//! The platform owns the lifetime of a capture stream and writer. Their
//! callbacks are asynchronous and can arrive after another take has begun.
//! Keep the state with that particular stream, even after retiring the UI.

// The device ABI assigns contiguous byte codes. Decode at the ABI boundary,
// including for callback structs. An invalid Rust enum is already UB by the
// time a match expression could inspect it.
macro_rules! wire_event {
    ($name:ident { $($variant:ident,)+ }) => {
        #[repr(u8)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name { $($variant,)+ }

        impl TryFrom<u8> for $name {
            type Error = ();
            fn try_from(code: u8) -> Result<Self, ()> {
                [$(Self::$variant,)+].get(usize::from(code)).copied().ok_or(())
            }
        }
    };
}

pub mod audio;
pub mod control;
mod controls;
mod draft;
pub mod driver;
pub mod feed;
pub mod media;
mod movie;
pub mod output;
pub mod panel;
pub mod register;
pub mod report;
pub mod run;
pub mod snapshot;

use andthen_core::recording::draft::{Options, Plan};
use controls::Phase;

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Direct,
    Preview,
    Ready,
    Capturing,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Setup {
    Directory,
    Controls,
    Stream,
    Starting,
}

pub struct Session {
    stage: Stage,
    setup: Setup,
    target: Plan,
    retired: bool,
    updating_pins: bool,
    phase: Phase,
    stream_ended: bool,
    stop_sent: bool,
    last_second: i32,
    receipt: Receipt,
    fault: run::Fault,
    launched: bool,
    report: report::Facts,
}

wire_event! {
    Event {
        Started,
        Stop,
        StreamEnded,
        Finished,
        Timeout,
        Elapsed,
        StartFailed,
        PreviewReady,
        PreviewTimeout,
        FinishTimeout,
        OutputChanged,
        DirectoryReady,
        ControlsReady,
        StreamReady,
        PinsUpdated,
        Retire,
    }
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Ignore,
    Monitor,
    Finishing,
    Interrupted,
    Review,
    Unconfirmed,
    StartTimeout,
    WriterTimeout,
    Clock,
    SetupFailure,
    Partial,
    Present,
    Capture,
    PreviewExpired,
    Finalize,
    FileReplaced,
    WaitControls,
    CreateStream,
    StartStream,
    CancelSetup,
}

#[repr(C)]
pub struct Step {
    pub action: Action,
    pub update_pins: bool,
    pub stop_stream: bool,
    pub first_write: bool,
    pub second: i32,
}

impl Session {
    pub fn new(preview: bool) -> Self {
        Self {
            setup: Setup::Directory,
            retired: false,
            updating_pins: false,
            target: Plan::default(),
            stage: if preview {
                Stage::Preview
            } else {
                Stage::Direct
            },
            phase: Phase::Preparing,
            stream_ended: false,
            stop_sent: false,
            last_second: -1,
            receipt: Receipt::default(),
            fault: run::Fault::None,
            launched: false,
            report: Default::default(),
        }
    }
}

#[repr(C)]
pub struct Status {
    pub stream_ended: bool,
    pub options: Options,
    pub admission: Admission,
    pub capturing: bool,
    pub monitoring: bool,
    pub stopping: bool,
    pub checking: bool,
}

#[repr(u8)]
#[derive(Debug, PartialEq, Eq)]
pub enum Admission {
    Preparing,
    FocusChooser,
    Recording,
    Saving,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Input<T = Event> {
    pub event: T,
    pub writer: bool,
    pub needs_pins: bool,
    pub seconds: f64,
}

impl Session {
    pub fn status(&self) -> Status {
        let phase = self.phase;
        Status {
            stream_ended: self.stream_ended,
            options: self.target.options,
            admission: match (self.stage, phase) {
                (Stage::Ready, _) => Admission::FocusChooser,
                (Stage::Capturing, Phase::Recording | Phase::Preparing) => Admission::Recording,
                (Stage::Capturing, _) => Admission::Saving,
                _ => Admission::Preparing,
            },
            capturing: self.stage == Stage::Capturing,
            monitoring: phase == Phase::Recording,
            stopping: matches!(phase, Phase::StopPending | Phase::Stopping),
            checking: phase == Phase::Checking,
        }
    }

    /// Bind the immutable target before any async native work. A stale begin
    /// must never replace the target of an in-flight capture.
    pub fn begin(&mut self, target: Plan) -> Action {
        if self.retired || !matches!(self.stage, Stage::Direct | Stage::Ready) {
            return Action::Ignore;
        }
        self.target = target;
        self.stage = Stage::Capturing;
        Action::Capture
    }

    pub fn dispatch(&mut self, input: Input) -> Step {
        let Input {
            event,
            writer,
            needs_pins,
            seconds,
        } = input;
        let current = !self.retired;
        use Event::*;
        use Phase::*;
        let state = self.phase;
        let requested = matches!(state, StopPending | Stopping);
        let mut stop = false;
        let mut update_pins = false;
        let mut first_write = false;
        let action = match event {
            Retire => {
                self.retired = true;
                Action::Ignore
            }
            StreamEnded => {
                self.stream_ended = true;
                if current && state != Checking {
                    Action::Interrupted
                } else {
                    Action::Ignore
                }
            }
            // Late starts must retire only their own stream, exactly once.
            Started if !current => {
                stop = true;
                Action::Ignore
            }
            _ if !current => Action::Ignore,
            PreviewReady if self.stage == Stage::Preview => {
                self.stage = Stage::Ready;
                Action::Present
            }
            PreviewTimeout if self.stage == Stage::Preview => Action::PreviewExpired,
            _ if self.stage != Stage::Capturing => Action::Ignore,
            DirectoryReady if state == Preparing && self.setup == Setup::Directory => {
                self.setup = Setup::Controls;
                Action::WaitControls
            }
            ControlsReady if state == Preparing && self.setup == Setup::Controls => {
                self.setup = Setup::Stream;
                Action::CreateStream
            }
            StreamReady if state == Preparing && self.setup == Setup::Stream => {
                self.setup = Setup::Starting;
                Action::StartStream
            }
            Stop if self.setup != Setup::Starting && state == Preparing => {
                self.retired = true;
                Action::CancelSetup
            }
            Started if self.setup != Setup::Starting => Action::Ignore,
            FinishTimeout if requested => Action::Finalize,
            OutputChanged if state == Recording => Action::FileReplaced,
            Started | Stop => {
                (self.phase, stop) = state.transition(event == Started);
                if state == Preparing && event == Started {
                    Action::Monitor
                } else if event == Started || requested || state == Checking {
                    Action::Ignore
                } else {
                    Action::Finishing
                }
            }
            Finished if state != Checking => {
                stop = state == Recording;
                self.phase = Checking;
                if writer {
                    self.receipt.stage = Settlement::Review;
                    self.receipt.unexpected = !requested;
                    Action::Review
                } else {
                    Action::Unconfirmed
                }
            }
            Timeout if state == Preparing => Action::StartTimeout,
            Timeout if state == Recording && !writer => Action::WriterTimeout,
            StartFailed if state != Checking => {
                if writer {
                    Action::Partial
                } else {
                    Action::SetupFailure
                }
            }
            PinsUpdated => {
                self.updating_pins = false;
                Action::Ignore
            }
            Elapsed if state == Recording => {
                update_pins = needs_pins && !self.updating_pins;
                self.updating_pins |= update_pins;
                if !writer {
                    Action::Ignore
                } else {
                    first_write = self.last_second < 0;
                    let second = if (0.0..=i32::MAX as f64).contains(&seconds) {
                        seconds as i32
                    } else {
                        self.last_second.max(0)
                    };
                    if self.last_second == second {
                        Action::Ignore
                    } else {
                        self.last_second = second;
                        Action::Clock
                    }
                }
            }
            _ => Action::Ignore,
        };
        let stop_stream = stop && !self.stop_sent && !self.stream_ended;
        self.stop_sent |= stop_stream;
        Step {
            action,
            update_pins,
            stop_stream,
            first_write,
            second: self.last_second,
        }
    }
}

#[cfg(test)]
fn dispatch(session: &mut Session, input: Input<u8>) -> Step {
    let Ok(event) = Event::try_from(input.event) else {
        return Step {
            action: Action::Ignore,
            update_pins: false,
            stop_stream: false,
            first_write: false,
            second: session.last_second,
        };
    };
    session.dispatch(Input {
        event,
        writer: input.writer,
        needs_pins: input.needs_pins,
        seconds: input.seconds,
    })
}

// The player and catalog finish asynchronously. Only a verified movie can
// enter registration, and only its first acknowledged outcome is publishable.
#[repr(u8)]
#[derive(Default, Clone, Copy)]
enum Settlement {
    #[default]
    Idle,
    Review,
    Register,
    Delivered,
}

#[repr(C)]
#[derive(Default)]
struct Receipt {
    stage: Settlement,
    unexpected: bool,
    interrupted: bool,
    sound: bool,
}

wire_event! {
    Report {
        Playable,
        Missing,
        Unverified,
        Registered,
        Changed,
        Failed,
    }
}

#[repr(u8)]
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Saved,
    RetrySetup,
    Unverified,
    Replaced,
    Partial,
    SoundWarning,
    NotRegistered,
    Register,
    Ignore,
}

struct Decision {
    pub outcome: Outcome,
    pub unexpected: bool,
}

struct ResultEvent {
    pub report: Report,
    pub failure: bool,
    pub retry_setup: bool,
    pub sound: bool,
}

impl Receipt {
    fn settle(&mut self, event: ResultEvent) -> Outcome {
        use Report::*;
        use Settlement::*;
        let report = event.report;
        match (self.stage, report) {
            (Review, Playable) => {
                self.interrupted = self.unexpected || event.failure;
                self.sound = event.sound;
                self.stage = Register;
                Outcome::Register
            }
            (Review, Missing | Unverified) => {
                self.stage = Delivered;
                if matches!(report, Missing) && event.retry_setup {
                    Outcome::RetrySetup
                } else {
                    Outcome::Unverified
                }
            }
            (Register, Registered | Changed | Failed) => {
                self.stage = Delivered;
                match report {
                    Changed => Outcome::Replaced,
                    Failed => Outcome::NotRegistered,
                    _ if self.interrupted => Outcome::Partial,
                    _ if self.sound => Outcome::SoundWarning,
                    _ => Outcome::Saved,
                }
            }
            _ => Outcome::Ignore,
        }
    }
}

impl Session {
    fn settle(&mut self, event: ResultEvent) -> Decision {
        Decision {
            outcome: if self.retired {
                Outcome::Ignore
            } else {
                self.receipt.settle(event)
            },
            unexpected: self.receipt.unexpected,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Event::*;

    fn send(session: &mut Session, event: Event) -> Step {
        session.dispatch(Input {
            event,
            writer: true,
            needs_pins: true,
            seconds: 3.8,
        })
    }

    fn starting() -> Session {
        let mut take = Session::new(false);
        assert_eq!(take.begin(Plan::default()), Action::Capture);
        assert_eq!(send(&mut take, DirectoryReady).action, Action::WaitControls);
        assert_eq!(send(&mut take, ControlsReady).action, Action::CreateStream);
        assert_eq!(send(&mut take, StreamReady).action, Action::StartStream);
        take
    }

    #[test]
    fn preview_binds_once_and_cancellation_retires_unstarted_stream() {
        let mut take = Session::new(true);
        assert_eq!(take.begin(Plan::default()), Action::Ignore);
        assert_eq!(send(&mut take, PreviewReady).action, Action::Present);
        let mut target = Plan::default();
        target.options.microphone = true;
        assert_eq!(take.begin(target), Action::Capture);
        assert_eq!(take.begin(Plan::default()), Action::Ignore);
        assert!(take.status().options.microphone);
        assert_eq!(send(&mut take, StreamReady).action, Action::Ignore);
        assert_eq!(send(&mut take, DirectoryReady).action, Action::WaitControls);
        assert_eq!(send(&mut take, Stop).action, Action::CancelSetup);
        assert_eq!(send(&mut take, ControlsReady).action, Action::Ignore);
    }

    #[test]
    fn unknown_callback_codes_leave_take_and_receipt_untouched() {
        let mut take = starting();
        let bad = dispatch(
            &mut take,
            Input {
                event: u8::MAX,
                writer: true,
                needs_pins: true,
                seconds: 5.,
            },
        );
        assert_eq!(bad.action, Action::Ignore);
        assert!(!bad.stop_stream && !bad.update_pins);
        assert_eq!(send(&mut take, Started).action, Action::Monitor);
        assert_eq!(send(&mut take, Finished).action, Action::Review);
        assert!(Report::try_from(u8::MAX).is_err());
        assert!(matches!(take.receipt.stage, Settlement::Review));
    }

    #[test]
    fn delayed_start_stops_its_own_stream_exactly_once() {
        let mut take = starting();
        assert!(!send(&mut take, Stop).stop_stream);
        assert_eq!(send(&mut take, FinishTimeout).action, Action::Finalize);
        send(&mut take, Retire);
        assert!(send(&mut take, Started).stop_stream);
        assert!(!send(&mut take, Started).stop_stream);
        assert_eq!(send(&mut take, Finished).action, Action::Ignore);
        let mut disconnected = starting();
        send(&mut disconnected, StreamEnded);
        send(&mut disconnected, Retire);
        assert!(!send(&mut disconnected, Started).stop_stream);
    }

    #[test]
    fn pin_refresh_does_not_block_clock_or_overlap() {
        let mut take = starting();
        assert_eq!(send(&mut take, Started).action, Action::Monitor);
        let first = send(&mut take, Elapsed);
        assert!(first.first_write && first.update_pins);
        let next = take.dispatch(Input {
            event: Elapsed,
            writer: true,
            seconds: 4.1,
            needs_pins: true,
        });
        assert_eq!(next.second, 4);
        assert!(!next.first_write && !next.update_pins);
        send(&mut take, PinsUpdated);
        assert!(send(&mut take, Elapsed).update_pins);
    }

    #[test]
    fn unexpected_writer_finish_requires_review_before_one_registration() {
        let mut take = starting();
        let report = |session: &mut Session, report: Report| {
            session
                .settle(ResultEvent {
                    report,
                    failure: false,
                    retry_setup: false,
                    sound: false,
                })
                .outcome
        };
        assert_eq!(send(&mut take, Finished).action, Action::Review);
        assert!(send(&mut take, Started).stop_stream);
        assert_eq!(report(&mut take, Report::Registered), Outcome::Ignore);
        assert_eq!(report(&mut take, Report::Playable), Outcome::Register);
        assert_eq!(report(&mut take, Report::Registered), Outcome::Partial);
        assert_eq!(report(&mut take, Report::Registered), Outcome::Ignore);
    }
}

mod frame;
