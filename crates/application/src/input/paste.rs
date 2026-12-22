//! Synchronous paste transaction. The adapter holds native target and payload
//! references. No cursor is published until the exact delivery succeeds.
pub mod native;
mod session;
use andthen_core::input::clipboard::{
    control::Entry,
    history::{self, Cursor, andthen_sequence},
    transfer::Effect,
};
pub(crate) use session::Session;
pub use session::{Caption, Progress};

#[repr(C)]
pub struct Job {
    pub cursor: Cursor,
    pub count: usize,
    pub current: Entry,
    pub expected: Entry,
    pub first: bool,
    pub skip: bool,
    pub local: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Operation {
    Validate = 1,
    Resolve,
    Authorized,
    Hide,
    Write,
    Missing,
    Commit,
    Close,
    Progress,
    Failure,
    Alert,
    Access,
    Detach,
    Report,
    Restore,
    Owner,
    Pause,
}

#[repr(i32)]
#[derive(PartialEq, Eq, Debug)]
pub enum Outcome {
    Yes = 1,
    Changed,
    CopyOnly,
}

pub trait Host {
    fn call(&self, op: Operation, cursor: Cursor) -> i32;
}

impl Job {
    pub fn run(self, host: &impl Host) {
        use Operation::*;
        let transition =
            |cursor, op| andthen_sequence(cursor, op, self.count, self.current, self.expected);
        let call = |op| host.call(op, self.cursor);
        if self.skip {
            if self.first
                || self.current != self.expected
                || self.cursor.active
                || self.cursor.index >= self.count
            {
                return;
            }
            let answer = call(Missing);
            let next = if answer == Outcome::Yes as i32 {
                transition(self.cursor, history::MISSING).cursor
            } else if answer < 0 {
                transition(self.cursor, history::PAUSE).cursor
            } else {
                self.cursor
            };
            if call(Owner) == 1 {
                if answer < 0 {
                    call(Pause);
                }
                host.call(Commit, next);
                call(Progress);
            }
            return;
        }
        let prepared = transition(self.cursor, history::PREPARE);
        if !prepared.accepted {
            return;
        }
        let sent = call(Validate) == 1
            && call(Resolve) == 1
            && call(Authorized) == 1
            && (!self.first || self.local || call(Hide) == 1)
            && call(Write) == 1;
        let next = transition(
            prepared.cursor,
            if sent {
                history::WRITTEN
            } else {
                history::FAILED
            },
        )
        .cursor;
        if !self.first {
            if call(Owner) == 1 {
                if !sent {
                    call(Pause);
                }
                host.call(Commit, next);
                call(Progress);
            }
            return;
        }
        if sent {
            if call(Authorized) != 1 {
                return;
            }
            if next.index < self.count {
                host.call(Commit, next);
            }
            call(Close);
            call(Progress);
            return;
        }
        let disposition = call(Failure);
        if disposition == Effect::Close as i32 {
            call(Close);
            call(Alert);
        } else if disposition == Effect::Access as i32 {
            call(Access);
            call(Restore);
        } else if disposition == Effect::Detach as i32 || disposition == Effect::Report as i32 {
            if disposition == Effect::Detach as i32 {
                call(Detach);
            }
            call(Report);
            call(Restore);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Operation::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Spy {
        responses: Vec<(Operation, i32)>,
        steps: RefCell<Vec<Operation>>,
        committed: RefCell<Vec<Cursor>>,
    }
    impl Host for Spy {
        fn call(&self, op: Operation, cursor: Cursor) -> i32 {
            self.steps.borrow_mut().push(op);
            if op == Commit {
                self.committed.borrow_mut().push(cursor);
            }
            self.responses
                .iter()
                .find(|(k, _)| *k == op)
                .map_or(1, |(_, v)| *v)
        }
    }
    fn job() -> Job {
        let entry = Entry {
            id: [7; 16],
            event: [3; 16],
            version: 4,
            has_event: true,
            plain: false,
            original: true,
        };
        Job {
            cursor: Cursor::default(),
            count: 2,
            current: entry,
            expected: entry,
            first: true,
            skip: false,
            local: false,
        }
    }

    #[test]
    fn validate_exact_plan_then_send_once_and_resume_at_second_item() {
        let host = Spy::default();
        let mut stale = job();
        stale.expected.event = [8; 16];
        stale.run(&host);
        assert!(host.steps.borrow().is_empty());
        job().run(&host);
        assert_eq!(
            *host.steps.borrow(),
            [
                Validate, Resolve, Authorized, Hide, Write, Authorized, Commit, Close, Progress
            ]
        );
        assert_eq!(host.committed.borrow()[0].index, 1);
    }

    #[test]
    fn loss_of_ownership_cannot_write_or_reopen_ui() {
        let host = Spy {
            responses: vec![(Authorized, 0), (Failure, Effect::Ignore as i32)],
            ..Spy::default()
        };
        job().run(&host);
        assert_eq!(
            *host.steps.borrow(),
            [Validate, Resolve, Authorized, Failure]
        );
        let host = Spy {
            responses: vec![(Write, -1), (Owner, 0)],
            ..Spy::default()
        };
        Job {
            first: false,
            ..job()
        }
        .run(&host);
        assert!(host.committed.borrow().is_empty());
    }

    #[test]
    fn failed_or_ambiguous_step_never_advances_the_live_queue() {
        for (skip, result, advanced) in [
            (false, -1, false),
            (true, -1, false),
            (true, 0, false),
            (true, 1, true),
        ] {
            let host = Spy {
                responses: vec![(Write, result), (Missing, result)],
                ..Spy::default()
            };
            Job {
                first: false,
                skip,
                ..job()
            }
            .run(&host);
            let cursor = host.committed.borrow()[0];
            assert_eq!(cursor.index, usize::from(advanced));
            assert_eq!(cursor.paused, result < 0);
            assert!(!cursor.active);
        }
    }
}
