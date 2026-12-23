//! Per-library OCR jobs share a verified image revision within an occurrence.
//! Only a queued job owns the digest and masks. Inspector reads borrow the card.
pub mod vision;
use andthen_core::graphics::recognition::{Attempt, Decision, ImageId, Scheduler};
use std::collections::{HashMap, VecDeque};

#[derive(Clone, Copy, Default)]
struct Target<'a> {
    id: ImageId,
    version: i64,
    image: &'a [u8],
    markup: Option<&'a [u8]>,
    recognized: Option<bool>,
}

/// The image and exact markup are part of the revision. A version alone
/// cannot authorize replacing a pending job after a mask-only edit.
struct Revision {
    version: i64,
    image: Box<[u8]>,
    markup: Option<Box<[u8]>>,
}
impl Revision {
    fn matches(&self, target: Target<'_>) -> bool {
        self.version == target.version
            && self.image.as_ref() == target.image
            && self.markup.as_deref() == target.markup
    }
}

struct Request {
    attempt: Attempt,
    revision: Revision,
}
#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Queued,
    Inspecting,
    Reading,
    Writing,
}
struct Job {
    request: Request,
    followers: Vec<ImageId>,
    stage: Stage,
}
#[derive(Default, Clone, Copy, PartialEq, Debug)]
#[repr(u32)]
enum Op {
    #[default]
    Idle,
    DropPixels,
    Inspect,
    Read,
    Commit,
    Result,
    Cancel,
    Deleted,
    Unavailable,
    MissingImage,
}
#[derive(Default, Clone, Copy)]
#[repr(C)]
struct Command {
    op: Op,
    ticket: ImageId,
    source: ImageId,
}

#[derive(Debug, PartialEq, Eq)]
#[repr(u32)]
enum State {
    Pending,
    Queued,
    Reading,
    Empty,
    Recognized,
    Failed,
    Unavailable,
}
struct Status<'a> {
    state: State,
    error: &'a [u8],
}
enum Reply<'a> {
    Missing,
    Success,
    Cancelled,
    Deleted,
    Error(&'a [u8]),
}

