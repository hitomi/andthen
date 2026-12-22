//! Per-session submission policy. A retry replays the original request and
//! never consults today's template, question or clipboard.
use super::conversation::TurnId;

#[repr(C)]
#[derive(Default)]
pub struct Composition {
    pub retry: bool,
    pub unsaved: bool,
    pub target: bool,
    pub services: bool,
    pub initial: bool,
    pub current_template: bool,
    pub multiple: bool,
    pub accepts_multiple: bool,
    pub blank: bool,
    pub clipboard: bool,
}

#[repr(u32)]
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum PromptPath {
    Template,
    Clipboard,
    FollowUp,
    Replay,
    Unsaved,
    MissingService,
    MissingTarget,
    StaleTemplate,
    UnsupportedImages,
    Blank,
}

pub fn andthen_prompt_path(input: Composition) -> PromptPath {
    use PromptPath::*;
    match input {
        _ if input.unsaved => Unsaved,
        // Retry target and context validity are checked against the frozen
        // turn by request_route and conversation_context, not the draft.
        _ if input.retry => Replay,
        _ if !input.target && !input.services => MissingService,
        _ if !input.target => MissingTarget,
        _ if !input.initial && input.blank => Blank,
        _ if !input.initial => FollowUp,
        _ if !input.current_template => StaleTemplate,
        _ if input.multiple && !input.accepts_multiple => UnsupportedImages,
        _ if input.clipboard => Clipboard,
        _ => Template,
    }
}

// Integer tags cross the C boundary as data. Never accept an unchecked
// foreign discriminant as a Rust enum.
mod stage {
    pub const IDLE: u32 = 0;
    pub const PREPARING: u32 = 1;
    pub const CANCELLING: u32 = 2;
    pub const PERSISTING: u32 = 3;
    pub const CANCEL_COMMIT: u32 = 4;
    pub const STREAMING: u32 = 5;
    pub const FINISHING: u32 = 6;
}

