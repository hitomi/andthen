//! A history handoff tracks a specific copy event across deduplication.
//! The host may refresh repeatedly before the storage write is visible.
pub mod browser;
use andthen_core::input::{
    andthen_input_step,
    clipboard::control::{Choice, Refresh, history_refresh},
};

const HISTORY: i32 = 2;
const CYCLE: i32 = 3;
const RESET: i32 = 0;
const OPEN: i32 = 1;
const INDEXED: i32 = 2;
const SETTLED: i32 = 3;
const REFRESH: i32 = 4;
const STEP: i32 = 5;
const LOADED: i32 = 6;

#[derive(Default)]
#[repr(C)]
pub struct Focus {
    pub ticket: u64,
    pub event: [u8; 16],
    pub waiting: bool,
    pub blocked: bool,
}

#[derive(Default, Clone, Copy)]
#[repr(C)]
pub struct Input {
    pub ticket: u64,
    pub delta: i64,
    pub count: usize,
    pub index: usize,
    pub event: [u8; 16],
    pub op: i32,
    pub mode: i32,
    pub pending: bool,
    pub selected: bool,
    pub present: bool,
    pub preserve: bool,
    pub deleted: bool,
    pub previous: bool,
    pub more: bool,
}

#[derive(PartialEq, Eq, Debug)]
#[repr(i32)]
pub enum Action {
    Hold,
    Load,
    First,
    Reselect,
    Close,
    Adopt,
    Missing,
    Select,
    Previous,
    Next,
}

#[repr(C)]
pub struct Decision {
    pub index: usize,
    pub action: Action,
}

impl Focus {
    fn reset(&mut self) {
        *self = Self {
            ticket: self.ticket.wrapping_add(1).max(1),
            ..Self::default()
        };
    }

    pub fn advance(&mut self, input: Input) -> Decision {
        use Action::*;
        let mut index = 0;
        let action = match input.op {
            RESET => {
                self.reset();
                Hold
            }
            OPEN => {
                let preserve_block = self.blocked && !input.pending && !input.selected;
                self.reset();
                self.blocked = preserve_block;
                if input.pending {
                    self.event = input.event;
                    self.waiting = true;
                }
                Hold
            }
            INDEXED | SETTLED
                if input.mode == HISTORY
                    && self.waiting
                    && self.ticket == input.ticket
                    && self.event == input.event =>
            {
                self.reset();
                if input.op == INDEXED {
                    Adopt
                } else {
                    self.blocked = true;
                    Missing
                }
            }
            REFRESH => match history_refresh(Refresh {
                mode: input.mode,
                pending: self.waiting,
                blocked: self.blocked,
                selected: input.selected,
                present: input.present,
                preserve: input.preserve,
                deleted: input.deleted,
            }) {
                Choice::Hold => Hold,
                Choice::Load => Load,
                Choice::First => First,
                Choice::RequireClick => {
                    self.reset();
                    self.blocked = true;
                    Reselect
                }
                Choice::Close => Close,
            },
            STEP if self.waiting || self.blocked => {
                self.reset();
                if input.count == 0 {
                    Hold
                } else {
                    if input.delta <= 0 {
                        index = input.count - 1;
                    }
                    Select
                }
            }
            STEP if input.previous && input.present && input.index == 0 && input.delta < 0 => {
                Previous
            }
            STEP if input.more
                && input.present
                && input.index.checked_add(1) == Some(input.count)
                && input.delta > 0 =>
            {
                Next
            }
            STEP | LOADED if input.count > 0 => {
                index = andthen_input_step(
                    input.count,
                    if input.present { input.index } else { 0 },
                    input.delta,
                    input.mode == CYCLE,
                    false,
                )
                .index;
                if index < input.count { Select } else { Hold }
            }
            _ => Hold,
        };
        Decision { index, action }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_writes_cannot_resolve_reopened_history_or_replace_missing_copies() {
        let mut state = Focus::default();
        let open = Input {
            op: OPEN,
            mode: HISTORY,
            pending: true,
            event: [9; 16],
            ..Input::default()
        };
        state.advance(open);
        let old = Input {
            op: INDEXED,
            ticket: state.ticket,
            ..open
        };
        state.advance(open);
        assert_eq!(state.advance(old).action, Action::Hold);
        let done = Input {
            op: SETTLED,
            ticket: state.ticket,
            ..open
        };
        assert_eq!(state.advance(done).action, Action::Missing);
        assert_eq!(
            state
                .advance(Input {
                    op: REFRESH,
                    ..open
                })
                .action,
            Action::Hold
        );
        assert!(state.blocked);
        let decision = state.advance(Input {
            op: STEP,
            count: 3,
            delta: -1,
            ..open
        });
        assert_eq!((decision.action, decision.index), (Action::Select, 2));
        assert!(!state.blocked);
    }
    #[test]
    fn loading_more_is_one_round_trip_and_recomputes_visible_indices() {
        let mut state = Focus::default();
        let input = Input {
            op: STEP,
            mode: HISTORY,
            present: true,
            count: 4,
            index: 0,
            previous: true,
            delta: -1,
            ..Input::default()
        };
        assert_eq!(state.advance(input).action, Action::Previous);
        let decision = state.advance(Input {
            op: LOADED,
            index: 6,
            count: 10,
            ..input
        });
        assert_eq!((decision.action, decision.index), (Action::Select, 5));
    }
}
