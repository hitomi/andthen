//! Bounded OCR work queue. Only record IDs cross the scheduler boundary.
//! Native tasks own pixel buffers, and a cancelled reader keeps its slot
//! until it actually completes.
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[repr(C)]
pub struct ImageId {
    bytes: [u8; 16],
}

impl From<[u8; 16]> for ImageId {
    fn from(bytes: [u8; 16]) -> Self {
        Self { bytes }
    }
}

#[derive(Default)]
pub struct Queue {
    running: usize,
    waiting: VecDeque<ImageId>,
    pending: HashSet<ImageId>,
}

impl Queue {
    pub fn enqueue(&mut self, id: ImageId) -> bool {
        if self.running < 2 {
            self.running += 1;
            return true;
        }
        // A replacement of an already queued image retains its FIFO position.
        if self.pending.insert(id) {
            self.waiting.push_back(id);
        }
        false
    }

    pub fn complete(&mut self) -> Option<ImageId> {
        if let Some(id) = self.waiting.pop_front() {
            self.pending.remove(&id);
            return Some(id);
        }
        self.running = self.running.saturating_sub(1);
        None
    }
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Attempt {
    pub id: ImageId,
    pub token: ImageId,
    pub version: i64,
    pub same_image: bool,
    pub force: bool,
    pub cached: bool,
    pub requested: bool,
    pub unavailable: bool,
}
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u8)]
pub enum Decision {
    Stale,
    Share,
    Verify,
    Launch,
    Queued,
    Skip,
    Replaced,
}
#[derive(Default)]
#[repr(C)]
pub struct Completion {
    pub next: ImageId,
    pub start_next: bool,
    pub publish: bool,
}

