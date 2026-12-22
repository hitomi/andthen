//! Frozen order and queue. The visible range advances only after a successful
//! load. Failed reads can request the same range again.
use super::control::{Entry, QueueOperation};
use crate::input::{HISTORY, QUICK, history_page};
use std::{collections::HashSet, ops::Range};

type Id = [u8; 16];
pub const RESET: i32 = 0;
pub const OPEN: i32 = 1;
pub const REFRESH: i32 = 2;
pub const NEXT: i32 = 3;
pub const BACK: i32 = 4;
pub const EXPANDED: i32 = 5;
pub const LOADED: i32 = 6;
pub const REFILL: i32 = 7;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(i32)]
pub enum Action {
    #[default]
    Done,
    Replace,
    Append,
    Prepend,
    Expand,
}

struct PageRequest {
    operation: i32,
    mode: i32,
    selected: Option<Id>,
    filtered: bool,
    empty: bool,
}

pub struct Page {
    pub range: Range<usize>,
    pub first: usize,
    pub size: usize,
    pub action: Action,
    pub previous: bool,
    pub more: bool,
}

#[derive(Default)]
struct Pages {
    history: bool,
    order: Vec<Id>,
    visible: Range<usize>,
    pending: Option<(Action, Range<usize>)>,
    size: usize,
    lazy: bool,
    fill: bool,
}

impl Pages {
    fn page(&mut self, action: Action, range: Range<usize>) -> Page {
        self.pending = matches!(action, Action::Append | Action::Prepend | Action::Replace)
            .then_some((action, range.clone()));
        Page {
            range,
            first: self.visible.start,
            size: self.size,
            action,
            previous: self.visible.start > 0,
            more: self.visible.end < self.order.len(),
        }
    }
    fn done(&mut self) -> Page {
        self.page(Action::Done, 0..0)
    }

    fn read(&mut self, forward: bool) -> Page {
        if forward && self.lazy && self.visible.end != 0 {
            return self.page(Action::Expand, 0..0);
        }
        if forward && self.visible.end < self.order.len() {
            let end = self
                .visible
                .end
                .saturating_add(self.size)
                .min(self.order.len());
            return self.page(Action::Append, self.visible.end..end);
        }
        if (!forward || self.fill) && self.visible.start > 0 {
            let start = self.visible.start.saturating_sub(self.size);
            return self.page(Action::Prepend, start..self.visible.start);
        }
        self.done()
    }

    fn apply(&mut self, request: &PageRequest, ids: &[Id], matches: &[Id]) -> Page {
        match request.operation {
            RESET => {
                *self = Self {
                    size: if request.mode == HISTORY { 60 } else { 12 },
                    ..Self::default()
                };
                self.done()
            }
            OPEN | REFRESH => {
                self.history = request.mode == HISTORY;
                self.size = if self.history { 60 } else { 12 };
                self.lazy =
                    request.operation == OPEN && request.mode == QUICK && ids.len() > self.size;
                self.order = if request.filtered {
                    let filter: HashSet<_> = matches.iter().copied().collect();
                    ids.iter()
                        .copied()
                        .filter(|id| filter.contains(id))
                        .collect()
                } else {
                    ids.to_vec()
                };
                if request.operation == OPEN {
                    self.visible = 0..0;
                }
                let focus = if let Some(selected) = request.selected {
                    self.order
                        .iter()
                        .position(|id| *id == selected)
                        .unwrap_or(0)
                } else {
                    0
                };
                let range = history_page(
                    self.order.len(),
                    self.size,
                    self.visible.start,
                    self.visible.end,
                    focus,
                );
                self.fill = true;
                self.page(Action::Replace, range.start..range.end)
            }
            NEXT | BACK | REFILL => {
                self.fill = request.operation == REFILL;
                self.read(request.operation != BACK)
            }
            EXPANDED => {
                // A slow query must extend the same WAL snapshot. Never swap
                // in a reordered live list after the menu is already visible.
                if !self.lazy || !ids.starts_with(&self.order) {
                    return self.done();
                }
                self.lazy = false;
                self.order = ids.to_vec();
                self.read(true)
            }
            LOADED => {
                let Some((action, range)) = self.pending.take() else {
                    return self.done();
                };
                match action {
                    Action::Replace => self.visible = range,
                    Action::Prepend => self.visible.start = range.start,
                    Action::Append => self.visible.end = range.end,
                    _ => return self.done(),
                }
                if request.empty {
                    self.read(action != Action::Prepend)
                } else {
                    self.done()
                }
            }
            _ => self.done(),
        }
    }
}

