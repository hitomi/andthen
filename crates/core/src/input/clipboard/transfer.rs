//! The clipboard has a single writer, while surfaces and their async callbacks
//! can overlap. The adapter owns native targets and resolves data only after
//! authorization. No URLs, task handles or clipboard bytes cross this boundary.
use super::control::{Delivery, Entry};
use crate::input::{CYCLE, HISTORY, QUICK};

use std::cell::Cell;

const SPECIAL: i32 = 6;

#[derive(Clone, Copy, PartialEq)]
enum Owner {
    Panel(i32),
    Queue,
    Cancelled,
}

/// Only one paste may be in flight. Closing its panel cancels the first
/// delivery while subsequent steps belong to the independent queue.
#[derive(Default)]
pub struct Transfer {
    ticket: Cell<u64>,
    owner: Cell<Option<Owner>>,
}
impl Transfer {
    pub fn ticket(&self) -> u64 {
        self.ticket.get()
    }
    pub fn busy(&self) -> bool {
        self.owner.get().is_some()
    }
    pub fn begin(&self, mode: i32, queued: bool) -> Option<u64> {
        if self.busy() || (!queued && !matches!(mode, QUICK | CYCLE | HISTORY)) {
            return None;
        }
        let ticket = self.ticket.get().wrapping_add(1).max(1);
        self.ticket.set(ticket);
        self.owner.set(Some(if queued {
            Owner::Queue
        } else {
            Owner::Panel(mode)
        }));
        Some(ticket)
    }
    pub fn invalidate_panel(&self) {
        if matches!(self.owner.get(), Some(Owner::Panel(_))) {
            self.owner.set(Some(Owner::Cancelled));
        }
    }
    pub fn current(&self, ticket: u64, mode: i32, queued: bool) -> bool {
        self.ticket.get() == ticket
            && self.owner.get()
                == Some(if queued {
                    Owner::Queue
                } else {
                    Owner::Panel(mode)
                })
    }
    pub fn finish(&self, ticket: u64) {
        if self.ticket.get() == ticket {
            self.owner.set(None);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    Close,
    Access,
    Detach,
    Report,
}
pub fn failure(mode: i32, current: bool, permission: bool) -> Effect {
    if mode == CYCLE || mode == QUICK && !current {
        Effect::Close
    } else if permission {
        Effect::Access
    } else if !current {
        Effect::Detach
    } else {
        Effect::Report
    }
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
        let state = Transfer::default();
        let ticket = state.begin(QUICK, false).unwrap();
        state.invalidate_panel();
        assert!(!state.current(ticket, QUICK, false));
        assert!(state.begin(QUICK, false).is_none());
        state.finish(ticket);
        let current = state.begin(QUICK, false).unwrap();
        state.finish(ticket);
        assert!(state.current(current, QUICK, false));
        assert!(!state.current(current, HISTORY, false));
    }

    #[test]
    fn detached_targets_never_fall_back_to_an_unrelated_app() {
        assert_eq!(failure(QUICK, false, false), Effect::Close);
        assert_eq!(failure(CYCLE, false, false), Effect::Close);
        assert_eq!(failure(HISTORY, false, false), Effect::Detach);
        assert_eq!(failure(HISTORY, false, true), Effect::Access);
        let link = andthen_open_history(QUICK, false, true, true, false);
        assert_eq!(link.target, Target::None);
        assert!(!link.wait_for_copy);
        let special = andthen_open_history(SPECIAL, true, false, false, true);
        assert!(special.from_special && special.wait_for_copy);
    }

    #[test]
    fn delayed_queue_step_requires_the_same_sequence_even_after_menu_close() {
        let state = Transfer::default();
        let ticket = state.begin(0, true).unwrap();
        state.invalidate_panel();
        assert!(state.current(ticket, HISTORY, true));
        assert!(!state.current(ticket, HISTORY, false));
        state.finish(ticket);
        assert!(!state.current(ticket, HISTORY, true));
    }
}
