//! The accessibility reply can arrive after a new gesture, an app switch,
//! or a change in the bubble allowlist. Only the original probe can publish.
const CANCEL: i32 = 0;
pub(super) const SCHEDULE: i32 = 1;
pub(super) const DUE: i32 = 2;
pub(super) const RESOLVED: i32 = 3;

#[derive(Default)]
#[repr(C)]
pub struct Probe {
    pub ticket: u64,
    pid: i32,
    resolving: bool,
}

#[derive(Default, Clone, Copy)]
#[repr(C)]
pub struct Sample {
    pub ticket: u64,
    pub op: i32,
    pub mode: i32,
    pub pid: i32,
    pub external_app: bool,
    pub allowed: bool,
    pub copying: bool,
    pub pressed: bool,
    pub current: bool,
    pub matches: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Action {
    Drop,
    Wait,
    Read,
    Show,
}
#[repr(C)]
pub struct Transition {
    pub action: Action,
    pub delay_millis: u32,
}

impl Probe {
    pub fn advance(&mut self, s: Sample) -> Action {
        use Action::*;
        if matches!(s.op, CANCEL | SCHEDULE) {
            self.ticket = self.ticket.wrapping_add(1).max(1);
            self.pid = 0;
            self.resolving = false;
        } else if s.ticket != self.ticket || self.pid == 0 {
            return Drop;
        }
        if s.mode != 0 || s.copying || !s.external_app || !s.allowed || s.pid <= 0 || s.pressed {
            self.pid = 0;
            return Drop;
        }
        match s.op {
            SCHEDULE => {
                self.pid = s.pid;
                Wait
            }
            DUE if s.pid == self.pid && !self.resolving => {
                self.resolving = true;
                Read
            }
            RESOLVED if self.resolving && s.pid == self.pid && s.current && s.matches => {
                self.pid = 0;
                Show
            }
            _ => {
                self.pid = 0;
                Drop
            }
        }
    }
}

pub fn andthen_selection_advance(probe: &mut Probe, sample: Sample) -> Transition {
    let action = probe.advance(sample);
    Transition {
        action,
        delay_millis: if action == Action::Wait { 175 } else { 0 },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_original_gesture_can_display_once() {
        let mut probe = Probe::default();
        let start = Sample {
            op: SCHEDULE,
            pid: 42,
            external_app: true,
            allowed: true,
            ..Sample::default()
        };
        assert_eq!(probe.advance(start), Action::Wait);
        let due = Sample {
            op: DUE,
            ticket: probe.ticket,
            ..start
        };
        assert_eq!(probe.advance(due), Action::Read);
        let reply = Sample {
            op: RESOLVED,
            current: true,
            matches: true,
            ..due
        };
        probe.advance(start);
        assert_eq!(probe.advance(reply), Action::Drop);
        let ticket = probe.ticket;
        assert_eq!(probe.advance(Sample { ticket, ..due }), Action::Read);
        assert_eq!(probe.advance(Sample { ticket, ..reply }), Action::Show);
        assert_eq!(probe.advance(Sample { ticket, ..reply }), Action::Drop);
    }
}
