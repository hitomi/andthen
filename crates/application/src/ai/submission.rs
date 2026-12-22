//! One admission path for previews, first messages, follow-ups and retries.
//! Only the platform deals with native snapshot handles and the pasteboard.
use andthen_core::intelligence::{
    attachments::{self, RequestImage},
    conversation::{
        ContextTurn, RequestPolicy, Route, Size, TurnId, andthen_request_route, budget, select,
    },
    request::{Composition, PromptPath, andthen_prompt_path},
};

#[repr(u32)]
#[derive(Debug, PartialEq, Eq, Copy, Clone)]
pub enum Step {
    Question,
    Replay,
    Placeholder,
    Read,
    Expand,
}

#[repr(u32)]
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Ready,
    Blocked,
    WrongRoute,
    MissingContext,
    Cancelled,
    TooManyImages,
    TooLong,
}

#[repr(C)]
pub struct Decision {
    pub outcome: Outcome,
    pub path: PromptPath,
    pub route: Route,
    pub images: isize,
}

pub struct Submission<'a> {
    pub composition: Composition,
    pub policy: RequestPolicy,
    pub limit: Size,
    pub history: &'a [ContextTurn],
    pub frozen: &'a [TurnId],
    pub preview: bool,
}

impl Submission<'_> {
    /// The callback receives indices into the immutable history snapshot. The
    /// count returned by the platform uses its native grapheme segmentation.
    pub fn run(
        self,
        mut prompt: impl FnMut(Step, &[usize], &mut [Size]) -> Option<Size>,
    ) -> Decision {
        use Outcome::*;
        use PromptPath::*;
        let path = andthen_prompt_path(self.composition);
        let route = andthen_request_route(self.policy);
        let mut decision = Decision {
            outcome: Blocked,
            path,
            route,
            images: 0,
        };
        if !matches!(path, Template | Clipboard | Replay | FollowUp) {
            return decision;
        }
        if !matches!(
            (path, route),
            (Replay, Route::Replay)
                | (
                    Template | Clipboard | FollowUp,
                    Route::Default | Route::Direct
                )
        ) {
            decision.outcome = WrongRoute;
            return decision;
        }
        let mut turns = self.history.to_vec();
        if !select(&mut turns, (path == Replay).then_some(self.frozen)) {
            decision.outcome = MissingContext;
            return decision;
        }
        let indices: Vec<_> = turns
            .iter()
            .enumerate()
            .filter_map(|(i, t)| t.included.then_some(i))
            .collect();
        let steps: &[Step] = match path {
            Replay => &[Step::Replay],
            FollowUp => &[Step::Question],
            Clipboard if self.preview => &[Step::Placeholder],
            Clipboard => &[Step::Placeholder, Step::Read, Step::Expand],
            _ => &[Step::Expand],
        };
        let mut history = vec![Size::default(); indices.len()];
        for &step in steps {
            let Some(size) = prompt(step, &indices, &mut history) else {
                decision.outcome = Cancelled;
                return decision;
            };
            if step == Step::Read {
                continue;
            }
            let fit = budget(self.limit, size, history.iter().copied());
            decision.images = fit.images;
            if !fit.fits_images {
                decision.outcome = TooManyImages;
                return decision;
            }
            if !fit.fits_characters {
                decision.outcome = TooLong;
                return decision;
            }
        }
        decision.outcome = Ready;
        decision
    }
}

// Native codecs own the bytes. Rust owns the wire identity, conversion cache
// and write order. Handles are scoped to this request, never process-wide.
#[repr(u32)]
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum MediaStep {
    Load,
    Write,
    BindHistory,
    BindPrompt,
}
#[repr(C)]
#[derive(Default)]
pub struct MediaReply {
    pub source: usize,
    pub converted: bool,
    pub ok: bool,
}

pub fn prepare(
    rows: &mut [RequestImage],
    history: usize,
    mut port: impl FnMut(MediaStep, usize, usize, usize) -> MediaReply,
) -> bool {
    use MediaStep::*;
    if !attachments::plan(rows, history) {
        return false;
    }
    // Validate the entire batch before making the first write.
    let mut converted = vec![false; rows.len()];
    for (i, r) in rows.iter().enumerate() {
        if r.snapshot != i {
            continue;
        }
        let reply = port(Load, i, i, r.source);
        if !reply.ok {
            return false;
        }
        converted[i] = reply.converted;
    }
    let mut saved = vec![0; rows.len()];
    for (i, r) in rows.iter().enumerate() {
        let mut source = r.source;
        if r.action != attachments::HISTORY
            && (r.action == attachments::NEW || converted[r.snapshot])
        {
            if saved[r.snapshot] == 0 {
                let reply = port(Write, i, r.snapshot, 0);
                if !reply.ok || reply.source == 0 {
                    return false;
                }
                saved[r.snapshot] = reply.source;
            }
            source = saved[r.snapshot];
        }
        let binding = if i < history { BindHistory } else { BindPrompt };
        if !port(binding, i, r.snapshot, source).ok {
            return false;
        }
    }
    true
}

