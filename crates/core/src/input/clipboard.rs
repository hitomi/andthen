//! Passive observation and explicit copies share one state machine. Counters
//! are opaque platform tokens. Retrying an empty owner never grants permission
//! to read across a deactivation, a recording pause or a second board owner.
pub mod control;
pub mod history;
pub mod transfer;
use super::{CopyStep, should_hint, special_copy};

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Observer {
    observed: i64,
    own: i64,
    boundary: i64,
    candidate: i64,
    start: i64,
    epoch: u64,
    hints: bool,
    own_valid: bool,
    waiting: bool,
    lost_focus: bool,
    candidate_valid: bool,
    pending: bool,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Effect {
    #[default]
    Ignore,
    Read,
    Retry,
    Mark,
    Reject,
    LostFocus,
    Ready,
}
#[repr(C)]
pub struct Transition {
    pub state: Observer,
    pub effect: Effect,
    pub dismiss: bool,
}

pub const CONFIGURE: i32 = 1;
pub const LEAVE: i32 = 2;
pub const RESUME: i32 = 3;
pub const POLL: i32 = 4;
pub const EMPTY: i32 = 5;
pub const START: i32 = 6;
const SAMPLE: i32 = 7;
pub const END: i32 = 8;
pub const WRITE: i32 = 9;
pub const HINT: i32 = 10;

impl Observer {
    pub fn new(count: i64) -> Self {
        Self {
            observed: count,
            ..Default::default()
        }
    }
    /// Called by the application job after dispatch and on each provider tick.
    pub fn sample_copy(&mut self, count: i64) -> Effect {
        self.step(SAMPLE, count, false)
    }

    pub fn observed(&self) -> i64 {
        self.observed
    }

    pub fn busy(&self) -> bool {
        self.waiting
    }

    pub fn active_copy(&self) -> bool {
        self.waiting && !self.lost_focus
    }

    pub fn recording_epoch(&self) -> u64 {
        self.epoch
    }

    fn step(&mut self, op: i32, count: i64, flag: bool) -> Effect {
        use Effect::*;
        match op {
            CONFIGURE => {
                self.hints = flag;
                self.boundary = count;
            }
            LEAVE => {
                self.pending = false;
                if self.waiting {
                    self.lost_focus = true;
                } else if flag && self.observed != count {
                    self.observed = count;
                    return Mark;
                }
            }
            RESUME => {
                self.epoch = self.epoch.wrapping_add(1);
                self.pending = false;
                self.observed = count;
            }
            POLL if !self.waiting => {
                let retry = self.pending && self.observed == count;
                if !retry && count == self.observed {
                    return Ignore;
                }
                self.pending = false;
                self.observed = count;
                return if retry { Retry } else { Read };
            }
            EMPTY if !self.waiting && flag && self.observed == count => {
                self.pending = true;
                return Retry;
            }
            START if !self.waiting => {
                self.start = count;
                self.waiting = true;
                self.lost_focus = false;
                self.candidate_valid = false;
                return Ready;
            }
            SAMPLE if self.waiting => {
                if self.lost_focus {
                    return LostFocus;
                }
                match special_copy(
                    count != self.start,
                    self.candidate_valid && self.candidate != count,
                    self.own_valid && self.own == count,
                ) {
                    CopyStep::Reject => return Reject,
                    CopyStep::Wait => return Ignore,
                    CopyStep::Read => {
                        self.candidate = count;
                        self.candidate_valid = true;
                        return Read;
                    }
                }
            }
            END if self.waiting => {
                self.waiting = false;
                self.lost_focus = false;
                self.candidate_valid = false;
                if count != self.start {
                    self.pending = false;
                    self.observed = count;
                }
            }
            WRITE => {
                self.observed = count;
                self.own = count;
                self.own_valid = true;
                self.pending = false;
            }
            HINT if should_hint(self.hints, self.observed == count, self.boundary == count) => {
                return Ready;
            }
            _ => (),
        }
        Ignore
    }
}
pub fn andthen_board_transition(
    mut state: Observer,
    op: i32,
    count: i64,
    flag: bool,
) -> Transition {
    let old = state.observed;
    let effect = state.step(op, count, flag);
    Transition {
        state,
        effect,
        dismiss: op == CONFIGURE || old != state.observed,
    }
}

#[repr(i32)]
pub enum Format {
    Plain,
    Rich,
    Image,
    Files,
}
#[repr(C)]
pub struct Content {
    pub format: Format,
    pub text: bool,
    pub save_metadata: bool,
    pub save_image: bool,
    pub payload: bool,
}

/// Use one canonical content classification for history, hints, OCR and
/// replay. Never label a multi-item selection as a single rich text item.
pub fn andthen_board_content(image: bool, files: bool, formats: bool) -> Content {
    let format = if image {
        Format::Image
    } else if files {
        Format::Files
    } else if formats {
        Format::Rich
    } else {
        Format::Plain
    };
    let text = !image && !files;
    Content {
        format,
        text,
        save_metadata: files,
        save_image: image,
        payload: text && formats,
    }
}

#[repr(C)]
pub struct Attribution {
    pub record: bool,
    pub match_selection: bool,
    pub resolve_marker: bool,
    pub offer_hint: bool,
}
#[repr(C)]
pub struct Observation {
    pub current: bool,
    pub allowed: bool,
    pub markers_allowed: bool,
    pub marker_present: bool,
    pub marker_valid: bool,
    pub same_bundle: bool,
    pub text: bool,
    pub internal: bool,
}
pub fn andthen_board_attribution(o: Observation) -> Attribution {
    let record = o.current && o.allowed && o.markers_allowed;
    Attribution {
        record,
        match_selection: record && o.text && (!o.marker_present || o.marker_valid && o.same_bundle),
        resolve_marker: record && o.marker_valid,
        offer_hint: record && !o.internal,
    }
}

pub fn board_fragment(bytes: &[u8]) -> bool {
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    if bytes.contains(&0) {
        return false;
    }
    let Some(first) = bytes.iter().position(|&b| b == b'<') else {
        return false;
    };
    bytes
        .get(first + 1)
        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'!')
        && bytes.iter().rev().find(|&&b| b == b'<' || b == b'>') == Some(&b'>')
}