struct FailedRevision {
    revision: Revision,
    reason: Option<Box<[u8]>>,
}
#[derive(Default)]
pub(crate) struct Catalog {
    unavailable: bool,
    stopped: bool,
    scheduler: Scheduler,
    jobs: HashMap<ImageId, Job>,
    verifying: HashMap<ImageId, (Request, ImageId)>,
    failures: HashMap<ImageId, FailedRevision>,
    commands: VecDeque<Command>,
    draining: bool,
    resources: HashMap<ImageId, vision::Resource>,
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
        event: Option<uuid::Uuid>,
    ) -> Option<(&'static str, Option<String>)> {
        let status = self.status(Target {
            id: event.map_or(card.key, |id| id.into_bytes()).into(),
            version: card.version,
            image: card.payload.image.as_deref()?.as_bytes(),
            markup: card.payload.markup.as_deref(),
            recognized: card.payload.recognized,
        });
        Some(match status.state {
            State::Pending => ("pending", None),
            State::Queued => ("queued", None),
            State::Reading => ("recognizing", None),
            State::Empty => ("empty", None),
            State::Recognized => ("recognized", None),
            State::Unavailable => ("failed", None),
            State::Failed => (
                "failed",
                Some(String::from_utf8_lossy(status.error).into_owned()),
            ),
        })
    }
    fn status(&self, t: Target<'_>) -> Status<'_> {
        let mut error: &[u8] = &[];
        let state = if let Some(job) = self
            .jobs
            .get(&t.id)
            .filter(|j| j.request.revision.matches(t))
        {
            if job.stage == Stage::Queued {
                State::Queued
            } else {
                State::Reading
            }
        } else if let Some(failure) = self.failures.get(&t.id).filter(|f| f.revision.matches(t)) {
            if let Some(reason) = &failure.reason {
                error = reason;
                State::Failed
            } else {
                State::Unavailable
            }
        } else if let Some(recognized) = t.recognized {
            if !recognized {
                State::Empty
            } else {
                State::Recognized
            }
        } else if self.unavailable {
            State::Unavailable
        } else {
            State::Pending
        };
        Status { state, error }
    }

    fn send(&mut self, op: Op, ticket: ImageId) {
        self.commands.push_back(Command {
            op,
            ticket,
            source: ticket,
        });
    }

    fn settle(&mut self, job: Job, op: Op) -> Revision {
        let source = job.request.attempt.token;
        // The owner holds the original result, including error type and
        // byte-exact text. Release it only after the last joined caller.
        for ticket in job.followers {
            self.commands.push_back(Command { op, ticket, source });
        }
        self.send(op, source);
        job.request.revision
    }

    fn request(&mut self, t: Target<'_>, ticket: ImageId, force: bool, requested: bool) {
        if self.stopped {
            return self.send(Op::Cancel, ticket);
        }
        if t.image.is_empty() {
            return self.send(Op::MissingImage, ticket);
        }
        let attempt = Attempt {
            id: t.id,
            token: ticket,
            version: t.version,
            cached: t.recognized.is_some(),
            force,
            requested,
            unavailable: self.unavailable,
            same_image: self
                .jobs
                .get(&t.id)
                .is_some_and(|j| j.request.revision.matches(t)),
        };
        let revision = Revision {
            version: t.version,
            image: t.image.into(),
            markup: t.markup.map(Into::into),
        };
        self.admit(Request { attempt, revision }, None);
    }

    fn admit(&mut self, incoming: Request, verified: Option<ImageId>) {
        let attempt = incoming.attempt;
        let (id, ticket) = (attempt.id, attempt.token);
        let stage = match self.scheduler.request(attempt, verified) {
            Decision::Skip | Decision::Replaced => return self.send(Op::Cancel, ticket),
            Decision::Stale => return self.send(Op::Deleted, ticket),
            Decision::Share => {
                self.jobs.get_mut(&id).unwrap().followers.push(ticket);
                return self.send(Op::DropPixels, ticket);
            }
            Decision::Verify => {
                let previous = self.jobs[&id].request.attempt.token;
                self.verifying.insert(ticket, (incoming, previous));
                self.send(Op::DropPixels, ticket);
                return self.send(Op::Inspect, ticket);
            }
            Decision::Launch => Stage::Inspecting,
            Decision::Queued => Stage::Queued,
        };
        let job = Job {
            request: incoming,
            followers: Vec::new(),
            stage,
        };
        self.failures.remove(&id);
        let previous = self.jobs.insert(id, job);
        self.send(
            if stage == Stage::Queued {
                Op::DropPixels
            } else {
                Op::Inspect
            },
            ticket,
        );
        if let Some(previous) = previous {
            self.settle(previous, Op::Cancel);
        }
    }

    fn reply(&mut self, id: ImageId, ticket: ImageId, result: Reply<'_>) {
        if self.stopped {
            return;
        }
        if let Some((request, previous)) = self.verifying.remove(&ticket) {
            if matches!(result, Reply::Missing | Reply::Success) {
                self.admit(request, Some(previous));
            } else {
                self.send(Op::Result, ticket);
            }
            return;
        }
        let mut outcome = Op::Result;
        if let Some(job) = self
            .jobs
            .get_mut(&id)
            .filter(|j| j.request.attempt.token == ticket)
        {
            match (&job.stage, &result) {
                (Stage::Inspecting, Reply::Success) if !job.request.attempt.force => {}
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
        let complete = self.scheduler.complete(id, ticket);
        if complete.start_next {
            let next = self.jobs.get_mut(&complete.next).unwrap();
            next.stage = Stage::Inspecting;
            let token = next.request.attempt.token;
            self.send(Op::Inspect, token);
        }
        if complete.publish {
            let job = self.jobs.remove(&id).unwrap();
            let revision = self.settle(job, outcome);
            let reason = match result {
                Reply::Error(message) => Some(message.into()),
                _ if outcome == Op::Unavailable => None,
                _ => return,
            };
            self.failures
                .insert(id, FailedRevision { revision, reason });
        }
    }

    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.commands
            .retain(|c| !matches!(c.op, Op::Inspect | Op::Read | Op::Commit | Op::DropPixels));
        for (_, job) in std::mem::take(&mut self.jobs) {
            self.settle(job, Op::Cancel);
        }
        for ticket in std::mem::take(&mut self.verifying).into_keys() {
            self.send(Op::Cancel, ticket);
        }
        self.scheduler = Scheduler::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> ImageId {
        [n; 16].into()
    }
    fn target(n: u8) -> Target<'static> {
        Target {
            id: id(n),
            version: 1,
            image: b"a",
            ..Default::default()
        }
    }
    fn effects(row: &mut Catalog) -> Vec<(Op, ImageId)> {
        row.commands.drain(..).map(|c| (c.op, c.ticket)).collect()
    }

    #[test]
    fn joined_callers_share_one_result_only_after_the_native_commit() {
        let mut c = Catalog::default();
        let t = target(1);
        c.request(t, id(2), false, true);
        c.request(t, id(3), false, true);
        assert_eq!(
            effects(&mut c),
            [(Op::Inspect, id(2)), (Op::DropPixels, id(3))]
        );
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
        let changed = Target {
            markup: Some(&[]),
            ..t
        };
        c.request(t, id(2), false, true);
        c.reply(t.id, id(2), Reply::Missing);
        c.request(changed, id(3), false, true);
        assert_eq!(c.status(changed).state, State::Pending);
        c.request(t, id(4), true, true);
        c.request(target(8), id(9), false, true);
        assert_eq!(c.status(target(8)).state, State::Queued);
        assert!(effects(&mut c).contains(&(Op::Cancel, id(2))));
        c.reply(t.id, id(3), Reply::Missing);
        assert_eq!(effects(&mut c), [(Op::Cancel, id(3))]);
        c.reply(t.id, id(2), Reply::Success);
        assert_eq!(effects(&mut c), [(Op::Inspect, id(9))]);
        c.reply(t.id, id(4), Reply::Error(b"failed"));
        assert_eq!(c.status(t).state, State::Failed);
        assert_eq!(c.status(changed).state, State::Pending);
        c.request(t, id(5), true, true);
        assert_eq!(c.status(t).state, State::Reading);
    }

    #[test]
    fn cached_text_does_not_require_a_reader_but_force_does() {
        let mut c = Catalog {
            unavailable: true,
            ..Default::default()
        };
        let t = Target {
            recognized: Some(true),
            ..target(1)
        };
        assert_eq!(c.status(t).state, State::Recognized);
        c.request(t, id(2), false, true);
        c.reply(t.id, id(2), Reply::Success);
        assert_eq!(effects(&mut c), [(Op::Inspect, id(2)), (Op::Result, id(2))]);
        c.request(t, id(3), true, true);
        c.reply(t.id, id(3), Reply::Success);
        assert_eq!(
            effects(&mut c),
            [(Op::Inspect, id(3)), (Op::Unavailable, id(3))]
        );
        assert_eq!(c.status(t).state, State::Unavailable);
    }

    #[test]
    fn shutdown_settles_verifiers_and_reentrant_requests_without_committing_late_ocr() {
        let mut c = Catalog::default();
        let t = target(1);
        c.request(t, id(2), false, true);
        c.reply(t.id, id(2), Reply::Missing);
        c.request(
            Target {
                markup: Some(&[]),
                ..t
            },
            id(3),
            false,
            true,
        );
        c.stop();
        c.stop();
        c.request(t, id(4), true, true);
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
}
