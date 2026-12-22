//! The asynchronous take protocol. Only the issued job can advance setup.
//! A writer callback or deadline can interrupt setup, monitoring, or stop.
//! A late native start still owns its own stop obligation after retirement.
use super::{Action, Event, Input, Outcome, Phase, Report, ResultEvent, Session, Setup, Stage};

wire_event! {
    Signal {
        Launch, Directory, Controls, Constructed, Started, SetupFailed,
        Stop, TargetLost, StreamEnded, StopFailed, WriterFailed, WriterFinished,
        StartupDeadline, FinishDeadline, Sample, PinsReady,
        Playable, Missing, Unverified, Registered, Changed, Rejected,
    }
}

impl Signal {
    /// Device callbacks cannot initiate setup, approve a file, or claim a save.
    pub fn from_device(code: u8) -> Option<Self> {
        use Signal::*;
        match Self::try_from(code).ok()? {
            signal @ (Constructed | Started | TargetLost | StreamEnded | StopFailed
            | WriterFailed | WriterFinished | PinsReady | Unverified) => Some(signal),
            _ => None,
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Job {
    #[default]
    Idle,
    BindDirectory,
    AwaitControls,
    Construct,
    Start,
    Monitor,
    Poll,
    Clock,
    Saving,
    Review,
    Register,
    Deliver,
    NoWriter,
    SetupFailed,
    Cancelled,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fault {
    #[default]
    None,
    Native,
    StartupDeadline,
    WriterDeadline,
    FinishDeadline,
    FileReplaced,
    Setup,
    Unexpected,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Evidence {
    pub writer: bool,
    pub changed: bool,
    pub pins: bool,
    pub retry: bool,
    pub sound: bool,
    pub seconds: f64,
}

#[repr(C)]
#[derive(Default)]
pub struct Work {
    pub job: Job,
    pub fault: Fault,
    pub outcome: u8,
    pub stop: bool,
    pub remember: bool,
    pub update_pins: bool,
    pub enable_snapshot: bool,
    pub second: i32,
}

impl Session {
    fn remember(&mut self, reason: Fault, next: &mut Work) {
        if self.fault == Fault::None {
            self.fault = reason;
            next.remember = reason == Fault::Native;
        }
    }

    fn input(&mut self, event: Event, data: Evidence) -> super::Step {
        self.dispatch(Input {
            event,
            writer: data.writer,
            needs_pins: data.pins,
            seconds: data.seconds,
        })
    }

    fn request_stop(&mut self, fault: Fault, data: Evidence, next: &mut Work) {
        let step = self.input(Event::Stop, data);
        if matches!(step.action, Action::CancelSetup | Action::Finishing) {
            self.remember(fault, next);
            next.stop = step.stop_stream;
            next.job = if step.action == Action::CancelSetup {
                Job::Cancelled
            } else {
                Job::Saving
            };
        }
    }

    fn finish(&mut self, fault: Fault, data: Evidence, next: &mut Work) {
        // There is no owned writer until the stream is handed to start().
        if self.setup != Setup::Starting {
            return;
        }
        let step = self.input(Event::Finished, data);
        match step.action {
            Action::Review => next.job = Job::Review,
            Action::Unconfirmed => next.job = Job::NoWriter,
            _ => return,
        }
        self.remember(fault, next);
        next.stop = step.stop_stream;
    }

    fn review(&mut self, report: Report, data: Evidence, next: &mut Work) {
        let receipt = self.settle(ResultEvent {
            report,
            failure: self.fault != Fault::None,
            retry_setup: data.retry && self.fault == Fault::Setup,
            sound: data.sound,
        });
        if receipt.outcome == Outcome::Ignore {
            return;
        }
        if receipt.unexpected {
            self.remember(Fault::Unexpected, next)
        }
        next.outcome = receipt.outcome as u8;
        next.job = if next.outcome == Outcome::Register as u8 {
            Job::Register
        } else {
            Job::Deliver
        };
    }

    pub fn run(&mut self, signal: Signal, data: Evidence) -> Work {
        use Signal::*;
        let mut next = Work::default();
        match signal {
            Started => {
                let started = self.input(Event::Started, data);
                next.stop = started.stop_stream;
                if started.action == Action::Monitor {
                    next.job = Job::Monitor
                }
            }
            StreamEnded => {
                if self.input(Event::StreamEnded, data).action == Action::Interrupted {
                    self.remember(Fault::Native, &mut next);
                    self.request_stop(Fault::Native, data, &mut next);
                }
            }
            _ if self.retired || self.stage != Stage::Capturing => {}
            Launch if !self.launched && self.phase == Phase::Preparing => {
                self.launched = true;
                next.job = Job::BindDirectory;
            }
            Directory
                if self.launched
                    && self.input(Event::DirectoryReady, data).action == Action::WaitControls =>
            {
                next.job = Job::AwaitControls
            }
            Controls if self.input(Event::ControlsReady, data).action == Action::CreateStream => {
                next.job = Job::Construct
            }
            Constructed if self.input(Event::StreamReady, data).action == Action::StartStream => {
                next.job = Job::Start
            }
            SetupFailed => match self.input(Event::StartFailed, data).action {
                Action::Partial => self.finish(Fault::Setup, data, &mut next),
                Action::SetupFailure => next.job = Job::SetupFailed,
                _ => {}
            },
            Stop => self.request_stop(Fault::None, data, &mut next),
            TargetLost => self.request_stop(Fault::Native, data, &mut next),
            StopFailed if self.phase == Phase::Stopping => self.remember(Fault::Native, &mut next),
            WriterFailed => self.finish(Fault::Native, data, &mut next),
            WriterFinished => self.finish(Fault::None, data, &mut next),
            StartupDeadline => match self.input(Event::Timeout, data).action {
                Action::StartTimeout => self.request_stop(Fault::StartupDeadline, data, &mut next),
                Action::WriterTimeout => self.request_stop(Fault::WriterDeadline, data, &mut next),
                _ => {}
            },
            FinishDeadline if self.input(Event::FinishTimeout, data).action == Action::Finalize => {
                self.finish(Fault::FinishDeadline, data, &mut next)
            }
            Sample if self.phase == Phase::Recording => {
                if data.writer && data.changed {
                    self.request_stop(Fault::FileReplaced, data, &mut next);
                } else {
                    let tick = self.input(Event::Elapsed, data);
                    next.update_pins = tick.update_pins;
                    next.enable_snapshot = tick.first_write;
                    next.second = tick.second;
                    next.job = if tick.action == Action::Clock {
                        Job::Clock
                    } else {
                        Job::Poll
                    };
                }
            }
            PinsReady => {
                self.input(Event::PinsUpdated, data);
            }
            Playable => self.review(Report::Playable, data, &mut next),
            Missing => self.review(Report::Missing, data, &mut next),
            Unverified => self.review(Report::Unverified, data, &mut next),
            Registered => self.review(Report::Registered, data, &mut next),
            Changed => self.review(Report::Changed, data, &mut next),
            Rejected => self.review(Report::Failed, data, &mut next),
            _ => {}
        }
        next.fault = self.fault;
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Signal::*;
    fn ready() -> Session {
        let mut take = Session::new(false);
        take.begin(Default::default());
        for (input, job) in [
            (Launch, Job::BindDirectory),
            (Launch, Job::Idle),
            (Directory, Job::AwaitControls),
            (Controls, Job::Construct),
            (Constructed, Job::Start),
        ] {
            assert_eq!(take.run(input, Evidence::default()).job, job);
        }
        take
    }
    #[test]
    fn native_callbacks_cannot_bypass_start_or_review() {
        for event in [
            Constructed,
            Started,
            StreamEnded,
            StopFailed,
            TargetLost,
            WriterFailed,
            WriterFinished,
            PinsReady,
            Unverified,
        ] {
            assert_eq!(Signal::from_device(event as u8), Some(event));
        }
        for event in [
            Launch,
            Directory,
            Controls,
            SetupFailed,
            Stop,
            StartupDeadline,
            FinishDeadline,
            Sample,
            Playable,
            Missing,
            Registered,
            Changed,
            Rejected,
        ] {
            assert!(Signal::from_device(event as u8).is_none());
        }
        assert!(Signal::from_device(u8::MAX).is_none());
    }

    #[test]
    fn stop_during_start_finishes_once_and_late_start_cannot_restart_monitoring() {
        let mut take = ready();
        let ev = Evidence {
            writer: true,
            ..Default::default()
        };
        let stop = take.run(Stop, ev);
        assert_eq!(stop.job, Job::Saving);
        assert!(!stop.stop);
        assert_eq!(take.run(Stop, ev).job, Job::Idle);
        assert_eq!(take.run(WriterFinished, ev).job, Job::Review);
        assert_eq!(take.run(WriterFailed, ev).job, Job::Idle);
        assert_eq!(take.run(Playable, ev).job, Job::Register);
        assert_eq!(take.run(Playable, ev).job, Job::Idle);
        let receipt = take.run(Registered, ev);
        assert_eq!(receipt.job, Job::Deliver);
        assert_eq!(receipt.outcome, Outcome::Saved as u8);
        assert_eq!(take.run(Registered, ev).job, Job::Idle);
        take.input(Event::Retire, ev);
        assert!(take.run(Started, ev).stop);
        assert!(!take.run(Started, ev).stop);
    }
    #[test]
    fn timeouts_cannot_register_files_the_writer_did_not_create() {
        let mut take = Session::new(false);
        take.begin(Default::default());
        let ev = Evidence::default();
        take.run(Launch, ev);
        assert_eq!(take.run(StartupDeadline, ev).job, Job::Cancelled);
        assert_eq!(take.run(Directory, ev).job, Job::Idle);
        let mut take = ready();
        assert_eq!(take.run(Started, ev).job, Job::Monitor);
        let result = take.run(StartupDeadline, ev);
        assert!(result.stop);
        assert_eq!(result.fault, Fault::WriterDeadline);
        let warning = take.run(FinishDeadline, ev);
        assert_eq!(warning.fault, Fault::WriterDeadline);
        assert_eq!(warning.job, Job::NoWriter);
        assert_eq!(take.run(Playable, ev).job, Job::Idle);
    }
    #[test]
    fn failed_stream_retains_playable_movie_but_replacement_wins() {
        let mut take = ready();
        let ev = Evidence {
            writer: true,
            seconds: 17.,
            pins: true,
            ..Default::default()
        };
        take.run(Started, ev);
        let tick = take.run(Sample, ev);
        assert_eq!(tick.job, Job::Clock);
        assert!(tick.enable_snapshot && tick.update_pins);
        let second = take.run(Sample, ev);
        assert_eq!(second.job, Job::Poll);
        assert!(!second.update_pins && !second.enable_snapshot);
        let stop = take.run(StreamEnded, ev);
        assert!(stop.remember && !stop.stop);
        let finish = take.run(FinishDeadline, ev);
        assert_eq!(finish.fault, Fault::Native);
        assert_eq!(finish.job, Job::Review);
        assert_eq!(take.run(Playable, ev).job, Job::Register);
        assert_eq!(take.run(Changed, ev).outcome, Outcome::Replaced as u8);
    }
}
