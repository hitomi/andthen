//! Foreground ownership of one take. `Active` is the only recording state machine.
//! Deadlines attach to a particular transition, never to the current toolbar.
use super::{
    Plan,
    control::Lease as Take,
    panel::{Effect, Intent, Panel},
    register::take::Finished,
    run::{Evidence, Job, Outcome, Signal, Work},
};
use crate::capture::scene::{Lease, movie::Loan};
use std::cell::{Cell, RefCell};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Exit {
    Return,
    Close,
    Retry,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Deadline {
    version: u64,
    pub delay_ms: u64,
    pub signal: Signal,
}

impl Outcome {
    pub fn exit(self) -> Exit {
        if self == Self::RetrySetup {
            Exit::Retry
        } else {
            Exit::Return
        }
    }
}

pub struct Foreground {
    pub take: Take,
    verification: RefCell<super::register::Finalization>,
    pub panel: RefCell<Option<Panel>>,
    handoff: RefCell<Option<Loan>>,
    failed: RefCell<Option<Finished>>,
    version: Cell<u64>,
}
impl Foreground {
    pub(super) fn new(take: Take, panel: Option<Panel>) -> Self {
        Self {
            take,
            verification: RefCell::default(),
            panel: RefCell::new(panel),
            handoff: RefCell::default(),
            failed: RefCell::default(),
            version: Cell::default(),
        }
    }
    pub fn retry_delay(&self) -> Option<u16> {
        self.verification.borrow_mut().retry_after()
    }
    pub fn hold_failure(&self, finished: Finished) -> Result<(), Finished> {
        if finished.retry_path().is_none() || self.failed.borrow().is_some() {
            return Err(finished);
        }
        self.disarm();
        self.failed.replace(Some(finished));
        Ok(())
    }
    pub fn recovery(&self) -> Option<(u64, String)> {
        let failed = self.failed.borrow();
        Some((
            self.version.get(),
            failed.as_ref()?.retry_path()?.to_owned(),
        ))
    }
    pub fn resolve(&self, version: u64) -> Option<Finished> {
        (version == self.version.get())
            .then(|| self.failed.take())
            .flatten()
    }
    pub fn borrow_scene(&self, loan: Loan) {
        self.handoff.replace(Some(loan));
    }
    pub fn settle(&self) -> Option<Lease> {
        self.handoff.take()?.settle()
    }
    pub fn target(&self) -> Option<crate::capture::scene::RecordingTarget> {
        self.handoff.borrow().as_ref().map(|h| h.target)
    }
    pub fn command(&self, op: Intent) -> Option<(Effect, bool)> {
        let mut panel = self.panel.borrow_mut();
        let panel = panel.as_mut()?;
        let old = panel.bitmap();
        let effect = panel.command(self.take.display(), op);
        Some((effect, panel.bitmap() != old && panel.bitmap().is_some()))
    }
    pub fn launch(&self, plan: Plan, filename: &str, en: bool) -> Option<Deadline> {
        if !self.take.begin(plan)
            || self
                .take
                .run(Signal::Launch, Evidence::default(), filename, "", 0, en)
                .job
                != Job::BindDirectory
        {
            return None;
        }
        Some(self.arm(30_000, Signal::StartupDeadline))
    }
    pub fn disarm(&self) {
        self.version.set(self.version.get().wrapping_add(1))
    }
    fn arm(&self, delay_ms: u64, signal: Signal) -> Deadline {
        self.disarm();
        Deadline {
            version: self.version.get(),
            delay_ms,
            signal,
        }
    }
    pub fn claim(&self, timer: Deadline) -> bool {
        if timer.version != self.version.get() {
            return false;
        }
        self.disarm();
        true
    }
    pub fn retire(&self) {
        self.disarm();
        self.take.retire();
    }
    pub fn advance(
        &self,
        signal: Signal,
        facts: Evidence,
        detail: &str,
        review: u8,
        en: bool,
    ) -> Work {
        let mut work = self.take.run(signal, facts, detail, "", review, en);
        if work.enable_snapshot {
            self.disarm();
            if let Some(p) = self.panel.borrow_mut().as_mut() {
                p.writer_ready()
            }
        }
        work.deadline = match work.job {
            Job::Saving => Some(self.arm(8000, Signal::FinishDeadline)),
            Job::Review => Some(self.arm(8000, Signal::Unverified)),
            _ => None,
        };
        work
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recording::control::{Display, Recorder};
    #[test]
    fn deadlines_are_consumed_once_and_bound_to_the_phase() {
        let recorder = Recorder::default();
        let lease = recorder.acquire(true).unwrap();
        let session = Foreground::new(lease, None);
        assert!(session.take.preview_pending());
        assert!(session.take.preview_ready());
        assert!(!session.take.preview_pending());
        let start = session.launch(Plan::default(), "movie.mp4", true).unwrap();
        let signal = |s, writer| {
            session.advance(
                s,
                Evidence {
                    writer,
                    ..Default::default()
                },
                "",
                0,
                true,
            )
        };
        use Signal::*;
        assert_eq!(signal(Directory, false).job, Job::AwaitControls);
        assert_eq!(signal(Controls, false).job, Job::Construct);
        assert_eq!(signal(Constructed, false).job, Job::Start);
        assert_eq!(signal(Started, false).job, Job::Monitor);
        assert_eq!(signal(Sample, true).job, Job::Clock);
        assert!(!session.claim(start));
        let stop = signal(Stop, true);
        assert!(stop.stop);
        let finish = stop.deadline.unwrap();
        let duplicate = signal(Stop, true);
        assert!(!duplicate.stop && duplicate.deadline.is_none());
        let review = signal(WriterFinished, true).deadline.unwrap();
        assert!(!session.claim(finish));
        assert!(session.claim(review));
        assert!(!session.claim(review));
        assert_eq!(
            signal(review.signal, true).job,
            Job::Deliver(Outcome::Unverified)
        );
        session.retire();
        assert_eq!(recorder.display(), Display::Idle);
        assert!(recorder.has_warning());
    }

    #[test]
    fn late_start_after_timeout_cannot_replace_a_new_recording() {
        let recorder = Recorder::default();
        let first = recorder.acquire(false).unwrap();
        let session = Foreground::new(first, None);
        let deadline = session.launch(Plan::default(), "first.mp4", true).unwrap();
        let signal = |s| session.advance(s, Evidence::default(), "", 0, true);
        assert_eq!(signal(Signal::Directory).job, Job::AwaitControls);
        assert_eq!(signal(Signal::Controls).job, Job::Construct);
        assert_eq!(signal(Signal::Constructed).job, Job::Start);
        assert!(session.claim(deadline));
        let stop = signal(deadline.signal);
        assert_eq!(stop.job, Job::Saving);
        assert!(!stop.stop);
        let finish = stop.deadline.unwrap();
        assert!(session.claim(finish));
        assert_eq!(signal(finish.signal).job, Job::Deliver(Outcome::NoWriter));
        session.retire();
        let next = recorder.acquire(true).unwrap();
        assert!(signal(Signal::Started).stop);
        assert!(!signal(Signal::Started).stop);
        assert_eq!(recorder.display(), Display::Preview);
        assert!(next.preview_ready());
    }
}
