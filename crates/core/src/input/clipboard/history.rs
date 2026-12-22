//! The active history page is replaced only after successful loading.
//! The explicit paste queue outlives paging and owns exact copy events.
use super::control::{Entry, QueueOperation};
type Id = [u8; 16];

#[derive(Default)]
struct Pages {
    history: bool,
    order: Vec<Id>,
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
    fn update(&mut self, request: &QueueRequest, rows: &[Entry]) -> bool {
        if request.revision != self.revision {
            return false;
        }
        let queue = self.entries.as_deref().unwrap_or_default();
        let index = |e: &Entry| queue.iter().position(|item| item == e);
        let next = match request.operation {
            SYNC => request.enabled.then(|| rows.to_vec()),
            PREVIEW => {
                return index(&request.source).is_some();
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
    pub fn show(&mut self, history: bool, rows: impl IntoIterator<Item = Id>) {
        self.focus = None;
        self.pages = Pages {
            history,
            order: rows.into_iter().collect(),
        };
    }
    pub fn revise(&mut self, request: QueueRequest, rows: &[Entry]) -> bool {
        self.queue.update(&request, rows)
    }
    pub fn revision(&self) -> u64 {
        self.queue.revision
    }

    pub fn bind(&mut self, focus: Option<Focus>) {
        self.focus = focus.filter(|f| self.pages.history && self.pages.order.contains(&f.id));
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
    fn queue_preserves_exact_rich_event_and_rejects_stale_actions() {
        let mut q = Queue::default();
        let list = [item(1), item(2), item(3)];
        assert!(q.update(
            &QueueRequest {
                shift: true,
                ..command(PICK, 0)
            },
            &list,
        ));
        let rev = q.revision;
        assert!(q.update(&command(SUBMIT, rev), &list[..2]));
        let mut changed = item(1);
        changed.event = [44; 16];
        assert!(!q.update(&command(SUBMIT, rev), &[changed, item(2)]));
        assert!(!q.update(
            &QueueRequest {
                source: changed,
                ..command(MOVE, rev)
            },
            &[],
        ));
        assert!(q.update(&command(MOVE, rev), &[]));
        assert!(!q.update(&command(REMOVE, rev), &[]));
        assert!(q.update(&command(SUBMIT, q.revision), &[item(2), item(1)]));
        assert!(q.update(&command(PREVIEW, q.revision), &[]));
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
