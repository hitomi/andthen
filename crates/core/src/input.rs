//! Clipboard navigation, key arbitration, and owner-change policies.
//! Platform adapters supply focus, native event translation and payload IO.
use crate::browse::PageRange;
pub mod clipboard;
pub mod placement;
pub mod shortcuts;

const QUICK: i32 = 1;
const HISTORY: i32 = 2;
pub const CYCLE: i32 = 3;
pub const PEEK: i32 = 4;
pub const ESCAPE: i32 = 1;
pub const ENTER: i32 = 2;
pub const UP: i32 = 3;
pub const DOWN: i32 = 4;
pub const LEFT: i32 = 5;
pub const RIGHT: i32 = 6;
pub const FIND: i32 = 7;
pub const PASTE: i32 = 8;
pub const ALL: i32 = 9;
pub const EXTEND: i32 = 10;

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct Event {
    pub mode: i32,
    pub key: i32,
    pub marked: bool,
    pub repeating: bool,
    pub modified: bool,
    pub command_only: bool,
    pub matches_cycle: bool,
    pub button: bool,
    pub removing: bool,
    pub queued: bool,
    pub searching: bool,
    pub has_query: bool,
}

#[repr(i32)]
#[derive(Debug, PartialEq, Eq)]
pub enum Route {
    Pass,
    Consume,
    Close,
    CancelRemoval,
    ClearQueue,
    EndSearch,
    FocusSearch,
    PasteThrough,
    Previous,
    Next,
    Confirm,
}

pub fn andthen_input_selects_text(key: i32, command_only: bool, shift: bool) -> bool {
    match key {
        ALL => command_only,
        LEFT | RIGHT | UP | DOWN | EXTEND => shift,
        _ => false,
    }
}

pub fn andthen_input_accepts_return(e: Event) -> bool {
    e.key == ENTER && !e.marked && !e.repeating && !e.modified
}

pub fn andthen_input_route(e: Event) -> Route {
    use Route::*;
    if e.marked {
        return Pass;
    }
    if e.mode == PEEK {
        return match e.key {
            ESCAPE => Close,
            LEFT if !e.modified => Previous,
            RIGHT if !e.modified => Next,
            _ => Pass,
        };
    }
    if !matches!(e.mode, QUICK | HISTORY | CYCLE) {
        return Pass;
    }
    if e.key == ESCAPE {
        return if e.repeating {
            Consume
        } else if e.removing {
            CancelRemoval
        } else if e.queued {
            ClearQueue
        } else if e.searching || e.has_query {
            EndSearch
        } else {
            Close
        };
    }
    if e.mode == CYCLE {
        return if e.repeating || e.matches_cycle {
            Consume
        } else {
            Close
        };
    }
    if e.removing {
        return Pass;
    }
    if e.command_only && e.key == FIND {
        return if e.repeating { Consume } else { FocusSearch };
    }
    if e.mode == QUICK && !e.searching && e.command_only && e.key == PASTE {
        return if e.repeating { Consume } else { PasteThrough };
    }
    if e.modified || e.button {
        return Pass;
    }
    match e.key {
        DOWN => Next,
        UP => Previous,
        ENTER if !e.queued && andthen_input_accepts_return(e) => Confirm,
        ENTER => Consume,
        _ => Pass,
    }
}

#[repr(i32)]
#[derive(Debug, PartialEq, Eq)]
pub enum Release {
    Wait,
    Cancel,
    Paste,
}

pub fn andthen_input_release(
    finished: bool,
    registered: bool,
    held: u32,
    required: u32,
) -> Release {
    if finished || !registered {
        Release::Cancel
    } else if held & required != 0 {
        Release::Wait
    } else {
        Release::Paste
    }
}

// Keep the previously materialized range while the focus stays inside it.
// Restore old selections without reading all the payloads before them.
fn history_page(total: usize, size: usize, first: usize, end: usize, focus: usize) -> PageRange {
    let focus = if focus < total { focus } else { 0 };
    let (start, loaded) = if (first..end).contains(&focus) {
        (first, end)
    } else if focus < size {
        (0, 0)
    } else {
        (focus - size / 2, 0)
    };
    PageRange {
        start,
        end: total.min(start.saturating_add(size).max(loaded)),
    }
}

#[repr(C)]
#[derive(Debug, PartialEq, Eq)]
pub struct Step {
    pub index: usize,
    pub moved: bool,
}

pub fn andthen_input_step(
    count: usize,
    index: usize,
    delta: i64,
    cycle: bool,
    reject_overflow: bool,
) -> Step {
    if index >= count {
        return Step {
            index,
            moved: false,
        };
    }
    let next = index as i128 + delta as i128;
    let count = count as i128;
    let to = if cycle {
        next.rem_euclid(count)
    } else if reject_overflow && !(0..count).contains(&next) {
        index as i128
    } else {
        next.clamp(0, count - 1)
    } as usize;
    Step {
        index: to,
        moved: to != index,
    }
}