pub const PICK: i32 = 0;
pub const MOVE: i32 = 1;
pub const REMOVE: i32 = 2;
pub const SYNC: i32 = 3;
pub const UPDATE: i32 = 4;
pub const PREVIEW: i32 = 5;
pub const SUBMIT: i32 = 6;

#[derive(Default)]
#[repr(C)]
pub struct QueueRequest {
    pub revision: u64,
    pub source: Entry,
    pub target: Entry,
    pub operation: i32,
    pub enabled: bool,
    pub prior: bool,
    pub shift: bool,
    pub command: bool,
}
#[derive(Default)]
struct Queue {
    revision: u64,
    entries: Option<Vec<Entry>>,
}

impl Queue {
    fn update(&mut self, request: &QueueRequest, rows: &[Entry], pages: &Pages) -> bool {
        if request.revision != self.revision {
            return false;
        }
        let queue = self.entries.as_deref().unwrap_or_default();
        let index = |e: &Entry| queue.iter().position(|item| item == e);
        let next = match request.operation {
            SYNC => request.enabled.then(|| rows.to_vec()),
            PREVIEW => {
                return index(&request.source).is_some()
                    && pages.order.contains(&request.source.id);
            }
            SUBMIT => return !queue.is_empty() && queue == rows,
            UPDATE => {
                let Some(position) = index(&request.source) else {
                    return false;
                };
                if request.source.id != request.target.id {
                    return false;
                }
                let mut next = queue.to_vec();
                next[position] = request.target;
                Some(next)
            }
            PICK | MOVE | REMOVE => {
                // The full descriptor, not a position or an ID alone, binds
                // each command to the user's attribution and format choice.
                let (source, target) = if request.operation == PICK {
                    let Some(t) = rows.iter().position(|e| *e == request.target) else {
                        return false;
                    };
                    let s = if request.prior {
                        let Some(s) = rows.iter().position(|e| *e == request.source) else {
                            return false;
                        };
                        s
                    } else {
                        rows.len()
                    };
                    (s, t)
                } else {
                    let Some(s) = index(&request.source) else {
                        return false;
                    };
                    let Some(t) = index(&request.target) else {
                        return false;
                    };
                    (s, t)
                };
                let op = QueueOperation {
                    operation: request.operation,
                    source,
                    target,
                    shift: request.shift,
                    command: request.command,
                    multiple: self.entries.is_some(),
                };
                let Some(result) = op.apply(queue, rows) else {
                    return false;
                };
                Some(
                    result
                        .into_iter()
                        .map(|i| {
                            if i < queue.len() {
                                queue[i]
                            } else {
                                rows[i - queue.len()]
                            }
                        })
                        .collect(),
                )
            }
            _ => return false,
        };
        if self.entries != next {
            self.revision = self.revision.wrapping_add(1).max(1);
            self.entries = next;
        }
        true
    }
}

#[derive(Default)]
pub struct History {
    pages: Pages,
    queue: Queue,
    focus: Option<Focus>,
}

