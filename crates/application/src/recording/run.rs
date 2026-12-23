//! The asynchronous take protocol. Only the issued job can advance setup.
//! A writer callback or deadline can interrupt setup, monitoring, or stop.
//! A late native start still owns its own stop obligation after retirement.
use super::{Phase, Session, driver::Deadline};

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
    Deliver(Outcome),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Saved,
    RetrySetup,
    Unverified,
    Replaced,
    Partial,
    SoundWarning,
    NotRegistered,
    NoWriter,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Fault {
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

#[derive(Clone, Copy, Default)]
pub struct Evidence {
    pub writer: bool,
    pub changed: bool,
    pub pins: bool,
    pub retry: bool,
    pub sound: bool,
    pub seconds: f64,
}

#[derive(Default)]
pub struct Work {
    pub job: Job,
    pub stop: bool,
    pub update_pins: bool,
    pub deadline: Option<Deadline>,
    pub(super) fault: Fault,
    pub(super) remember: bool,
    pub(super) enable_snapshot: bool,
}

impl Work {
    pub fn refresh(&self) -> bool {
        !matches!(self.job, Job::Poll | Job::Idle) || self.enable_snapshot
    }
}

impl Session {
    fn remember(&mut self, reason: Fault, next: &mut Work) {
        if self.fault == Fault::None {
            self.fault = reason;
            next.remember = matches!(reason, Fault::Native | Fault::Setup);
        }
    }

    fn request_stop(&mut self, fault: Fault, next: &mut Work) {
        match self.phase {
            Phase::Starting => {
                self.phase = Phase::StopPending;
                next.job = Job::Saving;
            }
            Phase::Recording => {
                self.phase = Phase::Stopping;
                next.stop = true;
                next.job = Job::Saving;
            }
            phase if phase.preparing() => {
                self.phase = Phase::Retired;
                next.job = Job::Deliver(Outcome::Cancelled);
            }
            _ => return,
        }
        self.remember(fault, next);
    }

    fn finish(&mut self, fault: Fault, writer: bool, next: &mut Work) {
        // There is no owned writer until the stream is handed to start().
        let requested = match self.phase {
            Phase::Starting | Phase::Recording => false,
            Phase::StopPending | Phase::Stopping => true,
            _ => return,
        };
        next.stop = self.phase == Phase::Recording;
        self.remember(fault, next);
        if writer {
            if !requested {
                self.remember(Fault::Unexpected, next);
            }
            self.phase = Phase::Reviewing;
            next.job = Job::Review;
        } else {
            self.phase = Phase::Delivered;
            next.job = Job::Deliver(Outcome::NoWriter);
        }
    }

    fn sample(&mut self, data: Evidence, next: &mut Work) {
        if data.writer && data.changed {
            return self.request_stop(Fault::FileReplaced, next);
        }
        next.update_pins = data.pins && !self.updating_pins;
        self.updating_pins |= next.update_pins;
        next.job = Job::Poll;
        if data.writer {
            next.enable_snapshot = self.last_second < 0;
            let second = if (0.0..=i32::MAX as f64).contains(&data.seconds) {
                data.seconds as i32
            } else {
                self.last_second.max(0)
            };
            if self.last_second != second {
                self.last_second = second;
                next.job = Job::Clock;
            }
        }
    }

    pub(super) fn run(&mut self, signal: Signal, data: Evidence) -> Work {
        use Signal::*;
        let mut next = Work::default();
        let phase = self.phase;
        match (phase, signal) {
            // Only the original take may stop a late start, even after retirement.
            (_, Started) if phase == Phase::Retired || phase.checking() => next.stop = true,
            (_, StreamEnded) => {
                self.stop_needed = false;
                if phase != Phase::Retired && !phase.checking() {
                    self.remember(Fault::Native, &mut next);
                    self.request_stop(Fault::Native, &mut next);
                }
            }
            _ if !phase.capturing() => {}
            (Phase::Launching, Launch) => {
                self.phase = Phase::Binding;
                next.job = Job::BindDirectory;
            }
            (Phase::Binding, Directory) => {
                self.phase = Phase::AwaitingControls;
                next.job = Job::AwaitControls;
            }
            (Phase::AwaitingControls, Controls) => {
                self.phase = Phase::Constructing;
                next.job = Job::Construct;
            }
            (Phase::Constructing, Constructed) => {
                self.phase = Phase::Starting;
                next.job = Job::Start;
            }
            (Phase::Starting, Started) => {
                self.phase = Phase::Recording;
                next.job = Job::Monitor;
            }
            (Phase::StopPending, Started) => {
                self.phase = Phase::Stopping;
                next.stop = true;
            }
            (_, SetupFailed) if !phase.checking() && !data.writer => {
                next.job = Job::Deliver(Outcome::RetrySetup);
            }
            (_, SetupFailed) => self.finish(Fault::Setup, data.writer, &mut next),
            (_, Stop) => self.request_stop(Fault::None, &mut next),
            (_, TargetLost) => self.request_stop(Fault::Native, &mut next),
            (Phase::Stopping, StopFailed) => self.remember(Fault::Native, &mut next),
            (_, WriterFailed) => self.finish(Fault::Native, data.writer, &mut next),
            (_, WriterFinished) => self.finish(Fault::None, data.writer, &mut next),
            (_, StartupDeadline) if phase.preparing() => {
                self.request_stop(Fault::StartupDeadline, &mut next)
            }
            (Phase::Recording, StartupDeadline) if !data.writer => {
                self.request_stop(Fault::WriterDeadline, &mut next)
            }
            (Phase::StopPending | Phase::Stopping, FinishDeadline) => {
                self.finish(Fault::FinishDeadline, data.writer, &mut next)
            }
            (Phase::Recording, Sample) => self.sample(data, &mut next),
            (_, PinsReady) => self.updating_pins = false,
            // Only a verified movie enters registration. Acknowledge exactly once.
            (Phase::Reviewing, Playable) => {
                self.phase = Phase::Registering { sound: data.sound };
                next.job = Job::Register;
            }
            (Phase::Reviewing, Missing | Unverified) => {
                self.phase = Phase::Delivered;
                next.job = Job::Deliver(
                    if signal == Missing && data.retry && self.fault == Fault::Setup {
                        Outcome::RetrySetup
                    } else {
                        Outcome::Unverified
                    },
                );
            }
            (Phase::Registering { sound }, Registered | Changed | Rejected) => {
                self.phase = Phase::Delivered;
                next.job = Job::Deliver(match signal {
                    Changed => Outcome::Replaced,
                    Rejected => Outcome::NotRegistered,
                    _ if self.fault != Fault::None => Outcome::Partial,
                    _ if sound => Outcome::SoundWarning,
                    _ => Outcome::Saved,
                });
            }
            _ => {}
        }
        next.stop &= self.stop_needed;
        self.stop_needed &= !next.stop;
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
        // The device adapter uses these fixed numeric codes.
        for (code, event) in [
            (3, Constructed),
            (4, Started),
            (7, TargetLost),
            (8, StreamEnded),
            (9, StopFailed),
            (10, WriterFailed),
            (11, WriterFinished),
            (15, PinsReady),
            (18, Unverified),
        ] {
            assert_eq!(Signal::from_device(code), Some(event));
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
        assert_eq!(receipt.job, Job::Deliver(Outcome::Saved));
        assert_eq!(take.run(Registered, ev).job, Job::Idle);
        take.phase = Phase::Retired;
        assert!(take.run(Started, ev).stop);
        assert!(!take.run(Started, ev).stop);
    }
    #[test]
    fn timeouts_cannot_register_files_the_writer_did_not_create() {
        let mut take = Session::new(false);
        take.begin(Default::default());
        let ev = Evidence::default();
        take.run(Launch, ev);
        assert_eq!(
            take.run(StartupDeadline, ev).job,
            Job::Deliver(Outcome::Cancelled)
        );
        assert_eq!(take.run(Directory, ev).job, Job::Idle);
        let mut take = ready();
        assert_eq!(take.run(Started, ev).job, Job::Monitor);
        let result = take.run(StartupDeadline, ev);
        assert!(result.stop);
        assert_eq!(result.fault, Fault::WriterDeadline);
        let warning = take.run(FinishDeadline, ev);
        assert_eq!(warning.fault, Fault::WriterDeadline);
        assert_eq!(warning.job, Job::Deliver(Outcome::NoWriter));
        assert_eq!(take.run(Playable, ev).job, Job::Idle);
    }
    #[test]
    fn only_a_missing_setup_output_can_retry_after_writer_confirmation() {
        for (failure, review, retry, outcome) in [
            (SetupFailed, Missing, true, Outcome::RetrySetup),
            (SetupFailed, Missing, false, Outcome::Unverified),
            (SetupFailed, Unverified, true, Outcome::Unverified),
            (WriterFailed, Missing, true, Outcome::Unverified),
        ] {
            let mut take = ready();
            let data = Evidence {
                writer: true,
                retry,
                ..Default::default()
            };
            assert_eq!(take.run(failure, data).job, Job::Review);
            assert_eq!(take.run(review, data).job, Job::Deliver(outcome));
            assert_eq!(take.run(Playable, data).job, Job::Idle);
        }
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
        assert!(tick.enable_snapshot && tick.update_pins && tick.refresh());
        let second = take.run(Sample, ev);
        assert_eq!(second.job, Job::Poll);
        assert!(!second.update_pins && !second.enable_snapshot && !second.refresh());
        let stop = take.run(StreamEnded, ev);
        assert!(stop.remember && !stop.stop);
        let finish = take.run(FinishDeadline, ev);
        assert_eq!(finish.fault, Fault::Native);
        assert_eq!(finish.job, Job::Review);
        assert_eq!(take.run(Playable, ev).job, Job::Register);
        assert_eq!(take.run(Changed, ev).job, Job::Deliver(Outcome::Replaced));
    }
}