#[repr(i32)]
#[derive(Debug, PartialEq, Eq)]
pub enum PickAction {
    Only,
    Range,
    Toggle,
}

#[repr(C)]
pub struct Pick {
    pub action: PickAction,
    pub start: usize,
    pub end: usize,
}

fn pick_range(
    count: usize,
    previous: usize,
    selected: usize,
    shift: bool,
    command: bool,
    has_queue: bool,
) -> Pick {
    if selected < count {
        if shift && previous < count {
            return Pick {
                action: PickAction::Range,
                start: previous.min(selected),
                end: previous.max(selected) + 1,
            };
        }
        if command || has_queue {
            return Pick {
                action: PickAction::Toggle,
                start: selected,
                end: selected + 1,
            };
        }
    }
    Pick {
        action: PickAction::Only,
        start: 0,
        end: 0,
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Poll {
    pub idle: bool,
    pub changed: bool,
    pub retrying: bool,
    pub same_owner: bool,
    pub same_epoch: bool,
    pub current: bool,
    pub secure: bool,
    pub excluded: bool,
}
#[repr(i32)]
#[derive(Debug, PartialEq, Eq)]
pub enum ReadPolicy {
    Drop,
    Mark,
    Read,
}

pub fn poll(p: Poll) -> ReadPolicy {
    if !p.idle
        || !(p.changed || p.retrying)
        || (p.retrying && !p.same_owner)
        || !p.same_epoch
        || !p.current
        || p.secure
    {
        ReadPolicy::Drop
    } else if p.excluded {
        ReadPolicy::Mark
    } else {
        ReadPolicy::Read
    }
}

fn should_hint(enabled: bool, observed: bool, boundary: bool) -> bool {
    enabled && observed && !boundary
}

pub fn input_marker(bytes: &[u8]) -> bool {
    bytes.len() <= 255
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
}

#[repr(i32)]
#[derive(Debug, PartialEq, Eq)]
pub enum CopyStep {
    Wait,
    Reject,
    Read,
}

fn special_copy(changed: bool, replaced: bool, internal_write: bool) -> CopyStep {
    if !changed {
        CopyStep::Wait
    } else if replaced || internal_write {
        CopyStep::Reject
    } else {
        CopyStep::Read
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composing_and_repeat_do_not_trigger_paste() {
        let mut e = Event {
            mode: QUICK,
            key: ENTER,
            marked: true,
            ..Default::default()
        };
        assert_eq!(andthen_input_route(e), Route::Pass);
        e.marked = false;
        e.repeating = true;
        assert_eq!(andthen_input_route(e), Route::Consume);
        e.repeating = false;
        e.queued = true;
        assert_eq!(andthen_input_route(e), Route::Consume);
        e.queued = false;
        assert_eq!(andthen_input_route(e), Route::Confirm);
    }

    #[test]
    fn escape_pops_only_the_innermost_state() {
        let mut e = Event {
            mode: HISTORY,
            key: ESCAPE,
            removing: true,
            queued: true,
            has_query: true,
            ..Default::default()
        };
        assert_eq!(andthen_input_route(e), Route::CancelRemoval);
        e.removing = false;
        assert_eq!(andthen_input_route(e), Route::ClearQueue);
        e.queued = false;
        assert_eq!(andthen_input_route(e), Route::EndSearch);
        e.has_query = false;
        assert_eq!(andthen_input_route(e), Route::Close);
    }

    #[test]
    fn wrap_clip_and_reject_are_distinct_at_page_edges() {
        assert_eq!(andthen_input_step(6, 1, -3, true, false).index, 4);
        assert_eq!(andthen_input_step(6, 1, -3, false, false).index, 0);
        assert!(!andthen_input_step(6, 1, -3, false, true).moved);
        assert!(!andthen_input_step(0, 0, 1, true, false).moved);
        assert_eq!(andthen_input_step(3, 0, i64::MIN, true, false).index, 1);
        let page = history_page(900, 60, 0, 60, 890);
        assert_eq!((page.start, page.end), (860, 900));
    }

    #[test]
    fn inaccessible_or_superseded_retries_never_read_payloads() {
        let p = Poll {
            idle: true,
            changed: false,
            retrying: true,
            same_owner: true,
            same_epoch: true,
            current: true,
            secure: false,
            excluded: false,
        };
        assert_eq!(poll(p), ReadPolicy::Read);
        assert_eq!(
            poll(Poll {
                excluded: true,
                ..p
            }),
            ReadPolicy::Mark
        );
        for rejected in [
            Poll { secure: true, ..p },
            Poll {
                same_owner: false,
                ..p
            },
            Poll {
                same_epoch: false,
                ..p
            },
            Poll {
                current: false,
                ..p
            },
        ] {
            assert_eq!(poll(rejected), ReadPolicy::Drop);
        }
    }
}