/// Current logical jobs are separate from active decoders: replacing a job
/// invalidates its results immediately but cannot free a worker's buffer.
#[derive(Default)]
pub struct Scheduler {
    queue: Queue,
    current: HashMap<ImageId, Attempt>,
    decoding: HashSet<(ImageId, ImageId)>,
}
impl Scheduler {
    pub fn request(&mut self, attempt: Attempt, verified: Option<ImageId>) -> Decision {
        use Decision::*;
        if !attempt.force && !attempt.requested && (attempt.cached || attempt.unavailable) {
            return Skip;
        }
        if let Some(existing) = self.current.get(&attempt.id) {
            if let Some(previous) = verified {
                if previous != existing.token {
                    return Replaced;
                }
            } else if existing.version > attempt.version {
                return Stale;
            } else if attempt.same_image && !attempt.force {
                return Share;
            } else if existing.version == attempt.version && !attempt.same_image {
                return Verify;
            }
        }
        self.current.insert(attempt.id, attempt);
        if self.queue.enqueue(attempt.id) {
            self.decoding.insert((attempt.id, attempt.token));
            Launch
        } else {
            Queued
        }
    }
    pub fn complete(&mut self, id: ImageId, token: ImageId) -> Completion {
        let mut result = Completion::default();
        if !self.decoding.remove(&(id, token)) {
            return result;
        }
        if self.current.get(&id).is_some_and(|job| job.token == token) {
            self.current.remove(&id);
            result.publish = true;
        }
        while let Some(next) = self.queue.complete() {
            if let Some(job) = self.current.get(&next) {
                self.decoding.insert((next, job.token));
                result.next = next;
                result.start_next = true;
                break;
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn id(n: u8) -> ImageId {
        ImageId { bytes: [n; 16] }
    }
    fn attempt(image: u8, token: u8) -> Attempt {
        Attempt {
            id: id(image),
            token: id(token),
            version: 1,
            same_image: true,
            force: true,
            cached: false,
            requested: true,
            unavailable: false,
        }
    }
    #[test]
    fn replacement_keeps_position_and_cancel_does_not_overcommit_buffers() {
        use Decision::*;
        let mut q = Scheduler::default();
        assert_eq!(q.request(attempt(1, 1), None), Launch);
        assert_eq!(q.request(attempt(2, 2), None), Launch);
        assert_eq!(q.request(attempt(3, 3), None), Queued);
        assert_eq!(q.request(attempt(1, 4), None), Queued);
        assert_eq!(q.request(attempt(3, 5), None), Queued);
        let first = q.complete(id(1), id(1));
        assert!(!first.publish && first.start_next && first.next == id(3));
        assert!(!q.complete(id(1), id(1)).start_next);
        assert_eq!(q.complete(id(2), id(2)).next, id(1));
        assert!(q.complete(id(3), id(5)).publish);
        assert!(q.complete(id(1), id(4)).publish);
        assert_eq!(q.queue.running, 0);
        assert!(q.current.is_empty() && q.decoding.is_empty());
    }
    #[test]
    fn verification_of_equal_versions_cannot_preempt_a_newer_request() {
        use Decision::*;
        let mut q = Scheduler::default();
        assert_eq!(q.request(attempt(1, 1), None), Launch);
        let incoming = Attempt {
            same_image: false,
            ..attempt(1, 2)
        };
        assert_eq!(q.request(incoming, None), Verify);
        assert_eq!(q.request(attempt(1, 3), None), Launch);
        assert_eq!(q.request(incoming, Some(id(1))), Replaced);
        assert!(q.complete(id(1), id(3)).publish);
    }
}

/// One editor may scan for codes in the background while reading text on
/// demand. Never let the two sources of results cancel one another, or let an
/// obsolete worker close a newer presentation at the same document revision.
#[derive(Clone, Copy, Default, Debug)]
#[repr(C)]
pub struct ReadState {
    generation: u64,
    pub text: u64,
    pub codes: u64,
    revision: u64,
    editing: bool,
    attached: bool,
}

#[derive(Clone, Copy, Default, Debug)]
#[repr(C)]
pub struct ReadEffects {
    pub changed: bool,
    pub restart_detection: bool,
    pub cancel_text: bool,
    pub ticket: u64,
}

impl ReadState {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn issue(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.generation
    }

    pub fn synchronize(&mut self, revision: u64, editing: bool, attach: bool) -> ReadEffects {
        let changed = self.attached && !attach && revision != self.revision;
        let restart = !self.attached || attach || changed || editing != self.editing;
        self.attached = true;
        self.editing = editing;
        self.revision = revision;
        if attach || editing || changed {
            self.text = 0;
        }
        if restart {
            self.codes = if editing { 0 } else { self.issue() };
        }
        ReadEffects {
            changed,
            restart_detection: restart,
            cancel_text: editing || changed,
            ticket: self.codes,
        }
    }
    pub fn begin(&mut self) -> u64 {
        self.text = if self.attached && !self.editing {
            self.issue()
        } else {
            0
        };
        self.text
    }
    pub fn accepts(&self, ticket: u64, revision: u64, codes: bool) -> bool {
        let current = if codes { self.codes } else { self.text };
        self.attached
            && !self.editing
            && ticket != 0
            && ticket == current
            && self.revision == revision
    }
}

#[cfg(test)]
mod read_tests {
    use super::*;
    #[test]
    fn background_scans_are_invalidated_even_if_an_edit_is_undone() {
        let mut state = ReadState::default();
        let snapshot = state.synchronize(8, false, true);
        let old = state.begin();
        let new = state.begin();
        assert!(state.accepts(snapshot.ticket, 8, true));
        assert!(!state.accepts(old, 8, false));
        assert!(state.accepts(new, 8, false));
        assert!(state.synchronize(8, true, false).cancel_text);
        let resumed = state.synchronize(8, false, false);
        assert!(!state.accepts(snapshot.ticket, 8, true));
        assert!(!state.accepts(new, 8, false));
        assert!(state.accepts(resumed.ticket, 8, true));
        assert!(state.synchronize(9, false, false).changed);
        assert!(!state.accepts(new, 9, false));
    }
}
