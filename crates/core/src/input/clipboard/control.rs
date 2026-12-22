//! Input presentation lifetimes. The adapter retains pasteboard payloads and
//! target handles. Only opaque IDs and event metadata enter these reducers.
use crate::input::{CYCLE, HISTORY, PickAction, QUICK, pick_range};
use std::collections::HashSet;

const NONE: i32 = 0;
const SELECTION: i32 = 5;
const SPECIAL: i32 = 6;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Gesture {
    pub press: u32,
    pub mode: i32,
    pub event: i32,
    pub key: u16,
    pub enabled: bool,
    pub copying: bool,
    pub marked: bool,
    pub repeating: bool,
    pub escape: bool,
    pub dedicated: bool,
    pub selects: bool,
}

#[repr(C)]
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Response {
    pub press: u32,
    pub cancel: bool,
    pub close: bool,
    pub probe: bool,
}

const LEFT_DOWN: i32 = 1;
const LEFT_UP: i32 = 2;
const RIGHT_DOWN: i32 = 3;
const WHEEL: i32 = 4;
const DOWN: i32 = 5;
const UP: i32 = 6;
const MOUSE: u32 = 65537;

/// Mouse clicks in an IME candidate view must not displace the destination.
/// A key repeat can prolong a press but cannot invent a new one after cancel.
pub fn andthen_gesture(g: Gesture) -> Response {
    let bubble = matches!(g.mode, SELECTION | SPECIAL);
    let enabled = g.enabled && !g.copying && (bubble || g.mode == NONE);
    let key = u32::from(g.key) + 1;
    let mut result = Response {
        press: g.press,
        ..Default::default()
    };
    match g.event {
        LEFT_DOWN if g.marked => (),
        LEFT_DOWN | RIGHT_DOWN => {
            result.close = true;
            result.press = if g.event == LEFT_DOWN && enabled {
                MOUSE
            } else {
                0
            };
        }
        WHEEL => {
            result.cancel = true;
            result.close = bubble;
            result.press = 0;
        }
        DOWN => {
            result.cancel = true;
            if g.escape {
                result.close = true;
                result.press = 0;
            } else if !(g.mode == SELECTION && g.dedicated) {
                result.close = bubble;
                result.press = if g.repeating {
                    if g.press == key && !bubble { key } else { 0 }
                } else if enabled && g.selects {
                    key
                } else {
                    0
                };
            }
        }
        UP | LEFT_UP if g.press == if g.event == LEFT_UP { MOUSE } else { key } => {
            result.press = 0;
            result.probe = enabled;
        }
        _ => (),
    }
    result
}

#[repr(i32)]
pub enum Destination {
    Keep,
    Close,
    Detach,
    Permission,
}

pub fn andthen_revalidate(
    mode: i32,
    current: bool,
    selection_matches: bool,
    denied: bool,
) -> Destination {
    match mode {
        SELECTION if !selection_matches => Destination::Close,
        QUICK | SELECTION | SPECIAL | CYCLE if !current => Destination::Close,
        HISTORY if !current && denied => Destination::Permission,
        HISTORY if !current => Destination::Detach,
        _ => Destination::Keep,
    }
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Refresh {
    pub mode: i32,
    pub pending: bool,
    pub blocked: bool,
    pub selected: bool,
    pub present: bool,
    pub preserve: bool,
    pub deleted: bool,
}

#[repr(i32)]
pub enum Choice {
    Hold,
    Load,
    First,
    RequireClick,
    Close,
}

/// Never substitute a pinned item for an exact event still being indexed or
/// for a quick selection deleted while moving into history.
pub fn history_refresh(r: Refresh) -> Choice {
    if r.selected && (r.deleted || (r.mode == HISTORY && r.preserve && !r.present)) {
        if r.mode == CYCLE {
            Choice::Close
        } else {
            Choice::RequireClick
        }
    } else if r.pending || r.blocked {
        Choice::Hold
    } else if r.present {
        Choice::Load
    } else {
        Choice::First
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(C)]
pub struct Entry {
    pub id: [u8; 16],
    pub event: [u8; 16],
    pub version: i64,
    pub has_event: bool,
    pub plain: bool,
    pub original: bool,
}

#[repr(C)]
pub struct QueueOperation {
    pub operation: i32,
    pub source: usize,
    pub target: usize,
    pub shift: bool,
    pub command: bool,
    pub multiple: bool,
}

impl QueueOperation {
    /// Returned offsets address the concatenation of frozen entries and
    /// visible rows. Keep original copy IDs and formats across page changes.
    pub fn apply(self, queue: &[Entry], rows: &[Entry]) -> Option<Vec<usize>> {
        let mut result: Vec<_> = (0..queue.len()).collect();
        match self.operation {
            0 => {
                let pick = pick_range(
                    rows.len(),
                    self.source,
                    self.target,
                    self.shift,
                    self.command,
                    self.multiple,
                );
                match pick.action {
                    PickAction::Only => return None,
                    PickAction::Range => {
                        let mut seen: HashSet<_> = queue.iter().map(|e| e.id).collect();
                        for (i, row) in rows.iter().enumerate().take(pick.end).skip(pick.start) {
                            if seen.insert(row.id) {
                                result.push(queue.len() + i)
                            }
                        }
                    }
                    PickAction::Toggle => {
                        if !self.multiple && self.source < rows.len() {
                            result.push(queue.len() + self.source)
                        }
                        let id = rows[self.target].id;
                        if let Some(i) = result.iter().position(|&i| {
                            if i < queue.len() {
                                queue[i].id == id
                            } else {
                                rows[i - queue.len()].id == id
                            }
                        }) {
                            result.remove(i);
                        } else {
                            result.push(queue.len() + self.target)
                        }
                    }
                }
            }
            1 if self.source < queue.len()
                && self.target < queue.len()
                && self.source != self.target =>
            {
                let item = result.remove(self.source);
                result.insert(self.target, item);
            }
            2 if self.source < queue.len() => {
                result.remove(self.source);
            }
            _ => return None,
        }
        Some(result)
    }
}

#[repr(C)]
pub struct Delivery {
    pub mode: i32,
    pub queued: bool,
    pub busy: bool,
    pub deleting: bool,
    pub has_target: bool,
}

pub fn authorize_paste(d: Delivery, requested: &[Entry], live: &[Entry]) -> bool {
    if !d.has_target
        || d.busy
        || d.deleting
        || requested.is_empty()
        || !matches!(d.mode, HISTORY | QUICK | CYCLE)
    {
        return false;
    }
    if d.queued {
        d.mode == HISTORY && requested == live
    } else {
        requested.len() == 1 && live.contains(&requested[0])
    }
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Peek {
    pub generation: u64,
    pub index: usize,
    pub cancelled: bool,
}

pub fn andthen_peek(state: Peek, count: usize, delta: i64, cancel: bool) -> Peek {
    if state.cancelled {
        return state;
    }
    let step = crate::input::andthen_input_step(count, state.index, delta, false, true);
    if !cancel && !step.moved {
        return state;
    }
    Peek {
        generation: state.generation.wrapping_add(1),
        index: step.index,
        cancelled: cancel,
    }
}

pub fn andthen_peek_accepts(state: Peek, generation: u64, index: usize, matching_id: bool) -> bool {
    !state.cancelled && state.generation == generation && state.index == index && matching_id
}