/// A loaded detail, not a list card or a caller-supplied identifier, is
/// the authority for a history edit. All timestamps here are raw SQL values.
#[derive(Clone, Copy)]
pub struct Focus {
    pub session: u64,
    pub frame: u64,
    pub id: Id,
    pub version: i64,
    pub used: f64,
    pub favorite: bool,
    pub pinned: bool,
    pub events: i64,
}
impl History {
    /// Rust clients read the proposed page by borrowing the pending range.
    /// The visible range still only advances after LOADED.
    pub fn navigate(
        &mut self,
        operation: i32,
        mode: i32,
        selected: Option<Id>,
        ids: &[Id],
        matches: Option<&[Id]>,
        empty: bool,
    ) -> (Page, &[Id]) {
        if matches!(operation, RESET | OPEN | REFRESH) {
            self.focus = None;
        }
        let input = PageRequest {
            operation,
            mode,
            selected,
            filtered: matches.is_some(),
            empty,
        };
        let page = self.pages.apply(&input, ids, matches.unwrap_or_default());
        let ids = &self.pages.order[page.range.clone()];
        (page, ids)
    }
    pub fn revise(&mut self, request: QueueRequest, rows: &[Entry]) -> bool {
        self.queue.update(&request, rows, &self.pages)
    }
    pub fn revision(&self) -> u64 {
        self.queue.revision
    }

