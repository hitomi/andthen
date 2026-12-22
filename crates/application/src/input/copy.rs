//! A provider may clear the clipboard before the payload is ready. Once a
//! candidate generation exists, neither a later copy nor a permission change
//! may authorize the pending command to record or present unrelated data.
use andthen_core::input::clipboard::{Effect, Observer};

#[derive(Default)]
#[repr(C)]
pub struct CopyJob {
    pub epoch: u64,
    generation: i64,
    attempts: u32,
    phase: u32,
    pub record: bool,
}

#[derive(Default, Clone, Copy)]
#[repr(C)]
pub struct Sample {
    pub count: i64,
    pub focused: bool,
    pub empty: bool,
    pub source_matches: bool,
    pub allowed: bool,
}

#[derive(PartialEq, Eq, Debug, Clone, Copy)]
#[repr(i32)]
pub enum Action {
    Wait,
    Markers,
    Content,
    Verify,
    Record,
    Present,
    Reject,
    Lost,
    Incomplete,
    Timeout,
}

#[repr(C)]
pub struct Transition {
    pub action: Action,
    pub delay_millis: u32,
}

const DISPATCHED: u32 = 0;
const TICK: u32 = 1;
const MARKERS: u32 = 2;
const CONTENT: u32 = 3;
const VERIFY: u32 = 4;
const COMPLETE: u32 = 5;
const MAX_POLLS: u32 = 30;

impl CopyJob {
    pub(super) fn begin(epoch: u64, record: bool) -> Self {
        Self {
            epoch,
            record,
            ..Self::default()
        }
    }
    fn decide(&mut self, board: &mut Observer, s: Sample) -> Action {
        use Action::*;
        match self.phase {
            DISPATCHED => match board.sample_copy(s.count) {
                Effect::LostFocus => Lost,
                Effect::Reject => Reject,
                _ => Wait,
            },
            TICK => {
                if !s.focused || !board.active_copy() {
                    return Lost;
                }
                self.attempts += 1;
                match board.sample_copy(s.count) {
                    Effect::Read => {
                        self.generation = s.count;
                        Markers
                    }
                    Effect::Ignore if self.attempts == MAX_POLLS => Timeout,
                    Effect::Ignore => Wait,
                    Effect::LostFocus => Lost,
                    _ => Reject,
                }
            }
            MARKERS if !board.active_copy() => Lost,
            MARKERS if s.count != self.generation => Reject,
            MARKERS if s.empty => {
                if self.attempts == MAX_POLLS {
                    Incomplete
                } else {
                    Wait
                }
            }
            MARKERS if s.source_matches => Content,
            CONTENT if s.count == self.generation => Verify,
            VERIFY if !s.focused || !board.active_copy() => Lost,
            VERIFY if s.count == self.generation => {
                if self.record && board.recording_epoch() == self.epoch && s.allowed {
                    Record
                } else {
                    Present
                }
            }
            _ => Reject,
        }
    }
    pub fn advance(&mut self, board: &mut Observer, s: Sample) -> Transition {
        let action = self.decide(board, s);
        self.phase = match action {
            Action::Wait => TICK,
            Action::Markers => MARKERS,
            Action::Content => CONTENT,
            Action::Verify => VERIFY,
            _ => COMPLETE,
        };
        Transition {
            action,
            delay_millis: if action == Action::Wait { 25 } else { 0 },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use andthen_core::input::clipboard::andthen_board_transition;
    fn active() -> Observer {
        andthen_board_transition(Observer::new(1), 6, 1, false).state
    }
    fn sample(count: i64) -> Sample {
        Sample {
            count,
            focused: true,
            empty: false,
            source_matches: true,
            allowed: true,
        }
    }
    #[test]
    fn delayed_same_generation_is_allowed_but_new_owner_and_eligibility_are_rechecked() {
        for (count, allowed, expected) in [
            (2, true, Action::Record),
            (2, false, Action::Present),
            (3, true, Action::Reject),
        ] {
            let mut job = CopyJob {
                record: true,
                ..CopyJob::default()
            };
            let mut board = active();
            let mut step = |event| job.advance(&mut board, event).action;
            assert_eq!(step(sample(1)), Action::Wait);
            assert_eq!(step(sample(2)), Action::Markers);
            assert_eq!(
                step(Sample {
                    empty: true,
                    ..sample(2)
                }),
                Action::Wait
            );
            assert_eq!(step(sample(2)), Action::Markers);
            assert_eq!(step(sample(2)), Action::Content);
            assert_eq!(step(sample(2)), Action::Verify);
            assert_eq!(
                step(Sample {
                    allowed,
                    ..sample(count)
                }),
                expected
            );
            assert_eq!(step(sample(2)), Action::Reject);
        }
    }
    #[test]
    fn explicit_source_conflict_or_recording_transition_cannot_record() {
        for matches in [false, true] {
            let mut job = CopyJob {
                epoch: 1,
                record: true,
                ..CopyJob::default()
            };
            let mut board = active();
            let mut step = |event| job.advance(&mut board, event).action;
            assert_eq!(step(sample(1)), Action::Wait);
            assert_eq!(step(sample(2)), Action::Markers);
            let action = step(Sample {
                source_matches: matches,
                ..sample(2)
            });
            if !matches {
                assert_eq!(action, Action::Reject);
                continue;
            }
            assert_eq!(action, Action::Content);
            assert_eq!(step(sample(2)), Action::Verify);
            assert_eq!(step(sample(2)), Action::Present);
        }
    }
    #[test]
    fn unchanged_and_empty_boards_time_out_differently() {
        for count in [1, 2] {
            let mut job = CopyJob::default();
            let mut board = active();
            let mut step = |event| job.advance(&mut board, event).action;
            let mut action = step(sample(1));
            for _ in 0..MAX_POLLS {
                assert_eq!(action, Action::Wait);
                action = step(sample(count));
                if action == Action::Markers {
                    action = step(Sample {
                        empty: true,
                        ..sample(count)
                    });
                }
            }
            assert_eq!(
                action,
                if count == 1 {
                    Action::Timeout
                } else {
                    Action::Incomplete
                }
            );
        }
    }
}
