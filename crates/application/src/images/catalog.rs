//! Per-library OCR jobs share a verified image revision within an occurrence.
//! The queue and the worker share the same immutable subject and markup.
pub mod vision;
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};
use uuid::Uuid;
use vision::Subject;

#[derive(Clone, Copy)]
struct Target<'a> {
    id: Uuid,
    version: i64,
    image: &'a str,
    markup: Option<&'a [u8]>,
    recognized: Option<bool>,
}

impl Target<'_> {
    fn matches(self, subject: &Subject) -> bool {
        let other = subject.target();
        self.version == other.version && self.image == other.image && self.markup == other.markup
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Queued,
    Inspecting,
    Reading,
    Writing,
}
struct Job {
    ticket: Uuid,
    subject: Arc<Subject>,
    force: bool,
    followers: Vec<Uuid>,
    stage: Stage,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Op {
    Inspect,
    Read,
    Commit,
    Result,
    Cancel,
    Deleted,
    Unavailable,
    MissingImage,
}
struct Command {
    op: Op,
    ticket: Uuid,
    source: Uuid,
}

#[derive(Debug, PartialEq, Eq)]
enum State<'a> {
    Pending,
    Queued,
    Reading,
    Empty,
    Recognized,
    Failed(&'a str),
    Unavailable,
}
enum Reply {
    Missing,
    Success,
    Cancelled,
    Deleted,
    Error(String),
}

struct FailedRevision {
    subject: Arc<Subject>,
    reason: Option<String>,
}
#[derive(Default)]
pub(crate) struct Catalog {
    unavailable: bool,
    stopped: bool,
    // A native reader owns its slot, even when a retry replaces all subscribers.
    // Dropping its task handle can suppress the only completion on macOS.
    running: HashMap<(Uuid, Uuid), Option<vision::Cancel>>,
    waiting: VecDeque<Uuid>,
    jobs: HashMap<Uuid, Job>,
    verifying: HashMap<Uuid, Job>,
    failures: HashMap<Uuid, FailedRevision>,
    commands: VecDeque<Command>,
    draining: bool,
    resources: HashMap<Uuid, vision::Resource>,
}

impl Catalog {
    pub(crate) fn new(unavailable: bool) -> Self {
        Self {
            unavailable,
            ..Default::default()
        }
    }
    pub(crate) fn inspection(
        &self,
        card: &crate::pages::Card,
        event: Option<Uuid>,
    ) -> Option<(&'static str, Option<String>)> {
        let status = self.status(Target {
            id: event.unwrap_or_else(|| Uuid::from_bytes(card.key)),
            version: card.version,
            image: card.payload.image.as_deref()?,
            markup: card.payload.markup.as_deref(),
            recognized: card.payload.recognized,
        });
        Some(match status {
            State::Pending => ("pending", None),
            State::Queued => ("queued", None),
            State::Reading => ("recognizing", None),
            State::Empty => ("empty", None),
            State::Recognized => ("recognized", None),
            State::Unavailable => ("failed", None),
            State::Failed(reason) => ("failed", Some(reason.to_owned())),
        })
    }
    fn status(&self, t: Target<'_>) -> State<'_> {
        if let Some(job) = self.jobs.get(&t.id).filter(|j| t.matches(&j.subject)) {
            return if job.stage == Stage::Queued {
                State::Queued
            } else {
                State::Reading
            };
        }
        if let Some(failure) = self.failures.get(&t.id).filter(|f| t.matches(&f.subject)) {
            return failure
                .reason
                .as_deref()
                .map_or(State::Unavailable, State::Failed);
        }
        match t.recognized {
            Some(true) => State::Recognized,
            Some(false) => State::Empty,
            None if self.unavailable => State::Unavailable,
            None => State::Pending,
        }
    }

    fn send(&mut self, op: Op, ticket: Uuid) {
        self.commands.push_back(Command {
            op,
            ticket,
            source: ticket,
        });
    }

    fn settle(&mut self, job: Job, op: Op) -> Arc<Subject> {
        let source = job.ticket;
        // The owner holds the original result, including error type and
        // byte-exact text. Release it only after the last joined caller.
        for ticket in job.followers {
            self.commands.push_back(Command { op, ticket, source });
        }
        self.send(op, source);
        job.subject
    }

    fn request(&mut self, subject: Arc<Subject>, ticket: Uuid, force: bool, requested: bool) {
        let t = subject.target();
        if self.stopped {
            return self.send(Op::Cancel, ticket);
        }
        if t.image.is_empty() {
            return self.send(Op::MissingImage, ticket);
        }
        if !force && !requested && (t.recognized.is_some() || self.unavailable) {
            return self.send(Op::Cancel, ticket);
        }
        let id = t.id;
        let job = Job {
            ticket,
            subject,
            force,
            followers: Vec::new(),
            stage: Stage::Queued,
        };
        let t = job.subject.target();
        if let Some(pending) = self.verifying.get_mut(&id)
            && !force
            && t.matches(&pending.subject)
        {
            pending.followers.push(ticket);
            return;
        }
        if let Some(current) = self.jobs.get_mut(&id) {
            if current.subject.version > t.version {
                return self.send(Op::Deleted, ticket);
            }
            if t.matches(&current.subject) {
                if !force {
                    current.followers.push(ticket);
                    return;
                }
            } else if current.subject.version == t.version {
                // A mask-only edit can change the image without bumping the
                // version. Verify it before cancelling the old reader.
                if let Some(previous) = self.verifying.insert(id, job) {
                    self.settle(previous, Op::Cancel);
                }
                return self.send(Op::Inspect, ticket);
            }
        }
        self.admit(id, job);
    }

    fn admit(&mut self, id: Uuid, job: Job) {
        self.failures.remove(&id);
        // A late inspection must not supersede this job after it has finished.
        if let Some(pending) = self.verifying.remove(&id) {
            self.settle(pending, Op::Cancel);
        }
        let previous = self.jobs.insert(id, job);
        // A queued replacement keeps the original FIFO position.
        if !previous.as_ref().is_some_and(|j| j.stage == Stage::Queued) {
            self.waiting.push_back(id);
            self.start_next();
        }
        if let Some(previous) = previous {
            self.settle(previous, Op::Cancel);
        }
    }

    fn start_next(&mut self) {
        if self.running.len() < 2
            && let Some(id) = self.waiting.pop_front()
        {
            let job = self.jobs.get_mut(&id).expect("queued image");
            job.stage = Stage::Inspecting;
            let ticket = job.ticket;
            self.running.insert((id, ticket), None);
            self.send(Op::Inspect, ticket);
        }
    }

    fn reply(&mut self, id: Uuid, ticket: Uuid, result: Reply) {
        if self.stopped {
            return;
        }
        if self.verifying.get(&id).is_some_and(|j| j.ticket == ticket) {
            let job = self.verifying.remove(&id).unwrap();
            if matches!(result, Reply::Missing | Reply::Success) {
                self.admit(id, job);
            } else {
                self.settle(job, Op::Result);
            }
            return;
        }
        if !self.running.contains_key(&(id, ticket)) {
            return;
        }
        let mut outcome = Op::Result;
        let current = self.jobs.get_mut(&id).filter(|j| j.ticket == ticket);
        let publish = current.is_some();
        if let Some(job) = current {
            match (&job.stage, &result) {
                (Stage::Inspecting, Reply::Success) if !job.force => {}
                (Stage::Inspecting, Reply::Missing | Reply::Success) if self.unavailable => {
                    outcome = Op::Unavailable;
                }
                (Stage::Inspecting, Reply::Missing | Reply::Success) => {
                    job.stage = Stage::Reading;
                    return self.send(Op::Read, ticket);
                }
                (Stage::Reading, Reply::Success) => {
                    job.stage = Stage::Writing;
                    return self.send(Op::Commit, ticket);
                }
                _ => {}
            }
        }
        // Cancellation settles subscribers immediately, but a reader may
        // still own an image buffer. Only its actual return frees that slot.
        self.running.remove(&(id, ticket));
        self.start_next();
        if publish {
            let job = self.jobs.remove(&id).unwrap();
            let subject = self.settle(job, outcome);
            let reason = match result {
                Reply::Error(message) => Some(message),
                _ if outcome == Op::Unavailable => None,
                _ => return,
            };
            self.failures.insert(id, FailedRevision { subject, reason });
        }
    }

    fn stop(&mut self) -> Vec<vision::Cancel> {
        self.stopped = true;
        self.commands
            .retain(|c| !matches!(c.op, Op::Inspect | Op::Read | Op::Commit));
        for (_, job) in std::mem::take(&mut self.jobs) {
            self.settle(job, Op::Cancel);
        }
        for job in std::mem::take(&mut self.verifying).into_values() {
            self.settle(job, Op::Cancel);
        }
        self.waiting.clear();
        self.running
            .drain()
            .filter_map(|(_, abort)| abort)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> Uuid {
        Uuid::from_bytes([n; 16])
    }
    fn target(n: u8) -> Arc<Subject> {
        Arc::new(Subject::new(id(n), 1, "a", None))
    }
    fn effects(row: &mut Catalog) -> Vec<(Op, Uuid)> {
        row.commands.drain(..).map(|c| (c.op, c.ticket)).collect()
    }

    #[test]
    fn joined_callers_share_one_result_only_after_the_native_commit() {
        let mut c = Catalog::default();
        let t = target(1);
        c.request(t.clone(), id(2), false, true);
        c.request(t.clone(), id(3), false, true);
        assert_eq!(effects(&mut c), [(Op::Inspect, id(2))]);
        c.reply(t.id, id(2), Reply::Missing);
        assert_eq!(effects(&mut c), [(Op::Read, id(2))]);
        c.reply(t.id, id(2), Reply::Success);
        assert_eq!(effects(&mut c), [(Op::Commit, id(2))]);
        c.reply(t.id, id(2), Reply::Success);
        assert!(c.commands.iter().all(|c| c.source == id(2)));
        assert_eq!(effects(&mut c), [(Op::Result, id(3)), (Op::Result, id(2))]);
        assert!(c.jobs.is_empty());
    }

    #[test]
    fn masks_and_replacements_invalidate_only_their_own_attempts() {
        let mut c = Catalog::default();
        let t = target(1);
        let changed = Arc::new(Subject::new(t.id, 1, "a", Some(&[])));
        c.request(t.clone(), id(2), false, true);
        c.reply(t.id, id(2), Reply::Missing);
        c.request(changed.clone(), id(3), false, true);
        assert_eq!(c.status(changed.target()), State::Pending);
        c.request(t.clone(), id(4), true, true);
        c.request(target(8), id(9), false, true);
        assert_eq!(c.status(target(8).target()), State::Queued);
        let cancelled = effects(&mut c);
        assert!(cancelled.contains(&(Op::Cancel, id(2))));
        assert!(cancelled.contains(&(Op::Cancel, id(3))));
        c.reply(t.id, id(3), Reply::Missing);
        assert!(effects(&mut c).is_empty());
        c.reply(t.id, id(2), Reply::Success);
        assert_eq!(effects(&mut c), [(Op::Inspect, id(9))]);
        c.reply(t.id, id(4), Reply::Error("failed".into()));
        assert_eq!(c.status(t.target()), State::Failed("failed"));
        assert_eq!(c.status(changed.target()), State::Pending);
        c.request(t.clone(), id(5), true, true);
        assert_eq!(c.status(t.target()), State::Reading);
    }

    #[test]
    fn cached_text_does_not_require_a_reader_but_force_does() {
        let mut c = Catalog {
            unavailable: true,
            ..Default::default()
        };
        let mut t = target(1);
        Arc::get_mut(&mut t).unwrap().known = Some(true);
        assert_eq!(c.status(t.target()), State::Recognized);
        c.request(t.clone(), id(2), false, true);
        c.reply(t.id, id(2), Reply::Success);
        assert_eq!(effects(&mut c), [(Op::Inspect, id(2)), (Op::Result, id(2))]);
        c.request(t.clone(), id(3), true, true);
        c.reply(t.id, id(3), Reply::Success);
        assert_eq!(
            effects(&mut c),
            [(Op::Inspect, id(3)), (Op::Unavailable, id(3))]
        );
        assert_eq!(c.status(t.target()), State::Unavailable);
    }

    #[test]
    fn shutdown_settles_verifiers_and_reentrant_requests_without_committing_late_ocr() {
        let mut c = Catalog::default();
        let t = target(1);
        c.request(t.clone(), id(2), false, true);
        c.reply(t.id, id(2), Reply::Missing);
        c.request(
            Arc::new(Subject::new(t.id, 1, "a", Some(&[]))),
            id(3),
            false,
            true,
        );
        assert!(c.stop().is_empty());
        assert!(c.stop().is_empty());
        c.request(t.clone(), id(4), true, true);
        c.reply(t.id, id(2), Reply::Success);
        assert_eq!(
            effects(&mut c),
            [
                (Op::Cancel, id(2)),
                (Op::Cancel, id(3)),
                (Op::Cancel, id(4))
            ]
        );
    }

    #[test]
    fn replacement_keeps_position_and_cancel_does_not_overcommit_buffers() {
        let mut c = Catalog::default();
        for (image, ticket) in [(1, 1), (2, 2), (3, 3), (1, 4), (3, 5)] {
            c.request(target(image), id(ticket), true, true);
        }
        assert_eq!(
            effects(&mut c),
            [
                (Op::Inspect, id(1)),
                (Op::Inspect, id(2)),
                (Op::Cancel, id(1)),
                (Op::Cancel, id(3))
            ]
        );
        c.reply(id(1), id(1), Reply::Success);
        assert_eq!(effects(&mut c), [(Op::Inspect, id(5))]);
        c.reply(id(1), id(1), Reply::Success);
        assert!(effects(&mut c).is_empty());
        c.reply(id(2), id(2), Reply::Missing);
        c.reply(id(2), id(2), Reply::Success);
        c.reply(id(2), id(2), Reply::Success);
        assert_eq!(
            effects(&mut c),
            [
                (Op::Read, id(2)),
                (Op::Commit, id(2)),
                (Op::Inspect, id(4)),
                (Op::Result, id(2))
            ]
        );
        for (image, ticket) in [(3, 5), (1, 4)] {
            c.reply(id(image), id(ticket), Reply::Missing);
            c.reply(id(image), id(ticket), Reply::Success);
            c.reply(id(image), id(ticket), Reply::Success);
            assert_eq!(
                effects(&mut c),
                [
                    (Op::Read, id(ticket)),
                    (Op::Commit, id(ticket)),
                    (Op::Result, id(ticket))
                ]
            );
        }
        assert!(c.jobs.is_empty() && c.running.is_empty() && c.waiting.is_empty());
    }

    #[test]
    fn verification_of_equal_versions_cannot_preempt_a_newer_request() {
        let mut c = Catalog::default();
        c.request(target(1), id(1), true, true);
        let changed = Arc::new(Subject::new(id(1), 1, "a", Some(&[1])));
        c.request(changed, id(2), true, true);
        c.request(target(1), id(3), false, true);
        c.request(target(1), id(4), true, true);
        assert_eq!(
            effects(&mut c),
            [
                (Op::Inspect, id(1)),
                (Op::Inspect, id(2)),
                (Op::Cancel, id(2)),
                (Op::Inspect, id(4)),
                (Op::Cancel, id(3)),
                (Op::Cancel, id(1))
            ]
        );
        c.reply(id(1), id(4), Reply::Missing);
        c.reply(id(1), id(4), Reply::Success);
        c.reply(id(1), id(4), Reply::Success);
        assert_eq!(
            effects(&mut c),
            [(Op::Read, id(4)), (Op::Commit, id(4)), (Op::Result, id(4))]
        );
        c.reply(id(1), id(2), Reply::Success);
        assert!(effects(&mut c).is_empty());
        assert!(c.jobs.is_empty());
    }

    #[test]
    fn a_follower_joins_a_verified_retry_even_after_the_previous_reader_finished() {
        let mut c = Catalog::default();
        c.request(target(1), id(1), false, true);
        let changed = Arc::new(Subject::new(id(1), 1, "a", Some(&[2])));
        c.request(changed.clone(), id(2), true, true);
        c.reply(id(1), id(1), Reply::Success);
        c.request(changed, id(3), false, true);
        assert_eq!(
            effects(&mut c),
            [
                (Op::Inspect, id(1)),
                (Op::Inspect, id(2)),
                (Op::Result, id(1))
            ]
        );
        c.reply(id(1), id(2), Reply::Success);
        c.reply(id(1), id(2), Reply::Success);
        assert_eq!(effects(&mut c), [(Op::Inspect, id(2)), (Op::Read, id(2))]);
    }
}
