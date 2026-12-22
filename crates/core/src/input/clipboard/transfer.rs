//! The clipboard has a single writer, while surfaces and their async callbacks
//! can overlap. The adapter owns native targets and resolves data only after
//! authorization. No URLs, task handles or clipboard bytes cross this boundary.
use super::control::{Delivery, Entry};
use crate::input::{CYCLE, HISTORY, QUICK};

const NONE: i32 = 0;
const SPECIAL: i32 = 6;
const IDLE: i32 = 0;
const COPY: i32 = 1;
const PASTE: i32 = 2;
const NEXT: i32 = 3;
const INVALIDATE: i32 = 4;
const CHECK: i32 = 5;
const FAILED: i32 = 6;
const END: i32 = 7;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Transfer {
    pub generation: u64,
    pub ticket: u64,
    opened: u64,
    kind: i32,
    owner: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Event {
    pub ticket: u64,
    pub op: i32,
    pub mode: i32,
    pub deleting: bool,
    pub sequence: bool,
    pub current: bool,
    pub permission: bool,
}

#[repr(i32)]
#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    Ignore,
    Allow,
    Close,
    Access,
    Detach,
    Report,
}

#[repr(C)]
pub struct Transition {
    pub state: Transfer,
    pub effect: Effect,
}

impl Transfer {
    fn apply(&mut self, e: Event) -> Effect {
        use Effect::*;
        if e.op == INVALIDATE {
            self.generation = self.generation.wrapping_add(1);
            return Allow;
        }
        if self.kind == IDLE {
            let can_begin = match e.op {
                COPY => e.mode == NONE,
                PASTE => matches!(e.mode, QUICK | HISTORY | CYCLE) && !e.sequence,
                NEXT => e.sequence,
                _ => false,
            };
            if !can_begin || e.deleting {
                return Ignore;
            }
            self.ticket = self.ticket.wrapping_add(1).max(1);
            self.kind = e.op;
            self.owner = e.mode;
            self.opened = self.generation;
            return Allow;
        }
        if self.ticket != e.ticket {
            return Ignore;
        }
        if e.op == END {
            self.kind = IDLE;
            return Allow;
        }
        // Queue steps outlive the original menu. Their identity is the
        // sequence + current record checked by the host before each write.
        if self.kind == NEXT {
            return if e.op == CHECK && e.sequence && e.current && !e.deleting {
                Allow
            } else {
                Ignore
            };
        }
        if self.generation != self.opened || e.mode != self.owner {
            return Ignore;
        }
        match e.op {
            CHECK if e.current && !e.deleting && (self.kind == COPY || !e.sequence) => Allow,
            FAILED if self.kind == COPY => Report,
            FAILED if e.mode == CYCLE || (e.mode == QUICK && !e.current) => Close,
            FAILED if e.permission => Access,
            FAILED if !e.current => Detach,
            FAILED => Report,
            _ => Ignore,
        }
    }
}

pub fn andthen_transfer(mut state: Transfer, event: Event) -> Transition {
    let effect = state.apply(event);
    Transition { state, effect }
}

/// Plain fallback is an explicit second gesture. Recheck the exact event,
/// version and requested format before both offering it and executing it.
pub fn andthen_retry_plain(d: Delivery, requested: Entry, active: Entry, text: bool) -> bool {
    d.mode == QUICK
        && !d.queued
        && !d.busy
        && !d.deleting
        && text
        && requested.original
        && !requested.plain
        && requested == active
}

#[repr(i32)]
#[derive(Debug, PartialEq, Eq)]
pub enum Menu {
    Open,
    Focus,
    Step,
    Ignore,
}

pub fn andthen_open_quick(mode: i32, cycle: bool, same_shortcut: bool) -> Menu {
    match mode {
        CYCLE if cycle && same_shortcut => Menu::Step,
        CYCLE | QUICK | HISTORY if cycle => Menu::Ignore,
        QUICK | HISTORY => Menu::Focus,
        _ => Menu::Open,
    }
}

#[repr(i32)]
#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    Keep,
    Capture,
    None,
}

#[repr(C)]
pub struct HistoryOpen {
    pub target: Target,
    pub from_special: bool,
    pub preserve_selection: bool,
    pub wait_for_copy: bool,
}

