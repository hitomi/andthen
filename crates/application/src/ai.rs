//! AI request assembly, media preparation and durable response streaming.
pub(crate) mod actions;
pub mod archive;
pub mod chat;
pub mod composer;
pub mod delivery;
pub mod directory;
pub mod http;
#[cfg(test)]
pub mod lifecycle;
pub mod presenter;
mod run;
pub mod runner;
mod selection;
pub mod service;
pub mod session;
pub mod submission;
pub mod transport;
use andthen_core::intelligence::{Phase, StreamEvent, Timeline, TurnId};
use std::cell::{Cell, RefCell};

use run::{Op, Receipt};

struct Stream {
    turn: TurnId,
    timeline: RefCell<Timeline>,
    transcript: chat::History,
    finished: Cell<bool>,
    writing: Cell<bool>,
}

impl Stream {
    pub fn new(turn: TurnId, now: f64) -> Self {
        Self {
            turn,
            timeline: RefCell::new(Timeline::new(turn, now)),
            transcript: chat::History::default(),
            finished: Cell::new(false),
            writing: Cell::new(false),
        }
    }

    fn written(&self, turn: TurnId) -> bool {
        self.turn == turn && !self.finished.get() && self.writing.replace(false)
    }

    fn drive(
        &self,
        turn: TurnId,
        event: StreamEvent,
        input: &str,
        now: f64,
        mut port: impl FnMut(Op, &str) -> Receipt,
    ) {
        use Op::*;
        if self.finished.get() || turn != self.turn {
            return;
        }
        if event == StreamEvent::Checkpoint {
            // A synchronous manual save supersedes the queued progress write.
            self.writing.set(false);
            self.timeline.borrow_mut().update(turn, event, "", now);
            return;
        }
        let (status, delta) = {
            let mut timeline = self.timeline.borrow_mut();
            let update = timeline.update(turn, event, input, now);
            if update.phase == Phase::Rejected {
                return;
            }
            (update, timeline.take_frame())
        };
        // Publish before reentering the host. The terminal chunk is part of
        // the same answer that checkpoints and the floating tip will read.
        if !delta.is_empty() {
            self.transcript.access().append(turn, &delta);
        }
        // No borrow of the timeline is kept across a platform callback.
        if status.phase == Phase::Running {
            if !delta.is_empty() && (!port(Append, &delta).current || self.finished.get()) {
                return;
            }
            if status.delay_ms > 0 {
                port(Schedule(status.delay_ms), "");
            } else if status.checkpoint && !self.writing.replace(true) {
                let write = port(Progress, "");
                if write.current && write.ok && !self.finished.get() {
                    self.timeline
                        .borrow_mut()
                        .update(turn, StreamEvent::Checkpoint, "", now);
                } else {
                    self.writing.set(false);
                }
            }
            return;
        }
        // Claim before publishing any state. A nested stop or a late network
        // terminal callback cannot produce a second write or notification.
        self.finished.set(true);
        self.writing.set(false);
        let claim = port(Claim, "");
        if !claim.current || !claim.ok {
            return;
        }
        if !port(Finalize(status.phase), &delta).current {
            return;
        }
        let write = port(Write, "");
        if !write.current {
            return;
        }
        let published = port(if write.ok { Saved } else { Unsaved }, "");
        if !published.current {
            return;
        }
        let notify = status.phase == Phase::Complete && !published.tip;
        if notify {
            port(Notify, "");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Op::*;
    use StreamEvent::{Complete, Delta, Fail, Stop, Tick};
    const ID: TurnId = TurnId { bytes: [1; 16] };
    const OTHER: TurnId = TurnId { bytes: [2; 16] };
    const OK: Receipt = Receipt {
        revision: 0,
        current: true,
        ok: true,
        tip: false,
    };

    fn events(stream: &Stream, event: StreamEvent, text: &str, now: f64) -> Vec<Op> {
        let mut out = Vec::new();
        stream.drive(ID, event, text, now, |effect, _| {
            out.push(effect);
            OK
        });
        out
    }

    #[test]
    fn final_buffer_is_saved_before_notification_and_only_once() {
        let stream = Stream::new(ID, 0.);
        assert_eq!(events(&stream, Delta, "山", 0.), [Append, Schedule(32)]);
        assert!(events(&stream, Delta, "\0川\ne\u{301}", 0.).is_empty());
        let mut trace = Vec::new();
        stream.drive(ID, Complete, "", 0.01, |effect, delta| {
            trace.push(effect);
            if let Finalize(value) = effect {
                assert_eq!(value, Phase::Complete);
                assert_eq!(delta, "\0川\ne\u{301}");
                // A stop during publication cannot supersede the committed result.
                assert!(events(&stream, Stop, "", 0.02).is_empty());
            }
            OK
        });
        assert_eq!(
            trace,
            [Claim, Finalize(Phase::Complete), Write, Saved, Notify]
        );
        for event in [Delta, Tick, Complete, Stop, Fail] {
            assert!(events(&stream, event, "ignored", 1.).is_empty());
        }
    }

    #[test]
    fn checkpoints_coalesce_and_tardy_writes_cannot_undo_stop() {
        let stream = Stream::new(ID, 0.);
        assert_eq!(events(&stream, Delta, "a", 1.), [Append, Schedule(32)]);
        assert!(events(&stream, Tick, "", 2.).is_empty());
        assert_eq!(events(&stream, Delta, "b", 4.), [Schedule(32)]);
        assert_eq!(events(&stream, Tick, "", 4.1), [Append, Progress]);
        assert_eq!(events(&stream, Tick, "", 10.), []);
        assert!(stream.written(ID));
        assert!(!stream.written(ID));
        assert_eq!(events(&stream, Tick, "", 10.2), [Progress]);
        assert_eq!(
            events(&stream, Stop, "", 10.3),
            [Claim, Finalize(Phase::Stopped), Write, Saved]
        );
        assert!(!stream.written(ID));
    }

    #[test]
    fn failed_save_is_retryable_and_tip_or_empty_reply_stays_quiet() {
        for (event, text, phase) in [
            (Complete, " \t\n", Phase::Empty),
            (Complete, "ok", Phase::Complete),
            (Stop, "", Phase::Stopped),
            (Fail, "partial", Phase::Failed),
        ] {
            let stream = Stream::new(ID, 0.);
            events(&stream, Delta, text, 0.);
            let mut trace = Vec::new();
            stream.drive(ID, event, "", 1., |effect, _| {
                trace.push(effect);
                if let Finalize(value) = effect {
                    assert_eq!(value, phase);
                }
                Receipt {
                    ok: effect != Write,
                    tip: phase == Phase::Complete,
                    ..OK
                }
            });
            assert_eq!(trace, [Claim, Finalize(phase), Write, Unsaved]);
        }
    }

    #[test]
    fn no_host_borrow_crosses_reentrant_fragment_callbacks() {
        let stream = Stream::new(ID, 0.);
        stream.drive(OTHER, Delta, "wrong", 0., |_, _| unreachable!());
        stream.drive(ID, Delta, "first", 0., |effect, delta| {
            assert_eq!(effect, Append);
            assert_eq!(
                events(&stream, Stop, "", 0.1),
                [Claim, Finalize(Phase::Stopped), Write, Saved]
            );
            assert_eq!(delta, "first");
            OK
        });
    }
}
