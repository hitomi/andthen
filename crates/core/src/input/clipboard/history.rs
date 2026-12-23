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
impl Cursor {
    /// A deferred confirmation still needs the exact event and format.
    pub fn begin(&mut self, entries: &[Entry], expected: Entry, skip: bool) -> bool {
        if self.active || (skip && self.index == 0) || entries.get(self.index) != Some(&expected) {
            return false;
        }
        self.active = true;
        true
    }
    pub fn finish(&mut self, result: Result<bool, i32>) {
        if !self.active {
            return;
        }
        self.active = false;
        match result {
            Ok(true) => {
                self.index += 1;
                self.paused = false;
            }
            Ok(false) => (),
            Err(_) => self.paused = true,
        }
    }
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
        let entries = [item(1), item(2)];
        cursor.finish(Ok(true));
        assert_eq!(cursor.index, 0);
        assert!(cursor.begin(&entries, item(1), false));
        assert!(!cursor.begin(&entries, item(1), false));
        assert!(!cursor.begin(&entries, item(1), true));
        cursor.finish(Err(-1));
        assert!(cursor.paused);
        assert!(!cursor.begin(&entries, item(2), true));
        let mut changed = item(1);
        changed.plain = true;
        assert!(!cursor.begin(&entries, changed, false));
        assert!(cursor.begin(&entries, item(1), false));
        cursor.finish(Ok(true));
        assert_eq!(cursor.index, 1);
        assert!(!cursor.begin(&entries, item(1), true));
        assert!(cursor.begin(&entries, item(2), true));
        cursor.finish(Ok(true));
        assert_eq!(cursor.index, 2);
    }
}
