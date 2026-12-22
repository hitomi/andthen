//! One owner for capture, media, publication, transport and checkpoints.
//! No mutable borrow of a session crosses even a synchronous notification.

use super::{
    Stream, StreamEvent, TurnId,
    archive::{Journal, Status},
    session::Session,
    submission::{self, Feedback, Opening, Work},
};
use andthen_core::intelligence::{
    Phase,
    request::{Directive, Input, event},
};

use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Pull,
    Begin,
    Captured,
    Ready,
    Cancel,
    Abort,
    Remove,
    Stream(StreamEvent),
    Written(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Op {
    Start,
    Capture,
    Captured,
    Prepare,
    Record,
    Publish,
    ClearQuestion,
    ClearFields,
    RetireInput,
    Send,
    Cancel,
    Changed,
    Failure,
    Stopped,
    End,
    Append,
    Schedule(u32),
    Progress,
    Claim,
    Finalize(Phase),
    Write,
    Saved,
    Unsaved,
    Notify,
}

pub(super) struct Event {
    pub input: Input,
    pub kind: Kind,
    pub now: f64,
    pub capture: bool,
    pub english: bool,
}
#[derive(Clone, Copy, Default)]
pub(super) struct Receipt {
    pub revision: isize,
    pub current: bool,
    pub ok: bool,
    pub tip: bool,
}
pub(super) trait Port {
    fn send(&mut self, op: Op, text: &str, record: Option<&Journal>) -> Receipt;
    fn stage(
        &mut self,
        session: &Session,
        turn: TurnId,
        json: &str,
        english: bool,
    ) -> Option<Journal>;
    fn emit(&mut self, op: Op) -> Receipt {
        self.send(op, "", None)
    }
}

pub(super) struct Run {
    input: Input,
    phase: Cell<Work>,
    stream: Stream,
}
impl Run {
    fn alive(&self, s: &Session) -> bool {
        s.running
            .borrow()
            .as_deref()
            .is_some_and(|run| std::ptr::eq(self, run))
    }
    fn claim(&self, s: &Session, kind: u32) -> Directive {
        s.draft.borrow_mut().step(kind, self.input).directive
    }
    fn end(&self, s: &Session, port: &mut dyn Port) {
        if self.alive(s) && self.claim(s, event::END) == Directive::Accept {
            s.running.borrow_mut().take();
            port.emit(Op::End);
        }
    }
    fn fail(&self, s: &Session, port: &mut dyn Port, reason: Op, message: &str) {
        if !self.alive(s) {
            return;
        }
        port.send(reason, message, None);
        self.end(s, port);
    }
    fn ready(&self, s: &Session, port: &mut dyn Port, e: &Event, json: &str) {
        if self.phase.replace(Work::Ignore) != Work::Prepare {
            return;
        }
        let state = s.draft.borrow().call;
        let mut staged = None;
        let mut failed = false;
        let input = Input {
            revision: e.input.revision,
            ..self.input
        };
        let decision = submission::open(state, input, |step, claim| {
            if matches!(step, Opening::Record | Opening::Publish) {
                s.draft.borrow_mut().call = claim;
            }
            let receipt = match step {
                Opening::Record => {
                    staged = port.stage(s, self.input.id, json, e.english);
                    let receipt = if let Some(journal) = staged.as_ref() {
                        port.send(Op::Record, "", Some(journal))
                    } else {
                        Receipt::default()
                    };
                    failed = !receipt.ok;
                    receipt
                }
                Opening::Publish => {
                    if let Some(record) = staged.as_mut() {
                        record.publish(s, self.input.id);
                        if let Some(turn) = record.turns.last_mut() {
                            let turn = std::sync::Arc::make_mut(turn);
                            turn.inputs = None;
                            turn.positions.clear();
                        }
                    }
                    *s.journal.borrow_mut() = staged.take();
                    // The journal now owns the checked image identities. Retries
                    // never consult the draft or retain its annotation buffers.
                    s.batch.take();
                    self.stream.timeline.borrow_mut().update(
                        self.input.id,
                        StreamEvent::Checkpoint,
                        "",
                        e.now,
                    );
                    self.phase.set(Work::Transmit);
                    port.emit(Op::Publish)
                }
                Opening::ClearQuestion => {
                    s.draft.borrow_mut().set_question("");
                    port.emit(Op::ClearQuestion)
                }
                Opening::ClearFields => {
                    if let Some(e) = s.editor.borrow_mut().as_mut() {
                        e.fields.clear();
                        e.arguments.clear();
                    }
                    port.emit(Op::ClearFields)
                }
                Opening::RetireInput => port.emit(Op::RetireInput),
            };
            let draft = s.draft.borrow();
            Feedback {
                state: draft.call,
                revision: receipt.revision,
                current: self.alive(s) && receipt.current && receipt.ok,
                same_question: draft
                    .execution
                    .as_ref()
                    .is_some_and(|job| job.question == draft.question),
            }
        });
        if !self.alive(s) {
            return;
        }
        match decision {
            Directive::Transmit => {
                port.emit(Op::Send);
            }
            Directive::Stop => self.stream(s, port, StreamEvent::Stop, "", e.now),
            Directive::SettingsChanged => self.fail(s, port, Op::Changed, ""),
            _ if failed => self.fail(s, port, Op::Failure, ""),
            _ => self.fail(s, port, Op::Stopped, ""),
        }
    }

    fn stream(&self, s: &Session, port: &mut dyn Port, kind: StreamEvent, text: &str, now: f64) {
        if self.phase.get() != Work::Transmit {
            return;
        }
        let id = self.input.id;
        self.stream.drive(id, kind, text, now, |effect, delta| {
            if !self.alive(s) {
                return Receipt::default();
            }
            let mut reply = match effect {
                Op::Claim => {
                    if self.claim(s, event::FINISH) != Directive::Accept {
                        return Receipt::default();
                    }
                    port.emit(Op::Claim)
                }
                Op::Finalize(phase) => {
                    let status = match phase {
                        Phase::Complete => Status::Complete,
                        Phase::Stopped => Status::Stopped,
                        _ if s
                            .transcript
                            .access()
                            .rows
                            .last()
                            .is_some_and(|row| !row.answer.trim().is_empty()) =>
                        {
                            Status::Interrupted
                        }
                        _ => Status::Failed,
                    };
                    let mut message = text;
                    if phase == Phase::Empty {
                        message = if s.journal.borrow().as_ref().is_some_and(|a| a.english) {
                            "The service returned no text."
                        } else {
                            "服务没有返回文字内容。"
                        };
                    }
                    let failure = (status == Status::Failed).then(|| message.to_owned());
                    {
                        let mut transcript = s.transcript.access();
                        let Some(row) = transcript.rows.last() else {
                            return Receipt::default();
                        };
                        let complete = status == Status::Complete;
                        let Some(archive) = s.journal.borrow_mut().as_mut().map(|j| {
                            let issue = match status {
                                Status::Stopped if j.english => "Stopped",
                                Status::Stopped => "已停止",
                                _ => message,
                            };
                            (j.update(id, status, &row.answer, failure), issue)
                        }) else {
                            return Receipt::default();
                        };
                        if !archive.0 {
                            return Receipt::default();
                        }
                        transcript.finish(id, complete, archive.1.to_owned());
                    }
                    port.send(effect, message, None)
                }
                Op::Write => {
                    let Some(snapshot) = s.checkpoint() else {
                        return Receipt::default();
                    };
                    port.send(Op::Write, "", Some(&snapshot))
                }
                _ => port.send(effect, delta, None),
            };
            reply.current &= self.alive(s);
            reply
        });
        if matches!(
            kind,
            StreamEvent::Complete | StreamEvent::Stop | StreamEvent::Fail
        ) {
            self.end(s, port);
        }
    }
}

impl Session {
    pub(super) fn perform(&self, e: Event, text: &str, port: &mut dyn Port) {
        if e.kind == Kind::Begin {
            let phase = self.draft.borrow_mut().begin(e.input, e.capture);
            if phase == Work::Ignore {
                return;
            }
            let mut stream = Stream::new(e.input.id, e.now);
            stream.transcript = self.transcript.clone();
            let run = Rc::new(Run {
                input: e.input,
                phase: Cell::new(phase),
                stream,
            });
            *self.running.borrow_mut() = Some(run.clone());
            if port.emit(Op::Start).current && run.alive(self) {
                if run.phase.get() == Work::Stop {
                    run.fail(self, port, Op::Stopped, "");
                } else {
                    port.emit(if phase == Work::Capture {
                        Op::Capture
                    } else {
                        Op::Prepare
                    });
                }
            }
            return;
        }
        let Some(job) = self
            .running
            .borrow()
            .clone()
            .filter(|j| j.input.id == e.input.id)
        else {
            return;
        };
        match e.kind {
            Kind::Remove => {
                self.running.borrow_mut().take();
                port.emit(Op::Cancel);
            }
            Kind::Cancel => match job.claim(self, event::CANCEL) {
                Directive::Stop => {
                    port.emit(Op::Cancel);
                    job.stream(self, port, StreamEvent::Stop, "", e.now);
                }
                Directive::Wait => {
                    if job.phase.get() != Work::Ignore {
                        job.phase.set(Work::Stop);
                    }
                    port.emit(Op::Cancel);
                }
                _ => (),
            },
            Kind::Captured if matches!(job.phase.get(), Work::Capture | Work::Stop) => {
                if !port.emit(Op::Captured).current || !job.alive(self) {
                    return;
                }
                let next = self
                    .draft
                    .borrow_mut()
                    .captured(e.input.id, e.input.revision);
                job.phase.set(next);
                match next {
                    Work::Prepare => {
                        port.emit(Op::Prepare);
                    }
                    Work::Changed => job.fail(self, port, Op::Changed, ""),
                    _ => job.fail(self, port, Op::Stopped, ""),
                }
            }
            Kind::Abort if job.phase.get() != Work::Transmit => {
                let issue = if job.phase.get() == Work::Stop || text.is_empty() {
                    Op::Stopped
                } else {
                    Op::Failure
                };
                job.fail(self, port, issue, text);
            }
            Kind::Ready if job.phase.get() == Work::Stop => job.fail(self, port, Op::Stopped, ""),
            Kind::Ready if job.phase.get() == Work::Prepare => job.ready(self, port, &e, text),
            Kind::Stream(signal) => job.stream(self, port, signal, text, e.now),
            Kind::Written(ok) if job.stream.written(e.input.id) => {
                port.emit(if ok { Op::Saved } else { Op::Unsaved });
            }
            _ => (),
        }
    }
}

// The host holds a lease on this session and all input spans until return.
// Callback spans, including the journal, cannot escape the synchronous call.

#[cfg(test)]
mod tests {
    use super::*;
    use Op::*;
    use serde_json::json;

    const CHAT: TurnId = TurnId { bytes: [1; 16] };
    const TURN: TurnId = TurnId { bytes: [2; 16] };
    const NEXT: TurnId = TurnId { bytes: [3; 16] };
    fn event(kind: Kind, id: TurnId) -> Event {
        Event {
            input: Input {
                id,
                revision: 4,
                retry: false,
                first: true,
                prompt_input: true,
                same_question: false,
            },
            kind,
            now: 1.,
            capture: false,
            english: false,
        }
    }
    fn prepared() -> String {
        json!({"id":uuid::Uuid::from_bytes(CHAT.bytes).to_string(),"origin":"截图",
            "template":{"id":"00000000-0000-4000-8000-000000000000","name":"自由提问","body":"{{input}}"},
            "turns":[{"id":uuid::Uuid::from_bytes(TURN.bytes).to_string(),"created":100.,
                "target":{"service":"本机","model":{"name":"示例","id":"00000000-0000-4000-8000-000000000001"}},
                "prompt":{"before":"你好","after":"","images":[]},"status":"生成中","answer":"",
                "context":[],"sources":[]}]
        }).to_string()
    }
    #[derive(Default)]
    struct Adapter {
        log: Vec<Op>,
        fail: Option<Op>,
    }
    impl Port for Adapter {
        fn stage(
            &mut self,
            session: &Session,
            turn: TurnId,
            json: &str,
            english: bool,
        ) -> Option<Journal> {
            Journal::stage(session, turn, json, english)
        }
        fn send(&mut self, op: Op, _: &str, record: Option<&Journal>) -> Receipt {
            assert_eq!(record.is_some(), matches!(op, Record | Write));
            self.log.push(op);
            Receipt {
                revision: 4,
                current: true,
                ok: self.fail != Some(op),
                tip: false,
            }
        }
    }

    #[test]
    fn failed_admission_cannot_advance_or_erase_the_draft() {
        let s = Session::new(CHAT);
        let mut adapter = Adapter {
            fail: Some(Record),
            ..Default::default()
        };
        s.draft.borrow_mut().set_question("尚未发送");
        s.perform(event(Kind::Begin, TURN), "", &mut adapter);
        s.perform(event(Kind::Ready, TURN), &prepared(), &mut adapter);
        assert_eq!(adapter.log, [Start, Prepare, Record, Failure, End]);
        assert_eq!(s.draft.borrow().question, "尚未发送");
        assert!(s.checkpoint().is_none());
        assert!(s.running.borrow().is_none());
        adapter.log.clear();
        s.perform(event(Kind::Begin, TURN), "", &mut adapter);
        s.perform(
            Event {
                input: Input {
                    revision: 5,
                    ..event(Kind::Ready, TURN).input
                },
                ..event(Kind::Ready, TURN)
            },
            &prepared(),
            &mut adapter,
        );
        assert_eq!(adapter.log, [Start, Prepare, Changed, End]);
    }

    #[test]
    fn progress_and_terminal_answers_remain_bound_to_the_transmitting_turn() {
        let s = Session::new(CHAT);
        let mut adapter = Adapter {
            fail: Some(Write),
            ..Default::default()
        };
        s.draft.borrow_mut().set_question("你好");
        s.perform(event(Kind::Begin, TURN), "", &mut adapter);
        s.perform(event(Kind::Ready, TURN), &prepared(), &mut adapter);
        assert_eq!(
            adapter.log,
            [
                Start,
                Prepare,
                Record,
                Publish,
                ClearQuestion,
                ClearFields,
                RetireInput,
                Send
            ]
        );
        assert!(s.draft.borrow().question.is_empty());
        adapter.log.clear();
        s.perform(
            event(Kind::Stream(StreamEvent::Delta), TURN),
            "开头",
            &mut adapter,
        );
        s.perform(
            event(Kind::Stream(StreamEvent::Delta), TURN),
            "\0中段",
            &mut adapter,
        );
        s.perform(
            Event {
                now: 7.,
                ..event(Kind::Stream(StreamEvent::Tick), TURN)
            },
            "",
            &mut adapter,
        );
        s.perform(
            event(Kind::Stream(StreamEvent::Delta), TURN),
            "结尾",
            &mut adapter,
        );
        s.perform(event(Kind::Cancel, TURN), "", &mut adapter);
        assert_eq!(
            adapter.log,
            [
                Append,
                Schedule(32),
                Append,
                Progress,
                Schedule(32),
                Cancel,
                Claim,
                Finalize(Phase::Stopped),
                Write,
                Unsaved,
                End
            ]
        );
        let state = s.transcript.access();
        assert_eq!(state.rows[0].answer.as_str(), "开头\0中段结尾");
        assert!(!state.rows[0].complete && !state.rows[0].running);
        drop(state);
        assert!(s.checkpoint().is_some());
        adapter.log.clear();
        s.perform(event(Kind::Begin, NEXT), "", &mut adapter);
        for kind in [
            Kind::Stream(StreamEvent::Delta),
            Kind::Stream(StreamEvent::Complete),
            Kind::Written(true),
            Kind::Written(false),
            Kind::Cancel,
        ] {
            s.perform(event(kind, TURN), "迟到", &mut adapter);
        }
        assert_eq!(adapter.log, [Start, Prepare]);
        s.perform(event(Kind::Remove, NEXT), "", &mut adapter);
        s.perform(event(Kind::Ready, NEXT), &prepared(), &mut adapter);
        assert_eq!(adapter.log, [Start, Prepare, Cancel]);
    }

    #[test]
    fn cancellation_waits_for_capture_and_never_resumes_media() {
        let s = Session::new(CHAT);
        let mut adapter = Adapter::default();
        s.perform(
            Event {
                capture: true,
                ..event(Kind::Begin, TURN)
            },
            "",
            &mut adapter,
        );
        s.perform(event(Kind::Cancel, TURN), "", &mut adapter);
        s.perform(event(Kind::Begin, NEXT), "", &mut adapter);
        s.perform(event(Kind::Captured, TURN), "", &mut adapter);
        assert_eq!(
            adapter.log,
            [Start, Capture, Cancel, Captured, Stopped, End]
        );
        assert!(s.running.borrow().is_none());
    }
}
