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