use andthen_core::intelligence::request::{Call, Directive, Input, andthen_call_step, event};

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Opening {
    Record,
    Publish,
    ClearQuestion,
    ClearFields,
    RetireInput,
}

#[repr(C)]
pub struct Feedback {
    pub state: Call,
    pub revision: isize,
    pub same_question: bool,
    pub current: bool,
}

/// Claim the session before invoking the synchronous store. Store notifications
/// can reenter stop or change settings, so the adapter always reports the
/// actual session state after returning, not a copy of the pre-write claim.
pub fn open(
    state: Call,
    mut input: Input,
    mut perform: impl FnMut(Opening, Call) -> Feedback,
) -> Directive {
    use Directive::*;
    use Opening::*;
    let claim = andthen_call_step(state, event::PREPARED, input);
    if claim.directive != Persist {
        return claim.directive;
    }
    let written = perform(Record, claim.state);
    if !written.current {
        return Ignore;
    }
    input.revision = written.revision;
    input.same_question = written.same_question;
    let commit = andthen_call_step(written.state, event::DURABLE, input);
    if !matches!(commit.directive, Transmit | Stop) {
        return Ignore;
    }
    let mut result = commit.directive;
    for (enabled, step) in [
        (true, Publish),
        (commit.clear_question, ClearQuestion),
        (commit.clear_fields, ClearFields),
        (commit.retire_input, RetireInput),
    ] {
        if !enabled {
            continue;
        }
        let feedback = perform(step, commit.state);
        if !feedback.current
            || feedback.state.id != commit.state.id
            || feedback.state.stage != commit.state.stage
        {
            return Ignore;
        }
        if feedback.revision != commit.state.revision {
            result = Stop;
        }
    }
    result
}

// One execution belongs to one session. Capture may complete after Stop,
// so never release ownership, prepare media or contact the service until the
// actual completion for the expected turn arrives.
pub(super) struct Execution {
    input: Input,
    pub(super) question: String,
    capture: bool,
}

#[repr(u32)]
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Work {
    Ignore,
    Capture,
    Prepare,
    Transmit,
    Changed,
    Stop,
}
use super::session::Draft;

impl Draft {
    pub fn begin(&mut self, input: Input, capture: bool) -> Work {
        if self.step(event::BEGIN, input).directive != Directive::Accept {
            return Work::Ignore;
        }
        self.execution = Some(Execution {
            input,
            question: self.question.clone(),
            capture,
        });
        if capture {
            Work::Capture
        } else {
            Work::Prepare
        }
    }