pub fn andthen_open_history(
    mode: i32,
    keep: bool,
    focus: bool,
    explicit_copy: bool,
    special_copy: bool,
) -> HistoryOpen {
    // Library links must never borrow the last external app as a target.
    // The dedicated copy may still be waiting for its asynchronous write.
    let from_special = keep && mode == SPECIAL && !explicit_copy && special_copy;
    HistoryOpen {
        target: if keep {
            Target::Keep
        } else if focus {
            Target::None
        } else {
            Target::Capture
        },
        from_special,
        preserve_selection: keep && mode == QUICK,
        wait_for_copy: !focus && (explicit_copy || from_special),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn event(op: i32, mode: i32) -> Event {
        Event {
            op,
            mode,
            current: true,
            ..Default::default()
        }
    }

    #[test]
    fn a_plain_retry_belongs_only_to_the_failed_copy() {
        let request = Entry {
            id: [1; 16],
            event: [2; 16],
            version: 42,
            has_event: true,
            plain: false,
            original: true,
        };
        let state = || Delivery {
            mode: QUICK,
            queued: false,
            busy: false,
            deleting: false,
            has_target: true,
        };
        assert!(andthen_retry_plain(state(), request, request, true));
        assert!(!andthen_retry_plain(state(), request, request, false));
        let other = Entry {
            event: [3; 16],
            ..request
        };
        assert!(!andthen_retry_plain(state(), request, other, true));
        assert!(!andthen_retry_plain(
            Delivery {
                queued: true,
                ..state()
            },
            request,
            request,
            true
        ));
    }

    #[test]
    fn stale_close_cannot_free_or_publish_a_newer_transfer() {
        let mut state = Transfer::default();
        assert_eq!(state.apply(event(COPY, NONE)), Effect::Allow);
        let ticket = state.ticket;
        state.apply(event(INVALIDATE, NONE));
        assert_eq!(
            state.apply(Event {
                ticket,
                ..event(CHECK, NONE)
            }),
            Effect::Ignore
        );
        assert_eq!(state.apply(event(PASTE, QUICK)), Effect::Ignore);
        let end = Event {
            ticket,
            ..event(END, NONE)
        };
        assert_eq!(state.apply(end), Effect::Allow);
        assert_eq!(state.apply(event(PASTE, QUICK)), Effect::Allow);
        assert_eq!(state.apply(end), Effect::Ignore);
        assert_eq!(
            state.apply(Event {
                ticket: state.ticket,
                ..event(CHECK, QUICK)
            }),
            Effect::Allow
        );
    }

    #[test]
    fn detached_targets_never_fall_back_to_an_unrelated_app() {
        for (mode, expected) in [
            (QUICK, Effect::Close),
            (CYCLE, Effect::Close),
            (HISTORY, Effect::Detach),
        ] {
            let mut state = Transfer::default();
            state.apply(event(PASTE, mode));
            let failed = Event {
                ticket: state.ticket,
                current: false,
                ..event(FAILED, mode)
            };
            assert_eq!(state.apply(failed), expected);
            if mode == HISTORY {
                assert_eq!(
                    state.apply(Event {
                        permission: true,
                        ..failed
                    }),
                    Effect::Access
                );
            }
        }
        let link = andthen_open_history(QUICK, false, true, true, false);
        assert_eq!(link.target, Target::None);
        assert!(!link.wait_for_copy);
        let special = andthen_open_history(SPECIAL, true, false, false, true);
        assert!(special.from_special && special.wait_for_copy);
    }

    #[test]
    fn delayed_queue_step_requires_the_same_sequence_even_after_menu_close() {
        let mut state = Transfer::default();
        assert_eq!(
            state.apply(Event {
                sequence: true,
                ..event(NEXT, NONE)
            }),
            Effect::Allow
        );
        state.apply(event(INVALIDATE, NONE));
        let check = Event {
            ticket: state.ticket,
            sequence: true,
            ..event(CHECK, HISTORY)
        };
        assert_eq!(state.apply(check), Effect::Allow);
        assert_eq!(
            state.apply(Event {
                current: false,
                ..check
            }),
            Effect::Ignore
        );
        assert_eq!(
            state.apply(Event {
                deleting: true,
                ..check
            }),
            Effect::Ignore
        );
        assert_eq!(
            state.apply(Event {
                sequence: false,
                ..check
            }),
            Effect::Ignore
        );
    }
}