pub mod event {
    pub const BEGIN: u32 = 0;
    pub const CURRENT: u32 = 1;
    pub const PREPARED: u32 = 2;
    pub const DURABLE: u32 = 3;
    pub const CANCEL: u32 = 4;
    pub const FINISH: u32 = 5;
    pub const END: u32 = 6;
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Call {
    pub id: TurnId,
    pub revision: isize,
    pub stage: u32,
    pub retry: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Input {
    pub id: TurnId,
    pub revision: isize,
    pub retry: bool,
    pub first: bool,
    pub prompt_input: bool,
    pub same_question: bool,
}

#[repr(u32)]
#[derive(Debug, PartialEq, Eq)]
pub enum Directive {
    Ignore,
    Accept,
    SettingsChanged,
    Persist,
    Transmit,
    Wait,
    Stop,
}

#[repr(C)]
pub struct Transition {
    pub state: Call,
    pub directive: Directive,
    pub clear_question: bool,
    pub clear_fields: bool,
    pub retire_input: bool,
}

pub fn andthen_call_step(call: Call, event: u32, input: Input) -> Transition {
    use Directive::*;
    use event::*;
    use stage::*;

    let mut result = Transition {
        state: call,
        directive: Ignore,
        clear_question: false,
        clear_fields: false,
        retire_input: false,
    };
    let next = &mut result.state;
    result.directive = match (call.stage, event) {
        (IDLE, BEGIN) => {
            *next = Call {
                id: input.id,
                revision: input.revision,
                stage: PREPARING,
                retry: input.retry,
            };
            Accept
        }
        (IDLE, _) => Ignore,
        _ if call.id != input.id => Ignore,
        (_, CURRENT) => Accept,
        (PREPARING, PREPARED) if input.revision != call.revision => SettingsChanged,
        (PREPARING, PREPARED) => {
            next.stage = PERSISTING;
            Persist
        }
        // The adapter may access credentials and start transport only upon
        // a Transmit decision after the durable write has succeeded.
        (PERSISTING | CANCEL_COMMIT, DURABLE) => {
            next.stage = STREAMING;
            result.clear_fields = !call.retry;
            result.clear_question =
                !call.retry && (!input.first || input.prompt_input) && input.same_question;
            result.retire_input = input.first;
            if call.stage == CANCEL_COMMIT || input.revision != call.revision {
                Stop
            } else {
                Transmit
            }
        }
        // A capture save can be non-cancellable. Retain exclusive ownership
        // until it unwinds so an immediate retry cannot save twice.
        (PREPARING, CANCEL) => {
            next.stage = CANCELLING;
            Wait
        }
        (PERSISTING, CANCEL) => {
            next.stage = CANCEL_COMMIT;
            Wait
        }
        (STREAMING, CANCEL) => Stop,
        (STREAMING, FINISH) => {
            next.stage = FINISHING;
            Accept
        }
        (PREPARING | CANCELLING | PERSISTING | CANCEL_COMMIT | FINISHING, END) => {
            next.stage = IDLE;
            Accept
        }
        _ => Ignore,
    };
    result
}

#[cfg(test)]
mod tests {
    use super::{event::*, *};

    fn input(id: u8) -> Input {
        Input {
            id: TurnId { bytes: [id; 16] },
            revision: 1,
            retry: false,
            first: true,
            prompt_input: true,
            same_question: true,
        }
    }

    fn start(input: Input) -> Call {
        let idle = Call {
            id: input.id,
            revision: 0,
            stage: stage::IDLE,
            retry: false,
        };
        let started = andthen_call_step(idle, BEGIN, input);
        assert_eq!(started.directive, Directive::Accept);
        started.state
    }

    #[test]
    fn replay_does_not_request_clipboard_or_clear_new_draft() {
        let path = andthen_prompt_path(Composition {
            retry: true,
            unsaved: false,
            target: false,
            services: false,
            initial: true,
            current_template: false,
            multiple: true,
            accepts_multiple: false,
            blank: true,
            clipboard: true,
        });
        assert_eq!(path, PromptPath::Replay);
        let replay = Input {
            retry: true,
            first: false,
            ..input(1)
        };
        let prepared = andthen_call_step(start(replay), PREPARED, replay);
        let committed = andthen_call_step(prepared.state, DURABLE, replay);
        assert_eq!(committed.directive, Directive::Transmit);
        assert!(!committed.clear_question && !committed.clear_fields && !committed.retire_input);
    }

    #[test]
    fn uncommitted_capture_owns_slot_until_cleanup_and_cannot_send() {
        let a = input(1);
        let preparing = start(a);
        assert_eq!(
            andthen_call_step(preparing, DURABLE, a).directive,
            Directive::Ignore
        );
        let changed = Input { revision: 2, ..a };
        assert_eq!(
            andthen_call_step(preparing, PREPARED, changed).directive,
            Directive::SettingsChanged
        );
        let cancelled = andthen_call_step(preparing, CANCEL, a);
        assert_eq!(cancelled.directive, Directive::Wait);
        assert_eq!(
            andthen_call_step(cancelled.state, PREPARED, a).directive,
            Directive::Ignore
        );
        assert_eq!(
            andthen_call_step(cancelled.state, BEGIN, input(2)).directive,
            Directive::Ignore
        );
        let idle = andthen_call_step(cancelled.state, END, a);
        assert_eq!(
            andthen_call_step(idle.state, BEGIN, input(2)).directive,
            Directive::Accept
        );
        let persisting = andthen_call_step(preparing, PREPARED, a);
        assert_eq!(persisting.directive, Directive::Persist);
        let late = andthen_call_step(persisting.state, CANCEL, a);
        assert_eq!(
            andthen_call_step(late.state, DURABLE, a).directive,
            Directive::Stop
        );
        assert_eq!(
            andthen_call_step(persisting.state, DURABLE, changed).directive,
            Directive::Stop
        );
    }

    #[test]
    fn stopping_a_stream_releases_slot_and_rejects_its_late_callbacks() {
        let a = input(1);
        let prepared = andthen_call_step(start(a), PREPARED, a);
        let committed = andthen_call_step(prepared.state, DURABLE, a);
        assert_eq!(committed.directive, Directive::Transmit);
        assert!(committed.clear_question && committed.clear_fields && committed.retire_input);
        let stopped = andthen_call_step(committed.state, CANCEL, a);
        assert_eq!(stopped.directive, Directive::Stop);
        let finalizing = andthen_call_step(stopped.state, FINISH, a);
        let idle = andthen_call_step(finalizing.state, END, a);
        let next = andthen_call_step(idle.state, BEGIN, input(2));
        assert_eq!(next.directive, Directive::Accept);
        for event in [CURRENT, PREPARED, DURABLE, CANCEL, FINISH, END] {
            assert_eq!(
                andthen_call_step(next.state, event, a).directive,
                Directive::Ignore
            );
        }
    }
}
