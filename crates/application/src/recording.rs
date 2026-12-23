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

mod frame;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Direct,
    Preview,
    Ready,
    Launching,
    Binding,
    AwaitingControls,
    Constructing,
    Starting,
    Recording,
    StopPending,
    Stopping,
    Reviewing,
    Registering { sound: bool },
    Delivered,
    Retired,
}

impl Phase {
    fn capturing(self) -> bool {
        !matches!(
            self,
            Self::Direct | Self::Preview | Self::Ready | Self::Retired
        )
    }
    fn preparing(self) -> bool {
        matches!(
            self,
            Self::Launching
                | Self::Binding
                | Self::AwaitingControls
                | Self::Constructing
                | Self::Starting
        )
    }
    fn checking(self) -> bool {
        matches!(
            self,
            Self::Reviewing | Self::Registering { .. } | Self::Delivered
        )
    }
}

struct Session {
    phase: Phase,
    target: Plan,
    updating_pins: bool,
    // A late start still requires one stop unless a stop was sent or the stream ended.
    stop_needed: bool,
    last_second: i32,
    fault: run::Fault,
    report: report::Facts,
}

impl Session {
    fn new(preview: bool) -> Self {
        Self {
            phase: if preview {
                Phase::Preview
            } else {
                Phase::Direct
            },
            target: Plan::default(),
            updating_pins: false,
            stop_needed: true,
            last_second: -1,
            fault: run::Fault::None,
            report: Default::default(),
        }
    }

    fn preview_ready(&mut self) -> bool {
        if self.phase != Phase::Preview {
            return false;
        }
        self.phase = Phase::Ready;
        true
    }

    /// Bind the immutable target before any async native work. A stale begin
    /// must never replace the target of an in-flight capture.
    fn begin(&mut self, target: Plan) -> bool {
        if !matches!(self.phase, Phase::Direct | Phase::Ready) {
            return false;
        }
        self.target = target;
        self.phase = Phase::Launching;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use run::{
        Evidence, Job, Outcome,
        Signal::{self, *},
        Work,
    };

    fn send(session: &mut Session, signal: Signal) -> Work {
        session.run(
            signal,
            Evidence {
                writer: true,
                pins: true,
                seconds: 3.8,
                ..Default::default()
            },
        )
    }

    fn starting() -> Session {
        let mut take = Session::new(false);
        assert!(take.begin(Plan::default()));
        assert_eq!(send(&mut take, Launch).job, Job::BindDirectory);
        assert_eq!(send(&mut take, Directory).job, Job::AwaitControls);
        assert_eq!(send(&mut take, Controls).job, Job::Construct);
        assert_eq!(send(&mut take, Constructed).job, Job::Start);
        take
    }

    #[test]
    fn preview_binds_once_and_cancellation_retires_unstarted_stream() {
        let mut take = Session::new(true);
        assert!(!take.begin(Plan::default()));
        assert!(take.preview_ready());
        assert!(!take.preview_ready());
        let mut target = Plan::default();
        target.options.microphone = true;
        assert!(take.begin(target));
        assert!(!take.begin(Plan::default()));
        assert!(take.target.options.microphone);
        assert_eq!(send(&mut take, Constructed).job, Job::Idle);
        assert_eq!(send(&mut take, Directory).job, Job::Idle);
        assert_eq!(send(&mut take, Launch).job, Job::BindDirectory);
        assert_eq!(send(&mut take, Directory).job, Job::AwaitControls);
        assert_eq!(send(&mut take, Stop).job, Job::Deliver(Outcome::Cancelled));
        assert_eq!(send(&mut take, Controls).job, Job::Idle);
    }

    #[test]
    fn unknown_callback_codes_leave_take_and_receipt_untouched() {
        let mut take = starting();
        let mut callback =
            |code| Signal::from_device(code).map(|signal| send(&mut take, signal).job);
        assert_eq!(callback(u8::MAX), None);
        assert_eq!(callback(4), Some(Job::Monitor));
        assert_eq!(callback(11), Some(Job::Review));
        assert_eq!(callback(Signal::Registered as u8), None);
        assert_eq!(send(&mut take, Playable).job, Job::Register);
    }

    #[test]
    fn delayed_start_stops_its_own_stream_exactly_once() {
        let mut take = starting();
        assert!(!send(&mut take, Stop).stop);
        assert_eq!(send(&mut take, FinishDeadline).job, Job::Review);
        take.phase = Phase::Retired;
        assert!(send(&mut take, Started).stop);
        assert!(!send(&mut take, Started).stop);
        assert_eq!(send(&mut take, WriterFinished).job, Job::Idle);
        let mut disconnected = starting();
        send(&mut disconnected, StreamEnded);
        disconnected.phase = Phase::Retired;
        assert!(!send(&mut disconnected, Started).stop);
    }

    #[test]
    fn pin_refresh_does_not_block_clock_or_overlap() {
        let mut take = starting();
        assert_eq!(send(&mut take, Started).job, Job::Monitor);
        let first = send(&mut take, Sample);
        assert!(first.enable_snapshot && first.update_pins);
        let next = take.run(
            Sample,
            Evidence {
                writer: true,
                seconds: 4.1,
                pins: true,
                ..Default::default()
            },
        );
        assert_eq!(take.last_second, 4);
        assert!(!next.enable_snapshot && !next.update_pins);
        send(&mut take, PinsReady);
        assert!(send(&mut take, Sample).update_pins);
    }

    #[test]
    fn unexpected_writer_finish_requires_review_before_one_registration() {
        let mut take = starting();
        assert_eq!(send(&mut take, WriterFinished).job, Job::Review);
        assert!(send(&mut take, Started).stop);
        assert_eq!(send(&mut take, Registered).job, Job::Idle);
        assert_eq!(send(&mut take, Playable).job, Job::Register);
        assert_eq!(
            send(&mut take, Registered).job,
            Job::Deliver(Outcome::Partial)
        );
        assert_eq!(send(&mut take, Registered).job, Job::Idle);
    }
}
