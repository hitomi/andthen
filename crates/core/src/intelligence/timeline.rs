//! One answer, from durable submission to its last flush. Only unrendered
//! deltas live here. Rust Application owns the transcript, timers and writes.
use super::conversation::TurnId;

const FRAME_MS: u32 = 32;
const CHECKPOINT_SECONDS: f64 = 4.0;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
#[repr(u32)]
pub enum Phase {
    Rejected,
    Running,
    Complete,
    Stopped,
    Failed,
    Empty,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum StreamEvent {
    Delta,
    Tick,
    Complete,
    Stop,
    Fail,
    Checkpoint,
}

pub struct Timeline {
    id: TurnId,
    phase: Phase,
    received: bool,
    text: bool,
    scheduled: bool,
    last_written: f64,
    pending: String,
    visible: String,
}

pub struct Update {
    pub phase: Phase,
    pub delay_ms: u32,
    pub checkpoint: bool,
}

impl Update {
    const REJECTED: Self = Self {
        phase: Phase::Rejected,
        delay_ms: 0,
        checkpoint: false,
    };
}

impl Timeline {
    pub fn new(id: TurnId, now: f64) -> Self {
        Self {
            id,
            phase: Phase::Running,
            received: false,
            text: false,
            scheduled: false,
            last_written: now,
            pending: String::new(),
            visible: String::new(),
        }
    }

    // A presentation callback may reenter the stream. Move the frame out
    // before releasing the timeline borrow and calling any host service.
    pub fn take_frame(&mut self) -> String {
        std::mem::take(&mut self.visible)
    }

    pub fn update(&mut self, id: TurnId, event: StreamEvent, input: &str, now: f64) -> Update {
        if self.id != id || self.phase != Phase::Running {
            return Update::REJECTED;
        }
        self.visible.clear();
        let mut delay_ms = 0;
        let mut checkpoint = false;
        match event {
            StreamEvent::Delta => {
                if !input.is_empty() {
                    self.text |= input.chars().any(|c| !c.is_whitespace());
                    if self.received {
                        self.pending.push_str(input);
                    } else {
                        self.visible.push_str(input);
                        self.received = true;
                    }
                    if !self.scheduled {
                        self.scheduled = true;
                        delay_ms = FRAME_MS;
                    }
                }
            }
            StreamEvent::Checkpoint => self.last_written = now,
            _ => {
                std::mem::swap(&mut self.visible, &mut self.pending);
                self.scheduled = false;
                self.phase = match event {
                    StreamEvent::Tick => {
                        checkpoint = now - self.last_written >= CHECKPOINT_SECONDS;
                        Phase::Running
                    }
                    StreamEvent::Complete if self.text => Phase::Complete,
                    StreamEvent::Complete => Phase::Empty,
                    StreamEvent::Stop => Phase::Stopped,
                    _ => Phase::Failed,
                };
            }
        }
        Update {
            phase: self.phase,
            delay_ms,
            checkpoint,
        }
    }
}

/// Quick surface actions use the latest visible turn only. During preflight
/// the previous turn still exists in storage but is not this request.
#[repr(C)]
pub struct TipInput {
    pub busy: bool,
    pub unsaved: bool,
    pub has_turn: bool,
    pub running: bool,
    pub complete: bool,
    pub has_answer: bool,
}

#[repr(C)]
pub struct TipActions {
    pub visible: bool,
    pub actionable: bool,
    pub retry: bool,
    pub empty: bool,
}

pub fn andthen_tip_actions(s: TipInput) -> TipActions {
    let visible = s.has_turn && (!s.busy || s.running);
    TipActions {
        visible,
        actionable: visible && !s.busy && s.has_answer,
        retry: visible && !s.busy && !s.unsaved && !s.running && (!s.complete || !s.has_answer),
        empty: visible && s.complete && !s.has_answer,
    }
}