    pub fn bind(&mut self, focus: Option<Focus>) {
        self.focus = focus.filter(|f| {
            self.pages.history
                && self
                    .pages
                    .order
                    .get(self.pages.visible.clone())
                    .is_some_and(|page| page.contains(&f.id))
        });
    }
    pub fn focus(&self, session: u64, frame: u64, revision: u64) -> Option<Focus> {
        self.focus
            .filter(|f| f.session == session && f.frame == frame && self.queue.revision == revision)
    }
    pub fn selection(&self) -> Option<&[Entry]> {
        self.queue.entries.as_deref()
    }
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Cursor {
    pub index: usize,
    pub active: bool,
    pub paused: bool,
}
#[repr(C)]
pub struct Transition {
    pub cursor: Cursor,
    pub accepted: bool,
}

pub const PREPARE: i32 = 0;
pub const WRITTEN: i32 = 1;
pub const PAUSE: i32 = 2;
pub const MISSING: i32 = 3;
const ADVANCE: i32 = 4;
pub const FAILED: i32 = 5;

/// Keep cursor state value-typed: a speculative delivery must never advance
/// the coordinator's live queue until the original target accepts the paste.
pub fn andthen_sequence(
    mut cursor: Cursor,
    op: i32,
    count: usize,
    current: Entry,
    expected: Entry,
) -> Transition {
    let accepted = cursor.index < count
        && current == expected
        && match op {
            PREPARE | MISSING | ADVANCE | PAUSE => !cursor.active,
            WRITTEN | FAILED => cursor.active,
            _ => false,
        };
    if accepted {
        cursor.active = op == PREPARE;
        cursor.paused = matches!(op, PAUSE | FAILED);
        if matches!(op, WRITTEN | MISSING | ADVANCE) {
            cursor.index += 1;
        }
    }
    Transition { cursor, accepted }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(operation: i32) -> PageRequest {
        PageRequest {
            operation,
            mode: QUICK,
            selected: None,
            filtered: false,
            empty: false,
        }
    }
    fn acknowledge(pages: &mut Pages, empty: bool) -> Page {
        pages.apply(
            &PageRequest {
                empty,
                ..request(LOADED)
            },
            &[],
            &[],
        )
    }
    fn item(n: u8) -> Entry {
        Entry {
            id: [n; 16],
            event: [n.wrapping_add(1); 16],
            version: 3,
            has_event: true,
            original: true,
            plain: false,
        }
    }
    fn command(operation: i32, revision: u64) -> QueueRequest {
        QueueRequest {
            operation,
            revision,
            source: item(1),
            target: item(2),
            enabled: true,
            prior: true,
            shift: false,
            command: false,
        }
    }

    #[test]
    fn frozen_window_expands_only_when_requested_and_skips_whole_deleted_pages() {
        let mut pages = Pages::default();
        let ids: Vec<_> = (0..50).map(|i| [i; 16]).collect();
        let first = pages.apply(&request(OPEN), &ids[..13], &[]);
        assert_eq!(first.range.len(), 12);
        assert!(acknowledge(&mut pages, false).more);
        assert_eq!(pages.apply(&request(NEXT), &[], &[]).action, Action::Expand);
        let mut newer = ids.clone();
        newer.swap(1, 2);
        assert_eq!(
            pages.apply(&request(EXPANDED), &newer, &[]).action,
            Action::Done
        );
        assert_eq!(pages.visible, 0..12);
        let next = pages.apply(&request(EXPANDED), &ids, &[]);
        assert_eq!(next.action, Action::Append);
        // The caller may abort before materialization and retry the same page.
        let retry = pages.apply(&request(NEXT), &[], &[]);
        assert_eq!(next.range, retry.range);
        assert_eq!(acknowledge(&mut pages, true).range.len(), 12);
        assert_eq!(acknowledge(&mut pages, true).range.len(), 12);
        assert_eq!(pages.visible, 0..36);
        assert!(acknowledge(&mut pages, false).more);
        let hits = [ids[10], ids[3], ids[20], [99; 16]];
        pages.apply(
            &PageRequest {
                filtered: true,
                ..request(REFRESH)
            },
            &ids,
            &hits,
        );
        assert_eq!(pages.order, [ids[3], ids[10], ids[20]]);
    }

    #[test]
    fn old_link_loads_only_its_page_and_empty_tail_backfills() {
        let mut pages = Pages::default();
        let ids: Vec<_> = (0..200).map(|i| [i; 16]).collect();
        let old = pages.apply(
            &PageRequest {
                mode: HISTORY,
                selected: Some(ids[190]),
                ..request(REFRESH)
            },
            &ids,
            &[],
        );
        assert_eq!(old.range.len(), 40);
        let before = acknowledge(&mut pages, true);
        assert_eq!(before.action, Action::Prepend);
        assert_eq!(before.range.len(), 60);
        let done = acknowledge(&mut pages, false);
        assert_eq!(done.first, 100);
        assert!(done.previous && !done.more);
    }

    #[test]
    fn queue_preserves_exact_rich_event_and_rejects_stale_actions() {
        let pages = Pages {
            order: vec![item(1).id, item(2).id],
            ..Default::default()
        };
        let mut q = Queue::default();
        let list = [item(1), item(2), item(3)];
        assert!(q.update(
            &QueueRequest {
                shift: true,
                ..command(PICK, 0)
            },
            &list,
            &pages
        ));
        let rev = q.revision;
        assert!(q.update(&command(SUBMIT, rev), &list[..2], &pages));
        let mut changed = item(1);
        changed.event = [44; 16];
        assert!(!q.update(&command(SUBMIT, rev), &[changed, item(2)], &pages));
        assert!(!q.update(
            &QueueRequest {
                source: changed,
                ..command(MOVE, rev)
            },
            &[],
            &pages
        ));
        assert!(q.update(&command(MOVE, rev), &[], &pages));
        assert!(!q.update(&command(REMOVE, rev), &[], &pages));
        assert!(q.update(&command(SUBMIT, q.revision), &[item(2), item(1)], &pages));
        assert!(q.update(&command(PREVIEW, q.revision), &[], &pages));
    }

    #[test]
    fn failed_send_cannot_advance_and_skip_requires_the_exact_pending_entry() {
        let mut cursor = Cursor::default();
        let mut perform = |op, expected| {
            let step = andthen_sequence(cursor, op, 2, item(1), expected);
            cursor = step.cursor;
            step
        };
        assert!(!perform(WRITTEN, item(1)).accepted);
        assert!(perform(PREPARE, item(1)).accepted);
        assert!(!perform(PREPARE, item(1)).accepted);
        assert!(!perform(MISSING, item(1)).accepted);
        assert!(perform(FAILED, item(1)).cursor.paused);
        assert!(!perform(MISSING, item(2)).accepted);
        let mut changed = item(1);
        changed.plain = true;
        assert!(!perform(PREPARE, changed).accepted);
        assert_eq!(perform(MISSING, item(1)).cursor.index, 1);
    }
}