    pub fn captured(&mut self, id: super::TurnId, revision: isize) -> Work {
        let Some(job) = self
            .execution
            .as_mut()
            .filter(|job| job.input.id == id && job.capture)
        else {
            return Work::Ignore;
        };
        // Inspect, do not claim the write until media preparation completes.
        let input = Input {
            revision,
            ..job.input
        };
        match andthen_call_step(self.call, event::PREPARED, input).directive {
            Directive::Persist => {
                job.capture = false;
                Work::Prepare
            }
            Directive::SettingsChanged => Work::Changed,
            _ => Work::Ignore,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_cannot_be_skipped_or_replayed_after_cancel() {
        let id = TurnId { bytes: [1; 16] };
        let other = TurnId { bytes: [2; 16] };
        let input = Input {
            id,
            revision: 5,
            retry: false,
            first: true,
            prompt_input: true,
            same_question: false,
        };
        let mut s = Draft::new(id);
        assert_eq!(s.begin(input, true), Work::Capture);
        assert_eq!(s.captured(other, 5), Work::Ignore);
        assert_eq!(s.captured(id, 6), Work::Changed);
        assert_eq!(s.step(event::CANCEL, input).directive, Directive::Wait);
        assert_eq!(s.captured(id, 5), Work::Ignore);
        assert_eq!(s.begin(input, false), Work::Ignore);
        assert_eq!(s.step(event::END, input).directive, Directive::Accept);
        assert_eq!(s.begin(input, true), Work::Capture);
        assert_eq!(s.captured(id, 5), Work::Prepare);
        assert_eq!(s.captured(id, 5), Work::Ignore);
    }

    fn submission() -> Submission<'static> {
        Submission {
            composition: Composition {
                initial: true,
                current_template: true,
                target: true,
                clipboard: true,
                ..Default::default()
            },
            policy: RequestPolicy {
                available: true,
                ..Default::default()
            },
            limit: Size {
                images: 1,
                characters: 10,
            },
            history: &[],
            frozen: &[],
            preview: false,
        }
    }

    #[test]
    fn clipboard_access_requires_an_explicit_and_valid_send() {
        use Step::*;
        for (preview, probe, actual, expected, steps) in [
            (true, 1, 100, Outcome::Ready, vec![Placeholder]),
            (false, 11, 1, Outcome::TooLong, vec![Placeholder]),
            (
                false,
                1,
                11,
                Outcome::TooLong,
                vec![Placeholder, Read, Expand],
            ),
            (
                false,
                1,
                10,
                Outcome::Ready,
                vec![Placeholder, Read, Expand],
            ),
        ] {
            let mut attempt = submission();
            attempt.preview = preview;
            let mut seen = vec![];
            let result = attempt.run(|step, _, _| {
                seen.push(step);
                Some(Size {
                    images: 0,
                    characters: if step == Placeholder { probe } else { actual },
                })
            });
            assert_eq!(result.outcome, expected);
            assert_eq!(seen, steps);
        }
    }

    #[test]
    fn replay_uses_only_the_original_history_and_rechecks_it_before_expansion() {
        let id = TurnId { bytes: [1; 16] };
        let extra = TurnId { bytes: [2; 16] };
        let turn = ContextTurn {
            id,
            complete: true,
            has_answer: true,
            excluded: true,
            included: false,
        };
        let turns = [
            turn,
            ContextTurn {
                id: extra,
                excluded: false,
                ..turn
            },
        ];
        let frozen = [id];
        let replay = || Submission {
            history: &turns,
            frozen: &frozen,
            composition: Composition {
                retry: true,
                clipboard: true,
                ..Default::default()
            },
            policy: RequestPolicy {
                retry: true,
                available: true,
                belongs: true,
                same_model: true,
                same_endpoint: true,
                ..Default::default()
            },
            ..submission()
        };
        let result = replay().run(|step, selected, history| {
            assert_eq!(step, Step::Replay);
            assert_eq!(selected, [0]);
            history[0].characters = 9;
            Some(Size {
                images: 0,
                characters: 2,
            })
        });
        assert_eq!(result.outcome, Outcome::TooLong);
        let mut changed = replay();
        changed.policy.same_endpoint = false;
        assert_eq!(changed.run(|_, _, _| panic!()).outcome, Outcome::WrongRoute);
        let mut missing = replay();
        missing.history = &turns[1..];
        assert_eq!(
            missing.run(|_, _, _| panic!()).outcome,
            Outcome::MissingContext
        );
    }

    #[test]
    fn media_validates_before_writes_and_keeps_old_turn_ids() {
        use MediaStep::*;
        let image = RequestImage {
            source: 1,
            inline_bytes: false,
            action: 0,
            snapshot: 0,
        };
        let mut rows = [
            image,
            image,
            image,
            RequestImage {
                inline_bytes: true,
                ..image
            },
        ];
        let mut events = vec![];
        assert!(!prepare(&mut rows, 1, |step, i, _, _| {
            assert_eq!(step, Load);
            MediaReply {
                ok: i != 3,
                ..Default::default()
            }
        }));
        assert!(prepare(&mut rows, 1, |step, i, snapshot, source| {
            events.push((step, i, snapshot, source));
            MediaReply {
                source: i + 2,
                converted: true,
                ok: true,
            }
        }));
        assert_eq!(
            events,
            [
                (Load, 0, 0, 1),
                (Load, 3, 3, 1),
                (BindHistory, 0, 0, 1),
                (Write, 1, 0, 0),
                (BindPrompt, 1, 0, 3),
                (BindPrompt, 2, 0, 3),
                (Write, 3, 3, 0),
                (BindPrompt, 3, 3, 5),
            ]
        );
    }

    #[test]
    fn recording_failure_and_reentrant_stop_cannot_reach_transport() {
        use Opening::*;
        let id = TurnId { bytes: [1; 16] };
        let input = Input {
            id,
            revision: 2,
            retry: false,
            first: true,
            prompt_input: true,
            same_question: false,
        };
        let idle = Call {
            id,
            stage: 0,
            revision: 0,
            retry: false,
        };
        let start = andthen_call_step(idle, event::BEGIN, input).state;
        assert_eq!(
            open(
                start,
                Input {
                    revision: 3,
                    ..input
                },
                |_, _| panic!()
            ),
            Directive::SettingsChanged
        );
        for (written, cancel, expected) in [
            (false, false, Directive::Ignore),
            (true, true, Directive::Stop),
            (true, false, Directive::Transmit),
        ] {
            let mut seen = vec![];
            let decision = open(start, input, |step, state| {
                seen.push(step);
                let state = if cancel && step == Record {
                    andthen_call_step(state, event::CANCEL, input).state
                } else {
                    state
                };
                Feedback {
                    state,
                    revision: 2,
                    same_question: false,
                    current: written,
                }
            });
            assert_eq!(decision, expected);
            assert_eq!(
                seen,
                if written {
                    vec![Record, Publish, ClearFields, RetireInput]
                } else {
                    vec![Record]
                }
            );
        }
    }
}
